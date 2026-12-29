use std::borrow::Cow;
use std::sync::Arc;

use crate::block::blocks::campfire::CampfireBlock;
use crate::block::entities::BlockEntity;
use crate::block::entities::beehive::{BeehiveBlockEntity, HiveReservation};
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, ExplodeArgs, GetComparatorOutputArgs,
    GetStateForNeighborUpdateArgs, OnPlaceArgs, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::passive::bee::BeeEntity;
use crate::entity::player::Player;
use crate::plugin::api::events::entity::entity_target::TargetReason;
use crate::plugin::api::events::player::player_harvest_block::PlayerHarvestBlockEvent;
use crate::world::World;
use crate::world::game_event::GameEventContext;
use pumpkin_data::block_properties::BeeNestLikeProperties;
use pumpkin_data::data_component_impl::BlockStateImpl;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockId, BlockState, BlockStateId};
use pumpkin_inventory::screen_handler::InventoryPlayer;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::RandomImpl;
use pumpkin_world::world::BlockFlags;

pub struct BeehiveBlock;

impl BlockMetadata for BeehiveBlock {
    fn ids() -> Box<[BlockId]> {
        [BlockId::BEEHIVE, BlockId::BEE_NEST].into()
    }
}

impl BeehiveBlock {
    const MAX_HONEY_LEVEL: u8 = 5;

    fn set_honey_level_component(stack: &mut ItemStack, honey_level: u8) {
        stack.set_data_component(BlockStateImpl {
            properties: Cow::Owned(vec![(
                Cow::Borrowed("honey_level"),
                Cow::Owned(honey_level.to_string()),
            )]),
        });
    }

    pub fn creative_drop_stack(
        world: &World,
        position: &BlockPos,
        broken_block: &Block,
        state_id: BlockStateId,
    ) -> Option<ItemStack> {
        let owner = world.get_existing_block_entity(position);
        Self::creative_drop_from_owner(world, broken_block, state_id, owner.as_deref())
    }

    pub(crate) fn creative_drop_from_owner(
        world: &World,
        broken_block: &Block,
        state_id: BlockStateId,
        owner: Option<&dyn BlockEntity>,
    ) -> Option<ItemStack> {
        if !Self::is_hive(broken_block) || !world.level_info.load().game_rules.block_drops {
            return None;
        }
        let hive = owner.and_then(|entity| entity.as_any().downcast_ref::<BeehiveBlockEntity>());
        let honey_level = BeeNestLikeProperties::from_state_id(state_id).honey_level;
        if hive.is_none_or(BeehiveBlockEntity::is_empty) && honey_level == 0 {
            return None;
        }
        let item = Item::from_id(broken_block.item_id)?;
        let mut stack = ItemStack::new(1, item);
        if let Some(hive) = hive {
            hive.collect_item_components(&mut stack);
        }
        Self::set_honey_level_component(&mut stack, honey_level);
        Some(stack)
    }

    pub(crate) fn anger_nearby_bees(world: &World, pos: &BlockPos) {
        let min = pos.to_f64();
        let search_box = BoundingBox::new(min, min.add_raw(1.0, 1.0, 1.0)).expand(8.0, 6.0, 8.0);
        let players = world.get_players_at_box(&search_box);
        if players.is_empty() {
            return;
        }

        for entity in world.get_entities_at_box(&search_box) {
            let Some(mob) = entity.get_mob() else {
                continue;
            };
            if mob.cast_any().downcast_ref::<BeeEntity>().is_none() {
                continue;
            }
            if mob.get_mob_entity().get_target().is_none() {
                let idx = world
                    .random
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .next_bounded_i32(players.len() as i32) as usize;
                let anger_target = players[idx].clone();
                mob.set_mob_target(
                    Some(anger_target as Arc<dyn EntityBase>),
                    TargetReason::Angry,
                );
            }
        }
    }

    fn shear_honeycomb(args: &UseWithItemArgs<'_>, state_id: BlockStateId) -> bool {
        let drop_pos = args.position.to_centered_f64();
        let mut drops = args
            .world
            .get_loot_table("minecraft:harvest/beehive")
            .map_or_else(
                || vec![ItemStack::new(3, &Item::HONEYCOMB)],
                |handle| {
                    let params = crate::world::loot::LootContextParameters {
                        world: Some(args.world),
                        position: Some(drop_pos),
                        block_state: Some(BlockState::from_id(state_id)),
                        this_entity: Some(args.player.as_ref() as &dyn EntityBase),
                        tool: Some(args.item_stack.clone()),
                        ..Default::default()
                    };
                    crate::world::loot::generate_loot_from_handle(&handle, rand::random(), &params)
                },
            );

        let event = PlayerHarvestBlockEvent {
            player: args.player.clone(),
            block_pos: *args.position,
            harvested_items: drops,
            cancelled: false,
        };
        let Some(event) = args
            .world
            .fire_block_event(args.position, args.block, event)
        else {
            return false;
        };
        // handlers may move the player
        if !Arc::ptr_eq(&args.player.world(), args.world) {
            return false;
        }
        drops = event.harvested_items;

        for drop_item in drops {
            args.world.drop_stack(args.position, drop_item);
        }

        args.world.play_sound(
            Sound::BlockBeehiveShear,
            SoundCategory::Blocks,
            &args.player.position(),
        );
        args.player.damage_item_in_slot(args.equipment_slot, 1);
        args.world.emit_game_event_with_context(
            GameEvent::Shear.name(),
            args.position.to_centered_f64(),
            &GameEventContext::new(Some(args.player.as_ref()), None),
        );
        true
    }

    fn collect_honey_bottle(args: &mut UseWithItemArgs<'_>) -> bool {
        let event = PlayerHarvestBlockEvent {
            player: args.player.clone(),
            block_pos: *args.position,
            harvested_items: vec![ItemStack::new(1, &Item::HONEY_BOTTLE)],
            cancelled: false,
        };
        let Some(event) = args
            .world
            .fire_block_event(args.position, args.block, event)
        else {
            return false;
        };
        // handlers may move the player
        if !Arc::ptr_eq(&args.player.world(), args.world) {
            return false;
        }

        args.item_stack.decrement(1);
        args.world.play_sound_expect(
            args.player,
            Sound::ItemBottleFill,
            SoundCategory::Blocks,
            &args.player.position(),
        );

        let mut inserted_into_inventory = false;
        for mut harvested in event.harvested_items {
            if args.item_stack.is_empty() {
                *args.item_stack = harvested;
            } else if args
                .player
                .get_inventory()
                .insert_stack_anywhere(&mut harvested)
            {
                inserted_into_inventory = true;
                if !harvested.is_empty() {
                    args.player.drop_item(harvested);
                }
            } else {
                args.player.drop_item(harvested);
            }
        }
        if args.item_stack.is_empty() {
            args.item_stack.clear();
        }
        if inserted_into_inventory {
            args.player.sync_inventory_to_client();
        }

        args.world.emit_game_event_with_context(
            GameEvent::FluidPickup.name(),
            args.position.to_centered_f64(),
            &GameEventContext::new(Some(args.player.as_ref()), None),
        );
        true
    }

    pub(crate) fn is_hive(block: &Block) -> bool {
        block.has_built_in_tag(&tag::Block::MINECRAFT_BEEHIVES)
    }

    // Vanilla evacuates the hive in getDrops. Pumpkin must do this before committing
    // removal so a cancelled spawn leaves the remaining occupants in a live hive.
    pub(crate) fn prepare_removal<'a>(
        world: &Arc<World>,
        pos: &BlockPos,
        state: BlockStateId,
        owner: Option<&'a Arc<dyn BlockEntity>>,
        source: Option<&dyn EntityBase>,
        survival_mining: Option<(&Arc<Player>, &ItemStack)>,
    ) -> Option<HiveReservation<'a>> {
        let player = survival_mining.and_then(|(player, tool)| {
            Self::releases_bees_when_mined(state.to_block(), tool).then_some(player)
        });
        if (player.is_some() || source.is_some_and(Self::releases_bees_on_drop))
            && Self::is_hive(state.to_block())
            && let Some(entity) = owner
            && let Some(hive) = entity.as_any().downcast_ref::<BeehiveBlockEntity>()
        {
            if !world.is_registered_block_entity(entity) {
                return None;
            }
            hive.empty_all_living_from_hive(world, state, player);
            // Reserve before checking emptiness so another bee cannot enter in between.
            let removal = HiveReservation::reserve(Some(entity.as_ref()))?;
            return (!hive.has_living_occupants()
                && world.get_block_state_id(pos) == state
                && world.is_registered_block_entity(entity))
            .then_some(removal);
        }
        HiveReservation::reserve(owner.map(AsRef::as_ref))
    }

    pub(crate) fn releases_bees_when_mined(block: &Block, tool: &ItemStack) -> bool {
        Self::is_hive(block)
            && !tool
                .has_enchantment_tag(&tag::Enchantment::MINECRAFT_PREVENTS_BEE_SPAWNS_WHEN_MINING)
    }

    fn releases_bees_on_drop(source: &dyn EntityBase) -> bool {
        let entity_type = source.get_entity().entity_type;
        entity_type == &EntityType::TNT
            || entity_type == &EntityType::CREEPER
            || entity_type == &EntityType::WITHER_SKULL
            || entity_type == &EntityType::WITHER
            || entity_type == &EntityType::TNT_MINECART
    }
}

impl BlockBehaviour for BeehiveBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = BeeNestLikeProperties::default(args.block);
        props.facing = args.player.get_entity().get_horizontal_facing().opposite();
        props.to_state_id(args.block)
    }

    fn use_with_item(&self, mut args: UseWithItemArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        if BeeNestLikeProperties::from_state_id(state_id).honey_level < Self::MAX_HONEY_LEVEL {
            return BlockActionResult::PassToDefaultBlockAction;
        }

        let used_item_id = args.item_stack.item.id;
        let hive_emptied = if used_item_id == Item::SHEARS.id {
            Self::shear_honeycomb(&args, state_id)
        } else {
            used_item_id == Item::GLASS_BOTTLE.id && Self::collect_honey_bottle(&mut args)
        };

        if !hive_emptied {
            return BlockActionResult::PassToDefaultBlockAction;
        }

        args.player
            .increment_stat(StatisticCategory::Used, i32::from(used_item_id), 1);

        // game event and statistic listeners may change the hive
        let state_id = args.world.get_block_state_id(args.position);
        if Block::from_state_id(state_id) != args.block {
            return BlockActionResult::Success;
        }

        let release = !CampfireBlock::is_smokey_pos(args.world, args.position);
        if release
            && let Some(entity) = args.world.get_block_entity(args.position)
            && entity
                .as_any()
                .downcast_ref::<BeehiveBlockEntity>()
                .is_some_and(|hive| !hive.is_empty())
        {
            Self::anger_nearby_bees(args.world, args.position);
        }

        // A target listener's change to the hive stands.
        let mut props = BeeNestLikeProperties::from_state_id(state_id);
        props.honey_level = 0;
        let reset_state = props.to_state_id(args.block);
        if args
            .world
            .set_block_state_if(
                args.position,
                reset_state,
                BlockFlags::NOTIFY_ALL,
                |current| current == state_id,
            )
            .is_none()
        {
            return BlockActionResult::Success;
        }

        if release
            && let Some(entity) = args.world.get_block_entity(args.position)
            && let Some(hive) = entity.as_any().downcast_ref::<BeehiveBlockEntity>()
        {
            // The honey is already taken, so the hive resets even if a listener moved the
            // player. Bees only target a player still in this world.
            let player = Arc::ptr_eq(&args.player.world(), args.world).then_some(args.player);
            hive.empty_all_living_from_hive(args.world, reset_state, player);
        }

        BlockActionResult::Success
    }

    fn explode(&self, args: ExplodeArgs<'_>) {
        Self::anger_nearby_bees(args.world, args.position);
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if Block::from_state_id(args.neighbor_state_id) == &Block::FIRE
            && let Some(entity) = args.world.get_block_entity(args.position)
            && let Some(hive) = entity.as_any().downcast_ref::<BeehiveBlockEntity>()
        {
            hive.empty_all_living_from_hive(args.world, args.state_id, None);
        }
        args.state_id
    }

    fn collect_pick_item_components(&self, state_id: BlockStateId, stack: &mut ItemStack) {
        let honey_level = BeeNestLikeProperties::from_state_id(state_id).honey_level;
        Self::set_honey_level_component(stack, honey_level);
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        let state_id = args.world.get_block_state_id(args.position);
        let props = BeeNestLikeProperties::from_state_id(state_id);
        Some(props.honey_level)
    }
}
