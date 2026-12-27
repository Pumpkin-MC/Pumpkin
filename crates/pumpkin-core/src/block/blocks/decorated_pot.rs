use std::sync::{Arc, PoisonError, atomic::Ordering};

use pumpkin_data::block_properties::DecoratedPotLikeProperties;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::particle::Particle;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockState, BlockStateId};
use pumpkin_inventory::Inventory;
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;

use crate::block::entities::{BlockEntity, decorated_pot::DecoratedPotBlockEntity};
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, GetComparatorOutputArgs, GetStateForNeighborUpdateArgs, NormalUseArgs,
    OnPlaceArgs, OnProjectileHitArgs, OnStateReplacedArgs, OnSyncedBlockEventArgs,
    PathComputationType, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::entity::projectile::{may_break, may_interact};
use crate::world::World;
use crate::world::game_event::GameEventContext;

const EVENT_POT_WOBBLES: u8 = 1;
const WOBBLE_POSITIVE: u8 = 0;
const WOBBLE_NEGATIVE: u8 = 1;

#[pumpkin_block("minecraft:decorated_pot")]
pub struct DecoratedPotBlock;

impl DecoratedPotBlock {
    pub(crate) fn will_destroy(
        world: &Arc<World>,
        position: &BlockPos,
        state: &'static BlockState,
        cause: Option<&Arc<Player>>,
        breaker: Option<&dyn EntityBase>,
        owner: &mut Option<Arc<dyn BlockEntity>>,
    ) -> Option<&'static BlockState> {
        if state.id.to_block() != &Block::DECORATED_POT {
            return Some(state);
        }
        if let Some(player) = cause {
            let tool = player.inventory().held_item();
            if !tool
                .item
                .has_tag(&tag::Item::MINECRAFT_BREAKS_DECORATED_POTS)
                || tool.has_enchantment_tag(
                    &tag::Enchantment::MINECRAFT_PREVENTS_DECORATED_POT_SHATTERING,
                )
            {
                return Some(state);
            }
        } else if let Some(projectile) =
            breaker.filter(|entity| entity.get_projectile_owner().is_some())
        {
            // BlockBreakEvent can change the NBT matched by can_break without changing the state.
            if !may_interact(projectile, world, position) || !may_break(projectile, world, position)
            {
                return None;
            }
        } else {
            return Some(state);
        }

        let mut props = DecoratedPotLikeProperties::from_state_id(state.id);
        props.cracked = true;
        let cracked = props.to_state_id(&Block::DECORATED_POT);
        let placement = world.place_block_state_if(
            position,
            cracked,
            BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
            |current| {
                current == state.id
                    && world.matches_block_entity_owner(position, current, owner.as_ref())
            },
        )?;
        *owner = placement.entity;
        Some(BlockState::from_id(cracked))
    }
}

impl BlockBehaviour for DecoratedPotBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = DecoratedPotLikeProperties::from_state_id(args.block.default_state.id);
        props.facing = args.player.living_entity.entity.get_horizontal_facing();
        let (fluid, state) = args.world.get_fluid_and_fluid_state(args.position);
        props.waterlogged = fluid.matches_type(&Fluid::WATER) && state.is_source;
        props.to_state_id(args.block)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let props = DecoratedPotLikeProperties::from_state_id(args.state_id);
        if props.waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let Some(block_entity) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::Pass;
        };
        let Some(pot_entity) = block_entity
            .as_any()
            .downcast_ref::<DecoratedPotBlockEntity>()
        else {
            return BlockActionResult::Pass;
        };

        // A loot handler may move the player or replace the pot or held stack.
        let inventory = args.player.inventory();
        let slot = inventory.equipment_slot_index(args.equipment_slot);
        if pot_entity.unpack_loot_table()
            && (!Arc::ptr_eq(&args.player.world(), args.world)
                || slot != inventory.equipment_slot_index(args.equipment_slot)
                || slot.is_none_or(|index| !inventory.get_stack(index).are_equal(args.item_stack))
                || !args
                    .world
                    .get_live_block_entity(args.position)
                    .is_some_and(|live| Arc::ptr_eq(&live, &block_entity)))
        {
            return BlockActionResult::Consume;
        }
        let mut pitch_bend = 0.0;
        let used_item_id = i32::from(args.item_stack.item.id);
        let inserted = pot_entity.update_stack(0, &mut |stored| {
            if args.item_stack.is_empty()
                || (!stored.is_empty()
                    && (!stored.are_items_and_components_equal(args.item_stack)
                        || stored.item_count >= stored.get_max_stack_size()))
            {
                return false;
            }
            args.world.add_synced_block_event(
                *args.position,
                args.block,
                EVENT_POT_WOBBLES,
                WOBBLE_POSITIVE,
            );
            let awarded = args
                .item_stack
                .split_unless_creative(args.player.gamemode.load(), 1);
            if stored.is_empty() {
                *stored = awarded;
            } else {
                stored.increment(1);
            }
            pitch_bend = f32::from(stored.item_count) / f32::from(stored.get_max_stack_size());
            true
        });
        if !inserted {
            return BlockActionResult::PassToDefaultBlockAction;
        }

        // Stat listeners can read the pot, so release the slot lock first.
        args.player
            .increment_stat(StatisticCategory::Used, used_item_id, 1);
        args.world.play_sound_fine(
            Sound::BlockDecoratedPotInsert,
            SoundCategory::Blocks,
            &args.position.to_centered_f64(),
            1.0,
            0.7 + 0.5 * pitch_bend,
        );
        args.world.spawn_particle(
            Vector3::new(
                f64::from(args.position.0.x) + 0.5,
                f64::from(args.position.0.y) + 1.2,
                f64::from(args.position.0.z) + 0.5,
            ),
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            7,
            Particle::DustPlume,
        );
        pot_entity.dirty.store(true, Ordering::Relaxed);
        args.world
            .update_neighbour_for_output_signal(args.position, args.block);
        args.world.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            args.position.to_centered_f64(),
            &GameEventContext::new(Some(args.player.as_ref()), None),
        );
        BlockActionResult::Success
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(block_entity) = args.world.get_block_entity(args.position)
            && block_entity
                .as_any()
                .downcast_ref::<DecoratedPotBlockEntity>()
                .is_some()
        {
            args.world.play_sound(
                Sound::BlockDecoratedPotInsertFail,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
            );
            args.world.add_synced_block_event(
                *args.position,
                &Block::DECORATED_POT,
                EVENT_POT_WOBBLES,
                WOBBLE_NEGATIVE,
            );
            args.world.emit_game_event_with_context(
                GameEvent::BlockChange.name(),
                args.position.to_centered_f64(),
                &GameEventContext::new(Some(args.player.as_ref()), None),
            );
            return BlockActionResult::Success;
        }
        BlockActionResult::Pass
    }

    fn on_synced_block_event(&self, args: OnSyncedBlockEventArgs<'_>) -> bool {
        if args.r#type != EVENT_POT_WOBBLES || args.data > WOBBLE_NEGATIVE {
            return false;
        }
        let Some(entity) = args.world.get_block_entity(args.position) else {
            return false;
        };
        let Some(pot) = entity.as_any().downcast_ref::<DecoratedPotBlockEntity>() else {
            return false;
        };
        *pot.last_wobble
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some((args.world.get_world_age(), args.data));
        true
    }

    fn on_projectile_hit(&self, args: OnProjectileHitArgs<'_>) {
        if may_interact(args.projectile, args.world, args.position)
            && may_break(args.projectile, args.world, args.position)
            && let Some(broken) = args.world.break_block_if_state(
                args.position,
                args.state.id,
                BlockFlags::NOTIFY_ALL,
                Some(args.projectile),
            )
        {
            args.world.emit_game_event_with_context(
                GameEvent::BlockDestroy.name(),
                args.position.to_centered_f64(),
                &GameEventContext::new(Some(args.projectile), Some(BlockState::from_id(broken))),
            );
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        args.world
            .update_neighbour_for_output_signal(args.position, args.block);
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        Some(crate::block::container_comparator_output(&args).unwrap_or(0))
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}
