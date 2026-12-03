use std::sync::Arc;

use pumpkin_data::dimension::Dimension;
use pumpkin_data::environment_attribute::Activity;

use super::PiglinBruteEntity;
use crate::entity::EntityBase;
use crate::entity::ai::brain::{
    Brain, BrainProvider, BrainState,
    activity::{ActivityData, create_priority_pairs},
    behavior::{
        DoNothing, MoveToTargetSink, Timed,
        poi_walk::{stroll_around_poi, stroll_to_poi},
        random_stroll, run_one,
    },
    memory::{GlobalPos, MemoryModuleId, PackedMemories, types},
};
use crate::entity::mob::Mob;

const SPEED_MULTIPLIER_WHEN_IDLING: f32 = 0.6;
const HOME_CLOSE_ENOUGH_DISTANCE: i32 = 2;
const HOME_TOO_FAR_DISTANCE: i32 = 100;
const HOME_STROLL_AROUND_DISTANCE: i32 = 5;

const MEMORIES: [MemoryModuleId; 2] = [types::HOME.id(), types::ATTACK_TARGET.id()];

pub(super) fn make_brain(brute: &PiglinBruteEntity, packed: &PackedMemories) -> Brain {
    let mut brain = BrainProvider {
        memory_types: &MEMORIES,
        sensor_types: &[],
        activities,
    }
    .make_brain(brute, packed);

    if brain.get(types::HOME).is_none() {
        let entity = brute.get_entity();
        let world = entity.world.load();
        if let Some(dimension) = Dimension::from_name(world.dimension.minecraft_name) {
            brain.set(
                types::HOME,
                GlobalPos::new(dimension, entity.block_pos.load()),
            );
        } else {
            tracing::debug!(
                "Cannot initialize Piglin Brute HOME in unregistered dimension {}",
                world.dimension.minecraft_name
            );
        }
    }

    brain
}

pub(super) fn update_activity(brain: &mut BrainState, target: Option<Arc<dyn EntityBase>>) {
    brain.set_optional(types::ATTACK_TARGET, target);
    brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Idle]);
}

fn activities(_mob: &dyn Mob) -> Vec<ActivityData> {
    vec![
        ActivityData::new(
            Activity::Idle,
            create_priority_pairs(
                0,
                vec![
                    Box::new(Timed::new(MoveToTargetSink::default())),
                    Box::new(run_one(vec![
                        (
                            Box::new(random_stroll::stroll(SPEED_MULTIPLIER_WHEN_IDLING)),
                            2,
                        ),
                        (
                            Box::new(stroll_to_poi::create(
                                types::HOME,
                                SPEED_MULTIPLIER_WHEN_IDLING,
                                HOME_CLOSE_ENOUGH_DISTANCE,
                                HOME_TOO_FAR_DISTANCE,
                            )),
                            2,
                        ),
                        (
                            Box::new(stroll_around_poi::create(
                                types::HOME,
                                SPEED_MULTIPLIER_WHEN_IDLING,
                                HOME_STROLL_AROUND_DISTANCE,
                            )),
                            2,
                        ),
                        (Box::new(DoNothing::new(30, 60)), 1),
                    ])),
                ],
            ),
            Vec::new(),
            vec![types::WALK_TARGET.id(), types::PATH.id()],
        ),
        ActivityData::with_gate_memory(Activity::Fight, 0, Vec::new(), types::ATTACK_TARGET.id()),
    ]
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pumpkin_data::Block;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    use super::*;
    use crate::entity::Entity;
    use crate::entity::ai::brain::memory::walk_target::WalkTarget;
    use crate::entity::ai::test_support::{world, world_in_dimension};
    use crate::entity::mob::Mob;
    use crate::entity::mob::spawn::EntitySpawnReason;
    use crate::world::World;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn new_brute(world: &Arc<World>, position: Vector3<f64>) -> Arc<PiglinBruteEntity> {
        PiglinBruteEntity::new(Entity::new(
            world.clone(),
            position,
            &EntityType::PIGLIN_BRUTE,
        ))
    }

    fn prepare_flat_world(world: &Arc<World>) {
        for chunk_x in -1..=1 {
            for chunk_z in -1..=1 {
                world.level.loaded_chunks.insert(
                    Vector2::new(chunk_x, chunk_z),
                    ChunkData::empty_sync(chunk_x, chunk_z),
                );
            }
        }
        for x in -16..32 {
            for z in -16..32 {
                world.set_block_state(
                    &BlockPos::new(x, 63, z),
                    Block::STONE.default_state.id,
                    BlockFlags::empty(),
                );
            }
        }
    }

    #[tokio::test]
    async fn home_is_initialized_from_the_brutes_dimension_and_block_position() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        let brute = new_brute(&world, Vector3::new(14.8, 65.2, -2.1));

        brute.finalize_spawn(&world, EntitySpawnReason::Natural, None);
        let home = brute
            .mob_entity
            .with_brain(brute.as_ref(), |brain| brain.get(types::HOME).copied());
        world.level.shutdown().await;

        assert_eq!(
            home,
            Some(GlobalPos::new(
                &Dimension::THE_NETHER,
                BlockPos::new(14, 65, -3),
            ))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_saved_home_is_restored_instead_of_replaced_by_spawn_position() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::OVERWORLD.clone());
        let brute = new_brute(&world, Vector3::new(14.0, 65.0, -2.0));
        let saved_home = GlobalPos::new(&Dimension::THE_NETHER, BlockPos::new(8, 70, 9));
        let mut original = make_brain(&brute, &PackedMemories::empty());
        original.set(types::HOME, saved_home);
        brute.mob_entity.set_brain(original);
        let mut saved = pumpkin_nbt::compound::NbtCompound::new();
        brute.mob_entity.write_mob_nbt(brute.as_ref(), &mut saved);
        let packed = PackedMemories::from_nbt(saved.get_compound("Brain").ok_or("missing Brain")?);
        let restored = make_brain(&brute, &packed);
        let home = restored.get(types::HOME).copied();
        world.level.shutdown().await;

        assert_eq!(home, Some(saved_home));
        Ok(())
    }

    #[tokio::test]
    async fn an_unregistered_saved_dimension_falls_back_to_spawn_home() -> TestResult {
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_nbt::tag::NbtTag;

        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::OVERWORLD.clone());
        let brute = new_brute(&world, Vector3::new(14.0, 65.0, -2.0));
        let mut saved_home = NbtCompound::new();
        saved_home.put_string("dimension", "minecraft:unregistered".to_owned());
        saved_home.put("pos", NbtTag::IntArray(vec![1, 2, 3]));
        let mut memory = NbtCompound::new();
        memory.put("value", NbtTag::Compound(saved_home));
        let mut memories = NbtCompound::new();
        memories.put_compound(types::HOME.id().name(), memory);
        let mut saved = NbtCompound::new();
        saved.put_compound("memories", memories);

        let brain = make_brain(&brute, &PackedMemories::from_nbt(&saved));
        let home = brain.get(types::HOME).copied();
        world.level.shutdown().await;

        assert_eq!(
            home,
            Some(GlobalPos::new(
                &Dimension::OVERWORLD,
                BlockPos::new(14, 65, -2),
            ))
        );
        Ok(())
    }

    #[tokio::test]
    async fn combat_activity_clears_idle_walk_targets_without_ticking_idle_movement() -> TestResult
    {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let brute = new_brute(&world, Vector3::new(0.0, 64.0, 0.0));
        let home = GlobalPos::new(&Dimension::OVERWORLD, BlockPos::new(16, 64, 0));
        brute.mob_entity.with_brain(brute.as_ref(), |brain| {
            brain.set(
                types::WALK_TARGET,
                WalkTarget::from_block_pos(home.pos, SPEED_MULTIPLIER_WHEN_IDLING, 0),
            );
        });
        let target: Arc<dyn EntityBase> = crate::entity::passive::cow::CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        brute.mob_entity.set_target(Some(target.clone()));

        brute.custom_server_ai_step(brute.as_ref());
        let (fighting, walk_target, current_target) =
            brute.mob_entity.with_brain(brute.as_ref(), |brain| {
                (
                    brain.is_active(Activity::Fight),
                    brain.get(types::WALK_TARGET).is_some(),
                    brain
                        .get(types::ATTACK_TARGET)
                        .is_some_and(|stored| Arc::ptr_eq(stored, &target)),
                )
            });
        brute.mob_entity.set_target(None);
        brute.custom_server_ai_step(brute.as_ref());
        let resumed_idle = brute
            .mob_entity
            .with_brain(brute.as_ref(), |brain| brain.is_active(Activity::Idle));
        world.level.shutdown().await;

        assert!(fighting);
        assert!(!walk_target);
        assert!(current_target);
        assert!(resumed_idle);
        Ok(())
    }

    #[tokio::test]
    async fn a_brute_farther_than_home_close_enough_walks_toward_home() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let brute = new_brute(&world, Vector3::new(16.0, 64.0, 0.0));
        let home = GlobalPos::new(&Dimension::OVERWORLD, BlockPos::new(0, 64, 0));
        let mut brain = make_brain(&brute, &PackedMemories::empty());
        brain.set(types::HOME, home);

        let mut walked_home = false;
        for time in 1..=2_000 {
            brain.tick(&world, brute.as_ref(), time);
            if brain
                .get(types::WALK_TARGET)
                .is_some_and(|walk| walk.target().current_block_position() == home.pos)
            {
                walked_home = true;
                break;
            }
        }
        world.level.shutdown().await;

        assert!(walked_home);
        Ok(())
    }

    #[tokio::test]
    async fn a_brute_near_home_can_start_the_home_stroll_behavior() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        prepare_flat_world(&world);
        let brute = new_brute(&world, Vector3::new(8.0, 64.0, 8.0));
        let home = GlobalPos::new(&Dimension::OVERWORLD, BlockPos::new(8, 64, 8));
        let mut brain = Brain::default();
        brain.register_memory(types::HOME.id());
        brain.register_memory(types::WALK_TARGET.id());
        brain.set(types::HOME, home);
        brain.add_activity(ActivityData::with_priority_start(
            Activity::Idle,
            0,
            vec![Box::new(stroll_around_poi::create(
                types::HOME,
                SPEED_MULTIPLIER_WHEN_IDLING,
                HOME_STROLL_AROUND_DISTANCE,
            ))],
        ));

        brain.tick(&world, brute.as_ref(), 1);
        let stroll_target = brain
            .get(types::WALK_TARGET)
            .is_some_and(|walk| walk.close_enough_dist() == 1);
        world.level.shutdown().await;

        assert!(stroll_target);
        Ok(())
    }

    #[tokio::test]
    async fn an_unregistered_current_dimension_does_not_panic_or_create_home() -> TestResult {
        let folder = tempfile::tempdir()?;
        let mut dimension = Dimension::OVERWORLD.clone();
        dimension.minecraft_name = "example:unregistered";
        let world = world_in_dimension(&folder, dimension);
        let brute = new_brute(&world, Vector3::new(14.0, 65.0, -2.0));

        let brain = make_brain(&brute, &PackedMemories::empty());
        let home = brain.get(types::HOME).copied();
        world.level.shutdown().await;

        assert!(home.is_none());
        Ok(())
    }
}
