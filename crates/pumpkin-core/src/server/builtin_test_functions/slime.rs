use crate::plugin::api::events::entity::AttributeCause;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_data::{
    Block, attributes::Attributes, effect::StatusEffect, potion::Effect,
    trial_spawner::TrialSpawnerKey,
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
    text::{TextComponent, color::NamedColor},
};

use super::TestEventHandlers;

use crate::{
    block::entities::trial_spawner::{TrialSpawner, TrialSpawnerFullConfig},
    entity::{EntityBase, mob::cube_mob::CubeMob},
    plugin::{BoxFuture, EventRwHandler, api::events::entity::slime_split::SlimeSplitEvent},
    server::{Server, server_test_manager::server_world},
    world::{
        World,
        scoreboard::{CollisionRule, NameTagVisibility, Team},
    },
};

const ARENA_SIZE: i32 = 9;
const CENTER: Vector3<f64> = Vector3::new(4.5, 1.0, 4.5);

async fn spawn_without_ai(
    test: &GameTestContext,
    name: &str,
) -> GameTestResult<Arc<dyn EntityBase>> {
    let handle = test.spawn_entity(name, CENTER).await?;
    handle.set_no_ai(true)?;
    server_world(test)?
        .get_entity_by_id(handle.entity_id())
        .ok_or_else(|| GameTestError::World(format!("Spawned {name} is missing")))
}

fn cube(entity: &dyn EntityBase) -> GameTestResult<&dyn CubeMob> {
    entity
        .get_mob()
        .and_then(|mob| mob.as_cube_mob())
        .ok_or_else(|| GameTestError::World("Entity is not a cube mob".to_string()))
}

/// Cancels the split of a cube that is still in the world.
struct CancelSplit {
    world: Arc<World>,
    entity_id: i32,
    found_parent: AtomicBool,
}

impl EventRwHandler<SlimeSplitEvent> for CancelSplit {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut SlimeSplitEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.entity_id
                && self.world.get_entity_by_id(event.entity_id).is_some()
            {
                self.found_parent.store(true, Ordering::Relaxed);
                event.cancelled = true;
            }
        })
    }
}

/// Removes the team of a test when the test ends, however it ends.
struct TestTeam {
    world: Arc<World>,
    name: String,
}

impl Drop for TestTeam {
    fn drop(&mut self) {
        self.world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove_team(&*self.world, &self.name);
    }
}

fn team(name: &str) -> Team {
    Team {
        name: name.to_string(),
        display_name: TextComponent::text(name.to_string()),
        options: 0,
        nametag_visibility: NameTagVisibility::Always,
        collision_rule: CollisionRule::Always,
        color: Some(NamedColor::White),
        death_message_visibility: NameTagVisibility::Always,
        player_prefix: TextComponent::empty(),
        player_suffix: TextComponent::empty(),
        players: Vec::new(),
    }
}

pub(super) async fn test_slime_splits_into_named_halves(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(ARENA_SIZE, 7, ARENA_SIZE).await?;
    test.build_floor(ARENA_SIZE, ARENA_SIZE, &Block::STONE)
        .await?;

    let world = server_world(&test)?;
    let server = world
        .server
        .upgrade()
        .ok_or_else(|| GameTestError::World("Server is gone".to_string()))?;
    let cancelled = spawn_without_ai(&test, "minecraft:slime").await?;
    cube(cancelled.as_ref())?.set_size(2, true);
    if let Some(living) = cancelled.get_living_entity() {
        living.health.store(0.0);
    }
    let entity_id = cancelled.get_entity().entity_id;
    let handler = Arc::new(CancelSplit {
        world: world.clone(),
        entity_id,
        found_parent: AtomicBool::new(false),
    });
    let handlers = TestEventHandlers::new(&server.plugin_manager, entity_id);
    handlers.register::<SlimeSplitEvent>(handler.clone());
    cancelled.get_entity().remove();
    drop(handlers);
    test.assert_true(
        handler.found_parent.load(Ordering::Relaxed),
        "The split event could not find the parent in the world",
    )?;

    let slime = spawn_without_ai(&test, "minecraft:slime").await?;
    cube(slime.as_ref())?.set_size(4, true);
    let name = TextComponent::text("Splitter");
    slime.set_custom_name(name.clone());
    if let Some(living) = slime.get_living_entity() {
        living.add_effect(Effect {
            effect_type: &StatusEffect::SPEED,
            duration: 1200,
            amplifier: 0,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: false,
        });
    }
    let parent_id = slime.get_entity().entity_id;

    let team_name = format!("slimes_{parent_id}");
    world
        .scoreboard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .add_team(&*world, team(&team_name));
    slime.get_entity().join_team(&team_name);
    let team = Arc::new(TestTeam {
        world: world.clone(),
        name: team_name,
    });
    slime.kill(slime.as_ref());

    let center = test.absolute_vec(CENTER);
    test.succeed_when(move |test| {
        let world = world.clone();
        let (team, name) = (team.clone(), name.clone());
        let parent = slime.clone();
        async move {
            let halves: Vec<_> = world
                .get_all_at_box(&BoundingBox::of_size(center, 8.0, 8.0, 8.0))
                .into_iter()
                .filter(|entity| {
                    entity.get_entity().entity_id != parent_id && cube(entity.as_ref()).is_ok()
                })
                .collect();
            test.assert_true(
                (2..=4).contains(&halves.len()),
                "The slime has not split into two to four slimes",
            )?;
            test.assert_true(parent.get_team_name().is_none(), "Parent kept its team")?;
            for half in halves {
                test.assert_true(
                    cube(half.as_ref())?.get_size() == 2,
                    "A split slime does not have half the size",
                )?;
                test.assert_true(
                    half.get_entity().custom_name.load().as_ref() == &Some(name.clone()),
                    "A split slime lost the name of its parent",
                )?;
                test.assert_true(
                    half.get_team_name().as_ref() == Some(&team.name),
                    "A split slime left the team of its parent",
                )?;
                test.assert_true(
                    half.get_living_entity()
                        .is_some_and(|living| living.has_effect(&StatusEffect::SPEED)),
                    "A split slime lost the effects of its parent",
                )?;
            }
            Ok(())
        }
    })?;
    Ok(())
}

pub(super) async fn test_slime_hurts_iron_golem_on_contact(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(ARENA_SIZE, 7, ARENA_SIZE).await?;
    test.build_floor(ARENA_SIZE, ARENA_SIZE, &Block::STONE)
        .await?;

    let golem = spawn_without_ai(&test, "minecraft:iron_golem").await?;
    let slime = test.spawn_entity("minecraft:slime", CENTER).await?;
    let slime = server_world(&test)?
        .get_entity_by_id(slime.entity_id())
        .ok_or_else(|| GameTestError::World("Spawned slime is missing".to_string()))?;
    cube(slime.as_ref())?.set_size(2, true);

    test.succeed_when(move |test| {
        let golem = golem.clone();
        async move {
            test.assert_true(
                golem
                    .get_living_entity()
                    .is_some_and(|living| living.health.load() < living.get_max_health()),
                "The slime has not hurt the iron golem",
            )
        }
    })?;
    Ok(())
}

pub(super) async fn test_slime_scales_in_place(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(ARENA_SIZE, 7, ARENA_SIZE).await?;
    test.build_floor(ARENA_SIZE, ARENA_SIZE, &Block::STONE)
        .await?;
    for (y, z) in (1..=3).flat_map(|y| (3..=5).map(move |z| (y, z))) {
        test.set_block_default(&BlockPos::new(5, y, z), &Block::STONE)
            .await?;
    }

    let slime = spawn_without_ai(&test, "minecraft:slime").await?;
    cube(slime.as_ref())?.set_size(1, true);
    let start = slime.get_entity().pos.load();
    let scaled = slime.clone();
    test.start_sequence()
        .then_idle(2)
        .then_execute(move |_| {
            let slime = scaled.clone();
            async move {
                if let Some(living) = slime.get_living_entity() {
                    living.set_attribute_base(&Attributes::SCALE, 4.0, AttributeCause::Unknown);
                }
                Ok(())
            }
        })
        .then_idle(3)
        .then_execute(move |test| {
            let slime = slime.clone();
            async move {
                let entity = slime.get_entity();
                test.assert_true(
                    entity.entity_dimension.load().width > 2.0,
                    "The slime has not grown",
                )?;
                test.assert_true(
                    entity.pos.load() == start,
                    "The slime moved away from the wall while growing",
                )
            }
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_trial_spawner_loads_slime_data(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(ARENA_SIZE, 7, ARENA_SIZE).await?;
    test.build_floor(ARENA_SIZE, ARENA_SIZE, &Block::STONE)
        .await?;

    let config = TrialSpawnerFullConfig::from_key(&TrialSpawnerKey::SmallMeleeSlime);
    let mut data = config
        .normal
        .spawn_potentials
        .iter()
        .find(|entry| entry.weight == 1)
        .ok_or_else(|| GameTestError::World("Missing rare slime spawn".to_string()))?
        .data
        .clone();
    let slime = &mut data.entity;
    let pos = test.absolute_vec(CENTER);
    slime.put_list("Pos", vec![pos.x.into(), pos.y.into(), pos.z.into()]);
    slime.put_bool("NoAI", true);
    let uuid = uuid::Uuid::new_v4();
    slime.put_uuid("UUID", uuid);

    // The rider conflicts with its vehicle only after the vehicle enters the world.
    let mut rider = NbtCompound::new();
    rider.put_string("id", "minecraft:zombie".to_string());
    rider.put_uuid("UUID", uuid);
    let mut child = NbtCompound::new();
    let child_uuid = uuid::Uuid::new_v4();
    child.put_string("id", "minecraft:chicken".to_string());
    child.put_uuid("UUID", child_uuid);
    rider.put_list("Passengers", vec![child.into()]);
    slime.put_list("Passengers", vec![rider.into()]);

    let world = server_world(&test)?;
    let spawner_pos = test.absolute_pos(&BlockPos::new(4, 1, 4));
    let mut spawner = TrialSpawner::default();
    let mut rules = NbtCompound::new();
    rules.put_int("block_light_limit", 15);
    let mut spawn = data.to_nbt();
    spawn.put_compound("custom_spawn_rules", rules);
    let mut saved = NbtCompound::new();
    saved.put_compound("spawn_data", spawn);
    spawner.load(&saved);
    test.assert_true(
        spawner.spawn_mob(&world, spawner_pos).is_none(),
        "A slime spawned below its required block light",
    )?;

    spawner.data.next_spawn_data = Some(data);
    let slime = spawner
        .spawn_mob(&world, spawner_pos)
        .ok_or_else(|| GameTestError::World("No slime was spawned".to_string()))?
        .entity;
    test.assert_true(
        cube(slime.as_ref())?.get_size() == 3,
        "The slime lost its configured size",
    )?;
    test.assert_true(
        slime.get_entity().pos.load() == pos,
        "The slime ignored its configured position",
    )?;
    test.assert_true(
        slime
            .get_mob()
            .is_some_and(|mob| mob.get_mob_entity().is_no_ai()),
        "The slime lost the rest of the spawn data",
    )?;
    test.assert_true(
        !slime.get_entity().has_passengers(),
        "The rejected rider stayed attached",
    )?;
    test.assert_true(
        world.get_entity_by_uuid(child_uuid).is_none(),
        "A rejected rider's passenger spawned",
    )?;

    slime
        .get_entity()
        .set_pos(test.absolute_vec(Vector3::new(4.5, 5.0, 4.5)));
    test.assert_true(
        spawner.spawn_mob(&world, spawner_pos).is_none(),
        "A slime with a UUID in use counted as spawned",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_magma_cube_leaps_in_lava(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(ARENA_SIZE, 7, ARENA_SIZE).await?;
    test.build_floor(ARENA_SIZE, ARENA_SIZE, &Block::STONE)
        .await?;
    for (x, y, z) in
        (2..=6).flat_map(|x| (1..=5).flat_map(move |y| (2..=6).map(move |z| (x, y, z))))
    {
        let wall = x == 2 || x == 6 || z == 2 || z == 6;
        test.set_block_default(
            &BlockPos::new(x, y, z),
            if wall { &Block::STONE } else { &Block::LAVA },
        )
        .await?;
    }

    let handle = test
        .spawn_entity("minecraft:magma_cube", Vector3::new(4.5, 2.5, 4.5))
        .await?;
    let magma_cube = server_world(&test)?
        .get_entity_by_id(handle.entity_id())
        .ok_or_else(|| GameTestError::World("Spawned magma cube is missing".to_string()))?;
    cube(magma_cube.as_ref())?.set_size(2, true);

    // Swimming up like other mobs never gets faster than about 0.04.
    let surface = test.absolute_vec(Vector3::new(0.0, 4.0, 0.0)).y;
    test.succeed_when(move |test| {
        let magma_cube = magma_cube.clone();
        async move {
            let entity = magma_cube.get_entity();
            test.assert_true(
                entity.pos.load().y < surface && entity.velocity.load().y > 0.1,
                "The magma cube has not leapt up inside the lava",
            )
        }
    })?;
    Ok(())
}
