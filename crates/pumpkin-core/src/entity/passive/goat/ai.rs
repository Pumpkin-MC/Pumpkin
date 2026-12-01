use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::Activity;
use pumpkin_data::sound::Sound;
use rand::RngExt;

use super::GoatEntity;
use crate::entity::ageable::AgeableMob;
use crate::entity::ai::brain::{
    Brain, BrainProvider,
    activity::ActivityData,
    behavior::{
        AnimalMakeLove, AnimalPanic, CountDownCooldownTicks, DoNothing, FollowTemptation,
        LookAtTargetSink, MoveToTargetSink, Timed, baby_follow_adult,
        follow_temptation::DEFAULT_CLOSE_ENOUGH_DIST,
        long_jump::{self, LongJumpMidJump, LongJumpToRandomPos},
        prepare_ram_nearest_target::PrepareRamNearestTarget,
        ram_target::RamTarget,
        random_stroll, run_one, set_entity_look_target_sometimes, set_walk_target_from_look_target,
        swim::Swim,
    },
    memory::{MemoryModuleId, MemoryStatus, PackedMemories, types},
    sensing::SensorType,
};
use crate::entity::ai::target_predicate::TargetPredicate;
use crate::entity::mob::Mob;

pub const RAM_PREPARE_TIME: i32 = 20;
pub const RAM_MAX_DISTANCE: i32 = 7;
pub const RAM_MIN_DISTANCE: i32 = 4;
pub const ADULT_RAM_KNOCKBACK_FORCE: f64 = 2.5;
pub const BABY_RAM_KNOCKBACK_FORCE: f64 = 1.0;

pub const MAX_LONG_JUMP_HEIGHT: i32 = 5;
pub const MAX_LONG_JUMP_WIDTH: i32 = 5;
pub const MAX_JUMP_VELOCITY_MULTIPLIER: f32 = 3.571_428_8;

const SPEED_MULTIPLIER_WHEN_IDLING: f32 = 1.0;
const SPEED_MULTIPLIER_WHEN_FOLLOWING_ADULT: f32 = 1.25;
const SPEED_MULTIPLIER_WHEN_TEMPTED: f32 = 1.25;
const SPEED_MULTIPLIER_WHEN_PANICKING: f32 = 2.0;
const SPEED_MULTIPLIER_WHEN_PREPARING_TO_RAM: f32 = 1.25;
const SPEED_MULTIPLIER_WHEN_RAMMING: f32 = 3.0;

const ADULT_FOLLOW_RANGE: (i32, i32) = (5, 16);
const TIME_BETWEEN_LONG_JUMPS: long_jump::TimeBetweenLongJumps = (600, 1200);
const TIME_BETWEEN_RAMS: (i32, i32) = (600, 6000);
const TIME_BETWEEN_RAMS_SCREAMER: (i32, i32) = (100, 300);

const MEMORY_TYPES: [MemoryModuleId; 18] = [
    types::LOOK_TARGET.id(),
    types::WALK_TARGET.id(),
    types::NEAREST_VISIBLE_LIVING_ENTITIES.id(),
    types::CANT_REACH_WALK_TARGET_SINCE.id(),
    types::PATH.id(),
    types::ATE_RECENTLY.id(),
    types::BREED_TARGET.id(),
    types::LONG_JUMP_COOLDOWN_TICKS.id(),
    types::LONG_JUMP_MID_JUMP.id(),
    types::TEMPTING_PLAYER.id(),
    types::NEAREST_VISIBLE_ADULT.id(),
    types::TEMPTATION_COOLDOWN_TICKS.id(),
    types::IS_TEMPTED.id(),
    types::RAM_COOLDOWN_TICKS.id(),
    types::RAM_TARGET.id(),
    types::IS_PANICKING.id(),
    types::HURT_BY.id(),
    types::HURT_BY_ENTITY.id(),
];

const SENSOR_TYPES: [SensorType; 6] = [
    SensorType::NearestLivingEntities,
    SensorType::NearestPlayers,
    SensorType::NearestItems,
    SensorType::NearestAdult,
    SensorType::HurtBy,
    SensorType::FoodTemptations,
];

pub(super) fn make_brain(goat: &GoatEntity, packed: &PackedMemories) -> Brain {
    BrainProvider {
        memory_types: &MEMORY_TYPES,
        sensor_types: &SENSOR_TYPES,
        activities,
    }
    .make_brain(goat, packed)
}

pub(super) fn init_memories(brain: &mut Brain, goat: &GoatEntity) {
    let mut rng = goat.get_random();
    brain.set(
        types::LONG_JUMP_COOLDOWN_TICKS,
        rng.random_range(TIME_BETWEEN_LONG_JUMPS.0..=TIME_BETWEEN_LONG_JUMPS.1),
    );
    brain.set(
        types::RAM_COOLDOWN_TICKS,
        rng.random_range(TIME_BETWEEN_RAMS.0..=TIME_BETWEEN_RAMS.1),
    );
}

pub(super) fn update_activity(brain: &mut Brain) {
    brain.set_active_activity_to_first_valid(&[Activity::Ram, Activity::LongJump, Activity::Idle]);
}

fn activities(_mob: &dyn Mob) -> Vec<ActivityData> {
    vec![
        core_activity(),
        idle_activity(),
        long_jump_activity(),
        ram_activity(),
    ]
}

fn is_screaming(mob: &dyn Mob) -> bool {
    mob.cast_any()
        .downcast_ref::<GoatEntity>()
        .is_some_and(GoatEntity::is_screaming)
}

fn goat_long_jump_sound(mob: &dyn Mob) -> Sound {
    if is_screaming(mob) {
        Sound::EntityGoatScreamingLongJump
    } else {
        Sound::EntityGoatLongJump
    }
}

fn goat_prepare_ram_sound(mob: &dyn Mob) -> Sound {
    if is_screaming(mob) {
        Sound::EntityGoatScreamingPrepareRam
    } else {
        Sound::EntityGoatPrepareRam
    }
}

fn goat_impact_sound(mob: &dyn Mob) -> Sound {
    if is_screaming(mob) {
        Sound::EntityGoatScreamingRamImpact
    } else {
        Sound::EntityGoatRamImpact
    }
}

fn goat_time_between_rams(mob: &dyn Mob) -> (i32, i32) {
    if is_screaming(mob) {
        TIME_BETWEEN_RAMS_SCREAMER
    } else {
        TIME_BETWEEN_RAMS
    }
}

fn goat_fail_ram_cooldown(mob: &dyn Mob) -> i32 {
    goat_time_between_rams(mob).0
}

fn goat_knockback_force(mob: &dyn Mob) -> f64 {
    if mob.as_ageable().is_some_and(AgeableMob::is_baby) {
        BABY_RAM_KNOCKBACK_FORCE
    } else {
        ADULT_RAM_KNOCKBACK_FORCE
    }
}

fn goat_drop_horn(mob: &dyn Mob) -> bool {
    mob.cast_any()
        .downcast_ref::<GoatEntity>()
        .is_some_and(GoatEntity::drop_horn)
}

fn ram_target_predicate() -> TargetPredicate {
    let mut predicate = TargetPredicate::create_attackable();
    predicate.set_predicate(|target, world| {
        target.entity.entity_type != &EntityType::GOAT
            && (world.level_info.load().game_rules.mob_griefing
                || target.entity.entity_type != &EntityType::ARMOR_STAND)
            && world
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_within_bounds_aabb(&target.entity.bounding_box.load())
    });
    predicate
}

fn core_activity() -> ActivityData {
    ActivityData::with_priority_start(
        Activity::Core,
        0,
        vec![
            Box::new(Timed::new(Swim::new(0.8))),
            Box::new(Timed::new(AnimalPanic::new(
                SPEED_MULTIPLIER_WHEN_PANICKING,
            ))),
            Box::new(Timed::new(LookAtTargetSink::new(45, 90))),
            Box::new(Timed::new(MoveToTargetSink::default())),
            Box::new(CountDownCooldownTicks::new(
                types::TEMPTATION_COOLDOWN_TICKS,
            )),
            Box::new(CountDownCooldownTicks::new(types::LONG_JUMP_COOLDOWN_TICKS)),
            Box::new(CountDownCooldownTicks::new(types::RAM_COOLDOWN_TICKS)),
        ],
    )
}

fn idle_activity() -> ActivityData {
    ActivityData::with_pairs_and_conditions(
        Activity::Idle,
        vec![
            (
                0,
                Box::new(set_entity_look_target_sometimes::create_matching(
                    Some(&EntityType::PLAYER),
                    6.0,
                    30,
                    60,
                )),
            ),
            (
                0,
                Box::new(Timed::new(AnimalMakeLove::new(&EntityType::GOAT))),
            ),
            (
                1,
                Box::new(Timed::new(FollowTemptation::new(
                    |_| SPEED_MULTIPLIER_WHEN_TEMPTED,
                    |_| DEFAULT_CLOSE_ENOUGH_DIST,
                ))),
            ),
            (
                2,
                Box::new(baby_follow_adult::create(
                    ADULT_FOLLOW_RANGE.0,
                    ADULT_FOLLOW_RANGE.1,
                    SPEED_MULTIPLIER_WHEN_FOLLOWING_ADULT,
                )),
            ),
            (
                3,
                Box::new(run_one(vec![
                    (
                        Box::new(random_stroll::stroll(SPEED_MULTIPLIER_WHEN_IDLING)),
                        2,
                    ),
                    (
                        Box::new(set_walk_target_from_look_target::create(
                            SPEED_MULTIPLIER_WHEN_IDLING,
                            3,
                        )),
                        2,
                    ),
                    (Box::new(DoNothing::new(30, 60)), 1),
                ])),
            ),
        ],
        vec![
            (types::RAM_COOLDOWN_TICKS.id(), MemoryStatus::ValuePresent),
            (
                types::LONG_JUMP_COOLDOWN_TICKS.id(),
                MemoryStatus::ValuePresent,
            ),
        ],
    )
}

fn long_jump_activity() -> ActivityData {
    ActivityData::with_pairs_and_conditions(
        Activity::LongJump,
        vec![
            (
                0,
                Box::new(Timed::new(LongJumpMidJump::new(
                    TIME_BETWEEN_LONG_JUMPS,
                    Sound::EntityGoatStep,
                ))),
            ),
            (
                1,
                Box::new(Timed::new(LongJumpToRandomPos::new_with_dynamic_sound(
                    TIME_BETWEEN_LONG_JUMPS,
                    MAX_LONG_JUMP_HEIGHT,
                    MAX_LONG_JUMP_WIDTH,
                    MAX_JUMP_VELOCITY_MULTIPLIER,
                    goat_long_jump_sound,
                    long_jump::default_acceptable_landing_spot,
                    None,
                ))),
            ),
        ],
        vec![
            (types::TEMPTING_PLAYER.id(), MemoryStatus::ValueAbsent),
            (types::BREED_TARGET.id(), MemoryStatus::ValueAbsent),
            (types::WALK_TARGET.id(), MemoryStatus::ValueAbsent),
            (
                types::LONG_JUMP_COOLDOWN_TICKS.id(),
                MemoryStatus::ValueAbsent,
            ),
        ],
    )
}

fn ram_activity() -> ActivityData {
    ActivityData::with_pairs_and_conditions(
        Activity::Ram,
        vec![
            (
                0,
                Box::new(Timed::new(RamTarget::new(
                    goat_time_between_rams,
                    ram_target_predicate(),
                    SPEED_MULTIPLIER_WHEN_RAMMING,
                    goat_knockback_force,
                    goat_impact_sound,
                    |_| Sound::EntityGoatHornBreak,
                    goat_drop_horn,
                ))),
            ),
            (
                1,
                Box::new(Timed::new(PrepareRamNearestTarget::new(
                    goat_fail_ram_cooldown,
                    RAM_MIN_DISTANCE,
                    RAM_MAX_DISTANCE,
                    SPEED_MULTIPLIER_WHEN_PREPARING_TO_RAM,
                    ram_target_predicate(),
                    RAM_PREPARE_TIME,
                    goat_prepare_ram_sound,
                ))),
            ),
        ],
        vec![
            (types::TEMPTING_PLAYER.id(), MemoryStatus::ValueAbsent),
            (types::BREED_TARGET.id(), MemoryStatus::ValueAbsent),
            (types::RAM_COOLDOWN_TICKS.id(), MemoryStatus::ValueAbsent),
        ],
    )
}
