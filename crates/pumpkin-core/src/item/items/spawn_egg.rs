use crate::block::registry::BlockActionResult;
use std::sync::Arc;

use crate::block::entities::mob_spawner::MobSpawnerBlockEntity;
use crate::entity::EntityBase;
use crate::entity::mob::spawn::finalize_spawn;
use crate::entity::player::Player;
use crate::entity::r#type::from_type;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::plugin::api::events::entity::creature_spawn::CreatureSpawnReason;
use crate::server::Server;
use crate::world::{World, game_event::GameEventContext};
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    AxolotlVariantImpl, CatCollarImpl, CatSoundVariantImpl, CatVariantImpl,
    ChickenSoundVariantImpl, ChickenVariantImpl, CowSoundVariantImpl, CowVariantImpl,
    CustomNameImpl, EntityDataImpl, FoxVariantImpl, FrogVariantImpl, HorseVariantImpl,
    LlamaVariantImpl, MooshroomVariantImpl, ParrotVariantImpl, PigSoundVariantImpl, PigVariantImpl,
    RabbitVariantImpl, SalmonSizeImpl, SheepColorImpl, ShulkerColorImpl, TropicalFishBaseColorImpl,
    TropicalFishPatternColorImpl, TropicalFishPatternImpl, VillagerVariantImpl, WolfCollarImpl,
    WolfSoundVariantImpl, WolfVariantImpl, ZombieNautilusVariantImpl,
};
use pumpkin_data::dye_color::DyeColor;
use pumpkin_data::entity::entity_from_egg;
use pumpkin_data::entity::{EntityType, MobCategory};
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::translation;
use pumpkin_data::{Block, BlockDirection};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::wrap_degrees;
use pumpkin_util::permission::PermissionLvl;
use pumpkin_util::text::TextComponent;
use pumpkin_util::{Difficulty, Hand};
use uuid::Uuid;

pub struct SpawnEggItem;

impl ItemMetadata for SpawnEggItem {
    fn ids() -> Box<[u16]> {
        pumpkin_data::entity::spawn_egg_ids()
    }
}

fn is_disallowed_in_peaceful(entity_type: &EntityType, world: &World) -> bool {
    entity_type.category == &MobCategory::MONSTER
        && entity_type != &EntityType::PIGLIN
        && entity_type != &EntityType::SHULKER
        && world.level_info.load().difficulty == Difficulty::Peaceful
}

/// Vanilla's `EntityTypes.OP_ONLY_CUSTOM_DATA`: types whose `entity_data` only a server
/// operator may set. None of them has a spawn egg today, but a datapack-authored loot table
/// can still hand out an item with this component, so the gate is checked here too.
fn only_op_can_set_nbt(entity_type: &EntityType) -> bool {
    std::ptr::eq(entity_type, &EntityType::FALLING_BLOCK)
        || std::ptr::eq(entity_type, &EntityType::COMMAND_BLOCK_MINECART)
        || std::ptr::eq(entity_type, &EntityType::SPAWNER_MINECART)
}

/// Permission node for op-only `entity_data`, so permission plugins can grant or deny it.
pub const NBT_PLACE_PERMISSION: &str = "minecraft:nbt.place";

/// Vanilla `PlayerList.isOp`: any ops list entry, whatever its level, passes the node's
/// `Op(One)` default, so without plugins or attachments the result matches vanilla.
fn can_place_op_nbt(player: &Player) -> bool {
    let world = player.world();
    let Some(server) = world.server.upgrade() else {
        return false;
    };
    let Some(player) = world.get_player_by_uuid(player.gameprofile.id) else {
        return false;
    };
    let is_op = server
        .data
        .operator_config
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_entry(&player.gameprofile.id)
        .is_some();
    let level = if is_op {
        PermissionLvl::Four
    } else {
        PermissionLvl::Zero
    };
    player.has_permission_at_level(&server, NBT_PLACE_PERMISSION, level)
}

/// Resolves the `EntityType` of a spawn egg stack from its `minecraft:entity_data` component
/// (`SpawnEggItem.getType(ItemStack)` in `26.3`), falling back to the base egg mapping if stripped.
#[must_use]
pub(crate) fn entity_type_from_spawn_egg_stack(stack: &ItemStack) -> Option<&'static EntityType> {
    stack
        .get_data_component::<EntityDataImpl>()
        .and_then(EntityDataImpl::get_entity_type)
        .or_else(|| entity_from_egg(stack.item.id))
}

/// Loads the stack's `entity_data` NBT into the mob. Identity and placement stay as spawned.
///
/// `user` is the player who caused the spawn, matching vanilla's `updateCustomEntityTag` user
/// argument; it is `None` for non-player sources such as a dispenser.
fn apply_entity_data(item: &ItemStack, mob: &dyn EntityBase, user: Option<&Player>) {
    let Some(comp) = item.get_data_component::<EntityDataImpl>() else {
        return;
    };
    let Some(nbt) = comp.nbt.as_ref() else {
        return;
    };
    let entity_type = mob.get_entity().entity_type;
    // Vanilla EntityType.updateCustomEntityTag loads the data only into the type it names.
    if comp
        .get_entity_type()
        .is_some_and(|expected| expected.id != entity_type.id)
    {
        return;
    }
    if only_op_can_set_nbt(entity_type) && !user.is_some_and(can_place_op_nbt) {
        return;
    }
    let mut nbt = nbt.clone();
    for key in ["id", "UUID", "Pos"] {
        nbt.child_tags.remove(key);
    }
    if !nbt.is_empty() {
        // Vanilla TypedEntityData.loadInto merges into the mob's own save so unset keys keep their state.
        let mut merged = NbtCompound::new();
        mob.write_nbt(&mut merged);
        merged.merge(&nbt);
        mob.read_nbt_non_mut(&merged);
    }
}

/// Vanilla `EntityType.appendDefaultStackConfig`: item components first, `entity_data` last.
pub(crate) fn apply_entity_variant(item: &ItemStack, mob: &dyn EntityBase, user: Option<&Player>) {
    apply_variant(item, mob);
    apply_entity_data(item, mob, user);
}

fn apply_variant(item: &ItemStack, mob: &dyn EntityBase) {
    if let Some(custom_name) = item.get_data_component::<CustomNameImpl>() {
        mob.set_custom_name(custom_name.name.clone());
    }
    macro_rules! apply_variant {
        ($($ty:ty),+ $(,)?) => {
            $(
                if let Some(comp) = item.get_data_component::<$ty>() {
                    mob.set_variant_name(&comp.value);
                }
            )+
        };
    }
    apply_variant!(
        ChickenVariantImpl,
        FrogVariantImpl,
        CatVariantImpl,
        VillagerVariantImpl,
        FoxVariantImpl,
        MooshroomVariantImpl,
        RabbitVariantImpl,
        PigVariantImpl,
        CowVariantImpl,
        HorseVariantImpl,
        LlamaVariantImpl,
        AxolotlVariantImpl,
        SheepColorImpl,
        ShulkerColorImpl,
        ZombieNautilusVariantImpl,
        SalmonSizeImpl,
        ParrotVariantImpl,
    );

    macro_rules! apply_component {
        ($($ty:ty => $component:ident),+ $(,)?) => {
            $(
                if let Some(comp) = item.get_data_component::<$ty>() {
                    mob.apply_implicit_component(DataComponent::$component, &comp.value);
                }
            )+
        };
    }
    apply_component!(
        WolfVariantImpl => WolfVariant,
        WolfSoundVariantImpl => WolfSoundVariant,
        WolfCollarImpl => WolfCollar,
        TropicalFishPatternImpl => TropicalFishPattern,
        TropicalFishBaseColorImpl => TropicalFishBaseColor,
        TropicalFishPatternColorImpl => TropicalFishPatternColor,
    );

    macro_rules! apply_sound_variant {
        ($($ty:ty),+ $(,)?) => {
            $(
                if let Some(comp) = item.get_data_component::<$ty>() {
                    mob.set_sound_variant_name(&comp.value);
                }
            )+
        };
    }
    apply_sound_variant!(
        CatSoundVariantImpl,
        PigSoundVariantImpl,
        CowSoundVariantImpl,
        ChickenSoundVariantImpl,
    );

    if let Some(comp) = item.get_data_component::<CatCollarImpl>()
        && let Some(color) =
            DyeColor::by_name(comp.value.strip_prefix("minecraft:").unwrap_or(&comp.value))
        && let Some(cat) = mob
            .cast_any()
            .downcast_ref::<crate::entity::passive::cat::CatEntity>()
    {
        cat.set_collar_color(color.id());
    }
}

/// Finalizes a mob spawned by a spawn egg, then applies the egg's components (vanilla order).
pub(crate) fn prepare_egg_mob(
    item: &ItemStack,
    mob: &Arc<dyn EntityBase>,
    world: &Arc<World>,
    reason: crate::entity::mob::spawn::EntitySpawnReason,
    user: Option<&Player>,
) {
    finalize_spawn(mob, world, reason, None);
    apply_entity_variant(item, mob.as_ref(), user);
}

impl ItemBehaviour for SpawnEggItem {
    fn normal_use(&self, item: &Item, player: &Player) {
        let (yaw, pitch) = player.rotation();
        self.normal_use_with_hand(item, player, yaw, pitch, Hand::Right);
    }

    fn normal_use_with_hand(&self, item: &Item, player: &Player, yaw: f32, pitch: f32, hand: Hand) {
        let Some(slot) = player
            .inventory
            .equipment_slot_index(&crate::entity::hand_equipment_slot(hand))
        else {
            return;
        };
        let mut stack = player.inventory.get_slot(slot);
        if stack.is_empty() || stack.item.id != item.id {
            return;
        }
        if let Some(entity_type) = entity_type_from_spawn_egg_stack(&stack) {
            let world = player.world();
            let (start_pos, end_pos) = self.get_start_and_end_pos_with_rotation(player, yaw, pitch);
            let hit = world.clip(&pumpkin_world::clip::ClipContext::new(
                start_pos,
                end_pos,
                pumpkin_world::clip::ClipBlock::Outline,
                pumpkin_world::clip::ClipFluid::SourceOnly,
            ));

            if hit.is_miss {
                return;
            }

            let hit_pos = hit.block_pos;
            let hit_block = world.get_block(&hit_pos);
            if hit_block != &Block::WATER && hit_block != &Block::LAVA {
                return;
            }
            if is_disallowed_in_peaceful(entity_type, &world) {
                return;
            }

            let pos = Vector3::new(
                f64::from(hit_pos.0.x) + 0.5,
                f64::from(hit_pos.0.y),
                f64::from(hit_pos.0.z) + 0.5,
            );
            let spawn_yaw = wrap_degrees(rand::random::<f32>() * 360.0) % 360.0;
            let mob = from_type(entity_type, pos, &world, Uuid::new_v4());
            mob.get_entity().set_rotation(spawn_yaw, 0.0);

            prepare_egg_mob(
                &stack,
                &mob,
                &world,
                crate::entity::mob::spawn::EntitySpawnReason::SpawnItemUse,
                Some(player),
            );
            if !Self::spawn_egg(&world, mob, player, &mut stack, Some((hand, slot))) {
                return;
            }
            world.game_event(
                Some(player),
                GameEvent::EntityPlace,
                hit_pos.to_centered_f64(),
            );
            player.increment_stat(StatisticCategory::Used, i32::from(item.id), 1);
        }
    }

    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        _block: &Block,
        _server: &Server,
    ) -> BlockActionResult {
        Self::use_egg_on_block(item, player, location, face, None)
    }

    fn use_on_entity(
        &self,
        item: &mut ItemStack,
        player: &Player,
        entity: Arc<dyn EntityBase>,
    ) -> bool {
        if let Some(entity_type) = entity_type_from_spawn_egg_stack(item)
            && entity.get_entity().entity_type.id == entity_type.id
        {
            let world = player.world();
            if is_disallowed_in_peaceful(entity_type, &world) {
                return false;
            }
            let pos = entity.get_entity().pos.load();
            // Vanilla `spawnOffspringFromSpawnEgg`: the clicked animal is both parents, so the
            // baby gets its variant and attributes.
            let mob = entity
                .get_mob()
                .and_then(crate::entity::mob::Mob::as_animal)
                .map_or_else(
                    || from_type(entity_type, pos, &world, Uuid::new_v4()),
                    |animal| animal.get_breed_offspring(entity.as_ref()),
                );
            // no baby form, no offspring.
            if !mob
                .get_mob()
                .is_some_and(crate::entity::mob::Mob::spawn_as_baby)
            {
                return false;
            }
            mob.get_entity()
                .set_rotation(rand::random::<f32>() * 360.0, 0.0);
            apply_entity_variant(item, mob.as_ref(), Some(player));
            if world.spawn_creature(
                mob.clone(),
                CreatureSpawnReason::SpawnerEgg,
                world.get_player_by_uuid(player.gameprofile.id),
            ) {
                item.decrement_unless_creative(player.gamemode.load(), 1);
                if let (Some(parent), Some(offspring)) = (entity.get_mob(), mob.get_mob()) {
                    parent.on_offspring_spawned_from_egg(player, offspring);
                }
                return true;
            }
        }
        false
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl SpawnEggItem {
    fn spawn_egg(
        world: &Arc<World>,
        mob: Arc<dyn EntityBase>,
        player: &Player,
        stack: &mut ItemStack,
        source: Option<(Hand, usize)>,
    ) -> bool {
        let mode = player.gamemode.load();
        let owner = world.get_player_by_uuid(player.gameprofile.id);
        let Some((hand, slot)) = source else {
            if !world.spawn_creature(mob, CreatureSpawnReason::SpawnerEgg, owner) {
                return false;
            }
            stack.decrement_unless_creative(mode, 1);
            return true;
        };
        let inventory = player.inventory();
        let equipment = crate::entity::hand_equipment_slot(hand);
        let spawned =
            world.spawn_creature_with(mob, CreatureSpawnReason::SpawnerEgg, owner, || {
                inventory.update_slot_if_same(slot, stack, |current| {
                    if current.is_empty()
                        || mode == pumpkin_util::GameMode::Spectator
                        || player.gamemode.load() != mode
                        || !Arc::ptr_eq(world, &player.world())
                        || !super::vehicle_placement::placement_session_active(player)
                        || inventory.equipment_slot_index(&equipment) != Some(slot)
                    {
                        return false;
                    }
                    current.decrement_unless_creative(mode, 1);
                    true
                })
            });
        // The live slot owns the debit. Leave the caller's copy unchanged so
        // generic item writeback cannot charge it again or replace plugin edits.
        player.sync_hand_slot(slot, inventory.get_slot(slot));
        spawned
    }

    pub(crate) fn use_egg_on_block(
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        source: Option<(Hand, usize)>,
    ) -> BlockActionResult {
        if let Some(entity_type) = entity_type_from_spawn_egg_stack(item) {
            let world = player.world();

            if let Some(block_entity) = world.get_block_entity(&location)
                && matches!(
                    block_entity.resource_location(),
                    MobSpawnerBlockEntity::ID
                        | crate::block::entities::trial_spawner::TrialSpawnerBlockEntity::ID
                )
            {
                let Some(data) = item.get_data_component::<EntityDataImpl>() else {
                    return BlockActionResult::Fail;
                };
                if data.get_entity_type().is_none()
                    || (!entity_type.allowed_in_peaceful
                        && world.level_info.load().difficulty == Difficulty::Peaceful)
                {
                    return BlockActionResult::Fail;
                }
                if !world.level_info.load().game_rules.spawner_blocks_work {
                    player.send_system_message_raw(
                        &TextComponent::translate(
                            translation::java::ADVMODE_NOTENABLED_SPAWNER,
                            [],
                        ),
                        false,
                    );
                    return BlockActionResult::Fail;
                }
                let tag = data.nbt.as_ref().filter(|_| can_place_op_nbt(player));
                if let Some(spawner) = block_entity
                    .as_any()
                    .downcast_ref::<MobSpawnerBlockEntity>()
                {
                    spawner.set_entity_data(entity_type, tag);
                    world.update_block_entity(&block_entity);
                } else if let Some(trial_spawner) = block_entity
                    .as_any()
                    .downcast_ref::<crate::block::entities::trial_spawner::TrialSpawnerBlockEntity>()
                {
                    trial_spawner.set_entity_type(entity_type, tag, &world);
                    world.update_block_entity(&block_entity);
                } else {
                    return BlockActionResult::Fail;
                }
                world.emit_game_event_with_context(
                    GameEvent::BlockChange.name(),
                    location.to_centered_f64(),
                    &GameEventContext::new(Some(player), None),
                );
                item.decrement_unless_creative(player.gamemode.load(), 1);
                return BlockActionResult::Success;
            }

            if is_disallowed_in_peaceful(entity_type, &world) {
                return BlockActionResult::Fail;
            }

            let target_state = world.get_block_state(&location);
            let spawn_block_pos = if target_state.collision_shapes.is_empty() {
                location
            } else {
                BlockPos(location.0 + face.to_offset())
            };
            let pos = Vector3::new(
                f64::from(spawn_block_pos.0.x) + 0.5,
                f64::from(spawn_block_pos.0.y),
                f64::from(spawn_block_pos.0.z) + 0.5,
            );
            let yaw = wrap_degrees(rand::random::<f32>() * 360.0) % 360.0;

            let mob = from_type(entity_type, pos, &world, Uuid::new_v4());

            mob.get_entity().set_rotation(yaw, 0.0);

            prepare_egg_mob(
                item,
                &mob,
                &world,
                crate::entity::mob::spawn::EntitySpawnReason::SpawnItemUse,
                Some(player),
            );

            if !Self::spawn_egg(&world, mob, player, item, source) {
                return BlockActionResult::Fail;
            }
            world.game_event(
                Some(player),
                GameEvent::EntityPlace,
                spawn_block_pos.to_centered_f64(),
            );
            BlockActionResult::Success
        } else {
            BlockActionResult::Pass
        }
    }
}
