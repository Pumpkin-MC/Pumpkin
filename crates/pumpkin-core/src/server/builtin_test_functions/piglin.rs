use std::sync::{Arc, atomic::Ordering};

use pumpkin_data::{
    Block, attributes::Attributes, data_component_impl::EquipmentSlot, effect::StatusEffect,
    entity::EntityType, environment_attribute::Activity, item::Item, item_stack::ItemStack,
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{
    GameMode, Hand,
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
};

use crate::{
    entity::{Entity, EntityBase, ai::brain::memory::types, mob::piglin::PiglinEntity},
    server::server_test_manager::server_world,
    world::World,
};

const ARENA_WIDTH: i32 = 9;
const ARENA_HEIGHT: i32 = 5;
const ARENA_DEPTH: i32 = 9;

fn arena_box(test: &GameTestContext) -> BoundingBox {
    let c0 = test.absolute_vec(Vector3::new(0.0, 0.0, 0.0));
    let c1 = test.absolute_vec(Vector3::new(
        f64::from(ARENA_WIDTH),
        f64::from(ARENA_HEIGHT),
        f64::from(ARENA_DEPTH),
    ));
    BoundingBox::new(
        Vector3::new(c0.x.min(c1.x), c0.y.min(c1.y), c0.z.min(c1.z)),
        Vector3::new(c0.x.max(c1.x), c0.y.max(c1.y), c0.z.max(c1.z)),
    )
}

fn find_piglin(world: &World, entity_id: i32) -> Option<Arc<dyn EntityBase>> {
    world
        .get_entity_by_id(entity_id)
        .filter(|entity| entity.cast_any().is::<PiglinEntity>())
}

fn spawn_test_piglin(
    test: &GameTestContext,
    world: &Arc<World>,
    rel_pos: Vector3<f64>,
    face_pos: Vector3<f64>,
    immune_to_zombification: bool,
) -> GameTestResult<Arc<dyn EntityBase>> {
    let piglin = PiglinEntity::new(Entity::new(
        world.clone(),
        test.absolute_vec(rel_pos),
        &EntityType::PIGLIN,
    ));
    piglin.set_immune_to_zombification(immune_to_zombification);
    piglin.get_entity().look_at(test.absolute_vec(face_pos));
    piglin.get_entity().on_ground.store(true, Ordering::Relaxed);
    if !world.spawn_entity(piglin.clone()) {
        return Err(GameTestError::World("Failed to spawn Piglin".to_string()));
    }
    Ok(piglin)
}

async fn build_arena(test: &GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(ARENA_WIDTH, ARENA_HEIGHT, ARENA_DEPTH)
        .await?;
    test.build_floor(ARENA_WIDTH, ARENA_DEPTH, &Block::STONE)
        .await?;
    for x in 0..ARENA_WIDTH {
        for z in 0..ARENA_DEPTH {
            if x == 0 || x == ARENA_WIDTH - 1 || z == 0 || z == ARENA_DEPTH - 1 {
                for y in 1..3 {
                    test.set_block_default(&BlockPos::new(x, y, z), &Block::STONE)
                        .await?;
                }
            }
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "sequential integration test covers barter, guarded blocks, and zombification"
)]
pub(super) async fn test_piglin_parity(test: GameTestContext) -> GameTestResult<()> {
    build_arena(&test).await?;

    let stone_break_pos = BlockPos::new(2, 1, 2);
    let gold_break_pos = BlockPos::new(2, 1, 6);
    let chest_pos = BlockPos::new(2, 1, 5);
    test.set_block_default(&stone_break_pos, &Block::STONE)
        .await?;
    test.set_block_default(&gold_break_pos, &Block::GOLD_BLOCK)
        .await?;
    test.set_block_default(&chest_pos, &Block::CHEST).await?;

    let player_rel = Vector3::new(2.5, 1.0, 4.5);
    let barter_rel = Vector3::new(3.5, 1.0, 4.5);
    let player = test
        .spawn_simulated_player("PiglinTester", player_rel, GameMode::Survival)
        .await?;

    let world = server_world(&test)?;
    let player_entity = world
        .get_player_by_id(player.entity_id())
        .ok_or_else(|| GameTestError::World("Simulated player is missing".to_string()))?;
    player_entity
        .living_entity
        .entity_equipment
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .put(
            &EquipmentSlot::CHEST,
            ItemStack::new(1, &Item::GOLDEN_CHESTPLATE),
        );

    let barter_handle = test.spawn_entity("minecraft:piglin", barter_rel).await?;
    let barter_entity = find_piglin(&world, barter_handle.entity_id())
        .ok_or_else(|| GameTestError::World("Spawned Piglin is missing".to_string()))?;
    let barter_piglin = barter_entity
        .cast_any()
        .downcast_ref::<PiglinEntity>()
        .ok_or_else(|| GameTestError::World("Expected PiglinEntity".to_string()))?;
    barter_piglin.set_baby(false);
    barter_piglin.set_immune_to_zombification(true);

    // Check vanilla Piglin attributes & hitbox (0.6 x 1.95).
    test.assert_true(
        (barter_piglin
            .mob_entity
            .living_entity
            .get_attribute_value(&Attributes::MAX_HEALTH)
            - 16.0)
            .abs()
            < 1.0e-6
            && (barter_piglin
                .mob_entity
                .living_entity
                .get_attribute_value(&Attributes::FOLLOW_RANGE)
                - 16.0)
                .abs()
                < 1.0e-6
            && (barter_piglin
                .mob_entity
                .living_entity
                .get_attribute_value(&Attributes::ATTACK_DAMAGE)
                - 5.0)
                .abs()
                < 1.0e-6
            && (barter_piglin.get_entity().entity_dimension.load().width - 0.6).abs() < 1.0e-6
            && (barter_piglin.get_entity().entity_dimension.load().height - 1.95).abs() < 1.0e-6,
        "Piglin base attributes or dimensions do not match vanilla",
    )?;

    player.set_held_item(Hand::Right, ItemStack::new(2, &Item::GOLD_INGOT))?;
    player.look_at_entity(&barter_handle).await?;

    let chest_guard_id = std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0));
    let chest_guard_id_spawn = chest_guard_id.clone();
    let gold_guard_id = std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0));
    let gold_guard_id_spawn = gold_guard_id.clone();
    let convert_id = std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0));
    let convert_id_spawn = convert_id.clone();

    let player_start_barter = player.clone();
    let world_barter = world.clone();
    let barter_handle_step = barter_handle.clone();
    let barter_id = barter_handle.entity_id();

    let world_barter_active = world.clone();
    let world_barter_done = world.clone();
    let player_guard = player.clone();
    let world_guard = world.clone();
    let world_guard_fight = world.clone();
    let world_spawn_chest_guard = world.clone();
    let player_chest = player.clone();
    let world_chest = world.clone();
    let world_spawn_convert = world.clone();
    let world_convert_check = world.clone();
    let player_uuid = player_entity.get_entity().entity_uuid;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| {
            let player = player_start_barter.clone();
            let world = world_barter.clone();
            let handle = barter_handle_step.clone();
            async move {
                player.interact_with(&handle, Hand::Right)?;
                let piglin = find_piglin(&world, barter_id)
                    .ok_or_else(|| GameTestError::World("Barter Piglin missing".to_string()))?;
                let piglin_ref = piglin
                    .cast_any()
                    .downcast_ref::<PiglinEntity>()
                    .ok_or_else(|| GameTestError::World("Expected PiglinEntity".to_string()))?;
                let player_count = player.held_item(Hand::Right).item_count;
                let offhand_id = piglin_ref.off_hand_item().item.id;
                let admiring = piglin_ref
                    .mob_entity
                    .brain_has_memory_value(types::ADMIRING_ITEM.id());
                test.assert_true(
                    player_count == 1 && offhand_id == Item::GOLD_INGOT.id && admiring,
                    format!(
                        "Piglin did not take gold ingot into offhand (player_count={player_count}, offhand_id={offhand_id}, admiring={admiring})"
                    ),
                )
            }
        })
        .then_idle(1)
        .then_execute(move |test| {
            let world = world_barter_active.clone();
            async move {
                let piglin = find_piglin(&world, barter_id)
                    .ok_or_else(|| GameTestError::World("Barter Piglin missing".to_string()))?;
                let piglin_ref = piglin
                    .cast_any()
                    .downcast_ref::<PiglinEntity>()
                    .ok_or_else(|| GameTestError::World("Expected PiglinEntity".to_string()))?;
                let activity = piglin_ref
                    .mob_entity
                    .with_brain(piglin_ref, |brain| brain.get_active_non_core_activity());
                test.assert_true(
                    activity == Some(Activity::AdmireItem),
                    format!("Piglin did not enter AdmireItem activity on next tick (activity={activity:?})"),
                )
            }
        })
        .then_idle(123)
        .then_execute(move |test| {
            let world = world_barter_done.clone();
            async move {
                let piglin = find_piglin(&world, barter_id)
                    .ok_or_else(|| GameTestError::World("Barter Piglin missing".to_string()))?;
                let piglin_ref = piglin
                    .cast_any()
                    .downcast_ref::<PiglinEntity>()
                    .ok_or_else(|| GameTestError::World("Expected PiglinEntity".to_string()))?;
                let activity = piglin_ref
                    .mob_entity
                    .with_brain(piglin_ref, |brain| brain.get_active_non_core_activity());
                let bounds = arena_box(&test);
                let dropped_loot = world.get_entities_at_box(&bounds).iter().any(|entity| {
                    entity.get_item_entity().is_some_and(|item_entity| {
                        let stack = item_entity
                            .get_item_stack()
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        !stack.is_empty() && stack.item.id != Item::GOLD_INGOT.id
                    })
                });
                let offhand_empty = piglin_ref.off_hand_item().is_empty();
                piglin.get_entity().remove();
                test.assert_true(
                    offhand_empty && activity == Some(Activity::Idle) && dropped_loot,
                    format!(
                        "Piglin did not finish bartering (offhand_empty={offhand_empty}, activity={activity:?}, dropped_loot={dropped_loot})"
                    ),
                )
            }
        })
        .then_execute(move |test| {
            let player = player_guard.clone();
            let world = world_guard.clone();
            let id_slot = gold_guard_id_spawn.clone();
            async move {
                let guard = spawn_test_piglin(
                    &test,
                    &world,
                    Vector3::new(5.5, 1.0, 4.5),
                    player_rel,
                    true,
                )?;
                let guard_ref = guard
                    .cast_any()
                    .downcast_ref::<PiglinEntity>()
                    .ok_or_else(|| GameTestError::World("Expected PiglinEntity".to_string()))?;
                id_slot.store(guard.get_entity().entity_id, Ordering::Relaxed);
                test.assert_true(
                    player.break_block(&test.absolute_pos(&stone_break_pos))?,
                    "Failed to break stone block",
                )?;
                let calm_after_stone = guard_ref
                    .mob_entity
                    .with_brain(guard_ref, |b| b.get(types::ANGRY_AT).is_none());

                test.assert_true(
                    player.break_block(&test.absolute_pos(&gold_break_pos))?,
                    "Failed to break gold block",
                )?;
                let angry_after_gold = guard_ref
                    .mob_entity
                    .with_brain(guard_ref, |b| b.get(types::ANGRY_AT).copied())
                    == Some(player_uuid);
                test.assert_true(
                    calm_after_stone && angry_after_gold,
                    format!(
                        "Breaking gold block did not set ANGRY_AT (calm_after_stone={calm_after_stone}, angry_after_gold={angry_after_gold})"
                    ),
                )
            }
        })
        .then_idle(2)
        .then_execute(move |test| {
            let world = world_guard_fight.clone();
            let id_slot = gold_guard_id.clone();
            async move {
                let guard = find_piglin(&world, id_slot.load(Ordering::Relaxed))
                    .ok_or_else(|| GameTestError::World("Gold guard Piglin missing".to_string()))?;
                let guard_ref = guard
                    .cast_any()
                    .downcast_ref::<PiglinEntity>()
                    .ok_or_else(|| GameTestError::World("Expected PiglinEntity".to_string()))?;
                let activity = guard_ref
                    .mob_entity
                    .with_brain(guard_ref, |b| b.get_active_non_core_activity());
                guard.get_entity().remove();
                test.assert_true(
                    activity == Some(Activity::Fight),
                    format!("Angered Piglin did not transition to Fight activity (activity={activity:?})"),
                )
            }
        })
        .then_execute(move |test| {
            let world = world_spawn_chest_guard.clone();
            let id_slot = chest_guard_id_spawn.clone();
            async move {
                let chest_guard = spawn_test_piglin(
                    &test,
                    &world,
                    Vector3::new(5.5, 1.0, 4.5),
                    player_rel,
                    true,
                )?;
                id_slot.store(chest_guard.get_entity().entity_id, Ordering::Relaxed);
                Ok(())
            }
        })
        .then_idle(25)
        .then_execute(move |test| {
            let player = player_chest.clone();
            let world = world_chest.clone();
            let id_slot = chest_guard_id.clone();
            async move {
                let chest_guard = find_piglin(&world, id_slot.load(Ordering::Relaxed))
                    .ok_or_else(|| GameTestError::World("Chest guard Piglin missing".to_string()))?;
                let chest_guard_ref = chest_guard
                    .cast_any()
                    .downcast_ref::<PiglinEntity>()
                    .ok_or_else(|| GameTestError::World("Expected PiglinEntity".to_string()))?;
                player.use_block(&test.absolute_pos(&chest_pos), Hand::Right)?;
                let angry_after_chest = chest_guard_ref
                    .mob_entity
                    .with_brain(chest_guard_ref, |b| b.get(types::ANGRY_AT).copied())
                    == Some(player_uuid);
                chest_guard.get_entity().remove();
                test.assert_true(
                    angry_after_chest,
                    "Opening a chest within line of sight did not anger nearby Piglin",
                )
            }
        })
        .then_execute(move |test| {
            let world = world_spawn_convert.clone();
            let id_slot = convert_id_spawn.clone();
            async move {
                let convert = spawn_test_piglin(
                    &test,
                    &world,
                    Vector3::new(4.5, 1.0, 6.5),
                    player_rel,
                    false,
                )?;
                let convert_ref = convert
                    .cast_any()
                    .downcast_ref::<PiglinEntity>()
                    .ok_or_else(|| GameTestError::World("Expected PiglinEntity".to_string()))?;
                if !convert_ref
                    .add_to_inventory(ItemStack::new(2, &Item::GOLD_NUGGET))
                    .is_empty()
                {
                    return Err(GameTestError::World("Failed to stock piglin inventory".to_string()));
                }
                convert_ref.set_time_in_overworld(295);
                id_slot.store(convert.get_entity().entity_id, Ordering::Relaxed);
                Ok(())
            }
        })
        .then_idle(10)
        .then_execute(move |test| {
            let world = world_convert_check.clone();
            let id_slot = convert_id.clone();
            async move {
                let removed = find_piglin(&world, id_slot.load(Ordering::Relaxed)).is_none();
                let bounds = arena_box(&test);
                let entities = world.get_entities_at_box(&bounds);
                let zombified_with_nausea = entities.iter().any(|entity| {
                    entity.get_entity().entity_type == &EntityType::ZOMBIFIED_PIGLIN
                        && entity.get_living_entity().is_some_and(|living| {
                            living
                                .active_effects
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .get(&StatusEffect::NAUSEA)
                                .is_some_and(|eff| eff.duration > 0 && eff.duration <= 200 && eff.amplifier == 0)
                        })
                });
                let dropped_nuggets = entities.iter().any(|entity| {
                    entity.get_item_entity().is_some_and(|item_entity| {
                        let stack = item_entity
                            .get_item_stack()
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        stack.item.id == Item::GOLD_NUGGET.id && stack.item_count == 2
                    })
                });
                test.assert_true(
                    removed && zombified_with_nausea && dropped_nuggets,
                    "Overworld Piglin did not convert to ZombifiedPiglin with Nausea and dropped inventory",
                )
            }
        })
        .then_succeed();

    Ok(())
}

pub(super) async fn test_piglin_brute_attacks_wither_skeleton(
    test: GameTestContext,
) -> GameTestResult<()> {
    build_arena(&test).await?;
    test.execute_command(&BlockPos::new(4, 1, 4), "summon minecraft:piglin_brute")
        .await?;
    let skeleton = test
        .spawn_entity("minecraft:wither_skeleton", Vector3::new(4.5, 1.0, 5.5))
        .await?;
    skeleton.set_no_ai(true)?;
    let world = server_world(&test)?;
    let target = world
        .get_entity_by_id(skeleton.entity_id())
        .ok_or_else(|| GameTestError::World("Missing Wither Skeleton".into()))?;
    let brute = world
        .get_entities_at_box(&arena_box(&test))
        .into_iter()
        .find(|entity| entity.get_entity().entity_type == &EntityType::PIGLIN_BRUTE)
        .ok_or_else(|| GameTestError::World("Missing Piglin Brute".into()))?;
    test.succeed_when(move |test| {
        let target = target.clone();
        let brute = brute.clone();
        async move {
            test.assert_true(
                target
                    .get_living_entity()
                    .is_some_and(|living| living.health.load() < living.get_max_health())
                    && brute.get_mob().is_some_and(|mob| {
                        mob.get_mob_entity()
                            .brain_has_memory_value(types::ATTACK_COOLING_DOWN.id())
                    }),
                "Piglin Brute should hit the Wither Skeleton and enter melee cooldown",
            )
        }
    })
}
