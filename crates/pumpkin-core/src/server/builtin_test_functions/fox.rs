use std::sync::Arc;
use std::sync::atomic::Ordering;

use pumpkin_data::Block;
use pumpkin_data::block_properties::{CaveVinesLikeProperties, NetherWartLikeProperties};
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::GameMode;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::ageable::AgeableMob;
use crate::entity::mob::Mob;
use crate::entity::passive::fox::FoxEntity;
use crate::entity::player::Player;
use crate::entity::projectile::ThrownItemEntity;
use crate::entity::projectile::arrow::ArrowEntity;
use crate::entity::projectile::wind_charge::{WIND_CHARGE_GRAVITY, WindChargeEntity};
use crate::entity::{Entity, EntityBase};
use crate::server::server_test_manager::server_world;

fn test_box(test: &GameTestContext, w: f64, h: f64, d: f64) -> BoundingBox {
    let p0 = test.absolute_vec(Vector3::new(0.0, 0.0, 0.0));
    let p1 = test.absolute_vec(Vector3::new(w, h, d));
    BoundingBox::new(
        Vector3::new(p0.x.min(p1.x), p0.y.min(p1.y), p0.z.min(p1.z)),
        Vector3::new(p0.x.max(p1.x), p0.y.max(p1.y), p0.z.max(p1.z)),
    )
}

async fn build_walls(test: &GameTestContext, w: i32, h: i32, d: i32) -> GameTestResult<()> {
    for x in 0..w {
        for z in 0..d {
            if x == 0 || x == w - 1 || z == 0 || z == d - 1 {
                for y in 1..h {
                    test.set_block_default(&BlockPos::new(x, y, z), &Block::STONE)
                        .await?;
                }
            }
        }
    }
    Ok(())
}

async fn spawn_survival_player(
    test: &GameTestContext,
    name: &str,
    pos: Vector3<f64>,
) -> GameTestResult<Arc<Player>> {
    let player_id = test
        .spawn_simulated_player(name, pos, GameMode::Survival)
        .await?
        .entity_id();
    server_world(test)?
        .get_player_by_id(player_id)
        .ok_or_else(|| GameTestError::World("Simulated player not in world".to_string()))
}

pub(super) async fn test_fox_eating_pickup_and_death_drop(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    build_walls(&test, 5, 4, 5).await?;

    let world = server_world(&test)?;
    let pos = test.absolute_vec(Vector3::new(2.5, 1.0, 2.5));
    let fox = FoxEntity::new(Entity::new(world, pos, &EntityType::FOX));
    fox.mob_entity.set_no_ai(true);
    let spawn_world = server_world(&test)?;
    test.assert_true(spawn_world.spawn_entity(fox.clone()), "Could not spawn fox")?;

    // Drop a stack of 3 apples; live pickup (after 10-tick delay) takes 1 and drops 2 remainder.
    test.spawn_item_at("minecraft:apple", 3, Vector3::new(2.5, 1.1, 2.5))
        .await?;

    let fox_wait = fox.clone();
    let fox_eat = fox;
    let death_check_pos = BlockPos::new(2, 1, 2);

    test.start_sequence()
        .then_wait_until(move |test| {
            let fox = fox_wait.clone();
            async move {
                let held = fox
                    .mob_entity
                    .living_entity
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&EquipmentSlot::MAIN_HAND);
                test.assert_true(
                    held.item.id == Item::APPLE.id && held.item_count == 1,
                    "Fox did not pick up 1 apple",
                )
            }
        })
        .then_execute(move |test| {
            let fox = fox_eat.clone();
            async move {
                test.assert_item_entity_count("minecraft:apple", &death_check_pos, 3.0, 2)
                    .await?;

                // Advance past 600 eating ticks on ground (AI enabled) to consume the held apple.
                fox.mob_entity.set_no_ai(false);
                fox.get_entity().on_ground.store(true, Ordering::Relaxed);
                for _ in 0..601 {
                    fox.before_mob_ai_step();
                }
                let after_eat = fox
                    .mob_entity
                    .living_entity
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&EquipmentSlot::MAIN_HAND);
                test.assert_true(
                    after_eat.is_empty(),
                    "Fox did not consume its held apple after 600 ticks",
                )?;

                // Death must always drop a held item via `pre_drop_death_loot`.
                fox.mob_entity
                    .set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, &Item::EMERALD));
                fox.damage(&*fox, 100.0, DamageType::GENERIC_KILL);
                Ok(())
            }
        })
        .then_idle(2)
        .then_execute(move |test| async move {
            test.assert_item_entity_count("minecraft:emerald", &death_check_pos, 4.0, 1)
                .await
        })
        .then_succeed();

    Ok(())
}

pub(super) async fn test_fox_berry_harvesting_and_bush_immunity(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(8, 5, 6).await?;
    test.build_floor(8, 6, &Block::GRASS_BLOCK).await?;
    build_walls(&test, 8, 4, 6).await?;

    let mut bush_props = NetherWartLikeProperties::default(&Block::SWEET_BERRY_BUSH);
    bush_props.age = 3;
    let bush_pos = BlockPos::new(2, 1, 3);
    test.set_block(&bush_pos, bush_props.to_state_id(&Block::SWEET_BERRY_BUSH))
        .await?;

    let mut vine_props = CaveVinesLikeProperties::default(&Block::CAVE_VINES);
    vine_props.berries = true;
    let support_pos = BlockPos::new(5, 2, 3);
    let vine_pos = BlockPos::new(5, 1, 3);
    test.set_block_default(&support_pos, &Block::STONE).await?;
    test.set_block(&vine_pos, vine_props.to_state_id(&Block::CAVE_VINES))
        .await?;

    let world = server_world(&test)?;
    let bush_start = test.absolute_vec(Vector3::new(2.1, 1.0, 3.5));
    let bush_across = test.absolute_vec(Vector3::new(2.9, 1.0, 3.5));
    let bush_fox = FoxEntity::new(Entity::new(world.clone(), bush_start, &EntityType::FOX));
    // Slide horizontally across the bush cell so SweetBerryBushBlock::on_entity_collision
    // exercises its horizontal-movement damage path.
    bush_fox
        .get_entity()
        .set_velocity((bush_across - bush_start).normalize() * 0.25);
    let vine_fox = FoxEntity::new(Entity::new(
        world.clone(),
        test.absolute_vec(Vector3::new(4.5, 1.0, 3.5)),
        &EntityType::FOX,
    ));
    test.assert_true(
        world.spawn_entity(bush_fox.clone()),
        "Could not spawn bush fox",
    )?;
    test.assert_true(world.spawn_entity(vine_fox), "Could not spawn vine fox")?;

    let mut harvested_bush = NetherWartLikeProperties::default(&Block::SWEET_BERRY_BUSH);
    harvested_bush.age = 1;
    let harvested_bush_id = harvested_bush.to_state_id(&Block::SWEET_BERRY_BUSH);

    let mut harvested_vine = CaveVinesLikeProperties::default(&Block::CAVE_VINES);
    harvested_vine.berries = false;
    let harvested_vine_id = harvested_vine.to_state_id(&Block::CAVE_VINES);

    test.succeed_when(move |test| {
        let bush_fox = bush_fox.clone();
        async move {
            test.assert_true(
                (bush_fox.get_entity().pos.load() - bush_start).horizontal_length_squared() > 0.01,
                "Fox should move horizontally through the sweet berry bush",
            )?;
            test.assert_true(
                (bush_fox.mob_entity.living_entity.health.load() - 10.0).abs() < 0.01,
                "Fox should be immune to sweet berry bush collision damage",
            )?;
            test.assert_block_state(&bush_pos, harvested_bush_id)
                .await?;
            test.assert_block_state(&vine_pos, harvested_vine_id).await
        }
    })?;

    Ok(())
}

pub(super) async fn test_fox_trust_and_breeding_inheritance(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 5, 7).await?;
    test.build_floor(7, 7, &Block::GRASS_BLOCK).await?;
    build_walls(&test, 7, 4, 7).await?;

    let player = spawn_survival_player(&test, "FoxTamer", Vector3::new(1.5, 1.0, 3.5)).await?;
    let world = server_world(&test)?;
    let parent1 = FoxEntity::new(Entity::new(
        world.clone(),
        test.absolute_vec(Vector3::new(3.2, 1.0, 3.5)),
        &EntityType::FOX,
    ));
    let parent2 = FoxEntity::new(Entity::new(
        world.clone(),
        test.absolute_vec(Vector3::new(3.8, 1.0, 3.5)),
        &EntityType::FOX,
    ));
    parent1.add_trusted(player.gameprofile.id);
    parent2.add_trusted(player.gameprofile.id);
    parent1.set_sitting(true);
    parent2.set_sitting(true);
    test.assert_true(
        world.spawn_entity(parent1.clone()),
        "Could not spawn parent1",
    )?;
    test.assert_true(
        world.spawn_entity(parent2.clone()),
        "Could not spawn parent2",
    )?;

    let player_uuid = player.gameprofile.id;
    let area = test_box(&test, 7.0, 5.0, 7.0);
    let p1 = parent1.clone();
    let p2 = parent2.clone();
    let world_breed = world;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| {
            let p1 = p1.clone();
            let p2 = p2.clone();
            let player = player.clone();
            async move {
                let mut stack1 = ItemStack::new(1, &Item::SWEET_BERRIES);
                let mut stack2 = ItemStack::new(1, &Item::SWEET_BERRIES);
                test.assert_true(
                    EntityBase::interact(p1.as_ref(), &player, &mut stack1)
                        && EntityBase::interact(p2.as_ref(), &player, &mut stack2),
                    "Could not feed foxes with sweet berries",
                )?;
                Ok(())
            }
        })
        .then_wait_until(move |test| {
            let world = world_breed.clone();
            let p1_id = parent1.get_entity().entity_id;
            let p2_id = parent2.get_entity().entity_id;
            async move {
                let has_trusted_baby = world.get_entities_at_box(&area).into_iter().any(|entity| {
                    let id = entity.get_entity().entity_id;
                    id != p1_id
                        && id != p2_id
                        && entity
                            .get_mob()
                            .and_then(|m| m.cast_any().downcast_ref::<FoxEntity>())
                            .is_some_and(|baby| baby.is_baby() && baby.trusts(player_uuid))
                });
                test.assert_true(
                    has_trusted_baby,
                    "Bred baby fox did not inherit trust from breeder",
                )
            }
        })
        .then_succeed();

    Ok(())
}

/// Shooter AI is disabled so only the projectile can trigger the defense.
async fn assert_fox_defends_trusted_player_from_projectile(
    test: GameTestContext,
    shooter_type: &str,
    projectile: impl FnOnce(Entity, &Entity, Vector3<f64>) -> Arc<dyn EntityBase>,
    projectile_type: &'static EntityType,
) -> GameTestResult<()> {
    test.set_dimensions(9, 5, 5).await?;
    test.build_floor(9, 5, &Block::STONE).await?;
    build_walls(&test, 9, 4, 5).await?;
    // Shade, so the skeleton does not burn.
    test.set_block_default(&BlockPos::new(7, 3, 2), &Block::STONE)
        .await?;

    let player = spawn_survival_player(&test, "FoxFriend", Vector3::new(1.5, 1.0, 2.5)).await?;
    let world = server_world(&test)?;
    let fox = FoxEntity::new(Entity::new(
        world.clone(),
        test.absolute_vec(Vector3::new(2.5, 1.0, 1.5)),
        &EntityType::FOX,
    ));
    fox.add_trusted(player.gameprofile.id);
    test.assert_true(world.spawn_entity(fox.clone()), "Could not spawn fox")?;

    let shooter = test
        .spawn_entity(shooter_type, Vector3::new(7.5, 1.0, 2.5))
        .await?;
    shooter.set_no_ai(true)?;
    let shooter_id = shooter.entity_id();
    let shooter = world
        .get_entity_by_id(shooter_id)
        .ok_or_else(|| GameTestError::World("Spawned shooter is missing".to_string()))?;

    let start = test.absolute_vec(Vector3::new(4.5, 2.2, 2.5));
    let flight = test.absolute_vec(Vector3::new(1.5, 2.2, 2.5)) - start;
    let projectile = projectile(
        Entity::new(world.clone(), start, projectile_type),
        shooter.get_entity(),
        flight,
    );
    test.assert_true(world.spawn_entity(projectile), "Could not spawn projectile")?;

    test.succeed_when(move |test| {
        let fox = fox.clone();
        async move {
            test.assert_true(
                fox.mob_entity
                    .get_target()
                    .is_some_and(|target| target.get_entity().entity_id == shooter_id),
                "Fox did not defend its trusted player from the shooter",
            )
        }
    })?;

    Ok(())
}

pub(super) async fn test_fox_defends_trusted_player_from_arrow(
    test: GameTestContext,
) -> GameTestResult<()> {
    assert_fox_defends_trusted_player_from_projectile(
        test,
        "minecraft:skeleton",
        |entity, owner, flight| {
            let arrow = ArrowEntity::new(entity, Some(owner));
            arrow.set_velocity(flight.x, flight.y, flight.z, 1.6, 0.0);
            Arc::new(arrow)
        },
        &EntityType::ARROW,
    )
    .await
}

pub(super) async fn test_fox_defends_trusted_player_from_wind_charge(
    test: GameTestContext,
) -> GameTestResult<()> {
    assert_fox_defends_trusted_player_from_projectile(
        test,
        "minecraft:breeze",
        |entity, owner, flight| {
            let wind_charge = ThrownItemEntity::owned(entity, owner, WIND_CHARGE_GRAVITY);
            wind_charge.set_velocity(flight.x, flight.y, flight.z, 1.5, 0.0);
            Arc::new(WindChargeEntity::new_breeze(wind_charge))
        },
        &EntityType::BREEZE_WIND_CHARGE,
    )
    .await
}
