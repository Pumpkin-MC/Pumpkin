use std::sync::Arc;

use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::Activity;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use rand::RngExt;

use crate::entity::EntityBase;
use crate::entity::ageable::AgeableMob;
use crate::entity::ai::brain::{
    Brain, BrainProvider, BrainTick,
    activity::ActivityData,
    behavior::{
        AnimalMakeLove, AnimalPanic, BehaviorControl, ChargeAttack, CountDownCooldownTicks,
        FollowTemptation, GateBehavior, LookAtTargetSink, MoveToTargetSink, OneShot, OrderPolicy,
        RunningPolicy, Timed, random_stroll, set_walk_target_from_look_target, start_attacking,
    },
    memory::{MemoryStatus, PackedMemories, types},
    sensing::{SensorType, is_entity_attackable_ignoring_line_of_sight},
};
use crate::entity::ai::target_predicate::TargetPredicate;
use crate::entity::mob::Mob;
use crate::plugin::api::events::entity::entity_target::TargetReason;

const SPEED_MULTIPLIER_WHEN_IDLING_IN_WATER: f32 = 1.0;
const SPEED_MULTIPLIER_WHEN_TEMPTED: f32 = 1.3;
const ZOMBIE_SPEED_MULTIPLIER_WHEN_TEMPTED: f32 = 0.9;
const SPEED_MULTIPLIER_WHEN_MAKING_LOVE: f32 = 0.4;
const SPEED_MULTIPLIER_WHEN_PANICKING: f32 = 1.6;
const TIME_BETWEEN_NON_PLAYER_ATTACKS_MIN: i32 = 2400;
const TIME_BETWEEN_NON_PLAYER_ATTACKS_MAX: i32 = 3600;
const SPEED_WHEN_ATTACKING: f32 = 0.6;
const ZOMBIE_SPEED_WHEN_ATTACKING: f32 = 0.5;
const ATTACK_KNOCKBACK_FORCE: f32 = 2.0;
const ANGER_DURATION: i64 = 400;
const TIME_BETWEEN_ATTACKS: i32 = 80;
const MAX_CHARGE_DISTANCE: f64 = 12.0;
const MAX_TARGET_DETECTION_DISTANCE: f64 = 11.0;

pub const NAUTILUS_MEMORY_TYPES: &[crate::entity::ai::brain::memory::MemoryModuleId] =
    &[types::ANGRY_AT.id(), types::ATTACK_TARGET_COOLDOWN.id()];

pub const NAUTILUS_SENSOR_TYPES: &[SensorType] = &[
    SensorType::NearestLivingEntities,
    SensorType::NearestAdult,
    SensorType::NearestPlayers,
    SensorType::HurtBy,
    SensorType::NautilusTemptations,
];

#[must_use]
pub fn attack_target_conditions() -> TargetPredicate {
    let mut predicate = TargetPredicate::create_attackable();
    predicate.set_predicate(|target, world| {
        let allowed_armor_stand = world.level_info.load().game_rules.mob_griefing
            || target.entity.entity_type != &EntityType::ARMOR_STAND;
        if !allowed_armor_stand {
            return false;
        }
        let bb = target.entity.bounding_box.load();
        let border = world
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        border.contains(bb.min.x, bb.min.z) && border.contains(bb.max.x, bb.max.z)
    });
    predicate
}

pub fn init_memories(mob: &dyn Mob) {
    let cooldown = mob
        .get_random()
        .random_range(TIME_BETWEEN_NON_PLAYER_ATTACKS_MIN..=TIME_BETWEEN_NON_PLAYER_ATTACKS_MAX);
    mob.get_mob_entity().with_brain(mob, |brain| {
        brain.set(types::ATTACK_TARGET_COOLDOWN, cooldown);
    });
}

pub fn update_activity(mob: &dyn Mob) {
    mob.get_mob_entity().with_brain(mob, |brain| {
        brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Idle]);
    });
}

pub fn set_anger_target(mob: &dyn Mob, attacker: &dyn EntityBase) {
    let world = mob.get_entity().world.load_full();
    let attacker_uuid = attacker.get_entity().entity_uuid;
    mob.get_mob_entity().with_brain(mob, |brain| {
        let attackable = {
            let ctx = brain.visibility(&world, mob);
            is_entity_attackable_ignoring_line_of_sight(&ctx, attacker)
        };
        if attackable {
            brain.erase(types::CANT_REACH_WALK_TARGET_SINCE.id());
            brain.set_with_expiry(types::ANGRY_AT, attacker_uuid, ANGER_DURATION);
        }
    });
}

pub fn make_nautilus_brain(mob: &dyn Mob, packed: &PackedMemories) -> Brain {
    BrainProvider {
        memory_types: NAUTILUS_MEMORY_TYPES,
        sensor_types: NAUTILUS_SENSOR_TYPES,
        activities: nautilus_activities,
    }
    .make_brain(mob, packed)
}

pub fn make_zombie_nautilus_brain(mob: &dyn Mob, packed: &PackedMemories) -> Brain {
    BrainProvider {
        memory_types: NAUTILUS_MEMORY_TYPES,
        sensor_types: NAUTILUS_SENSOR_TYPES,
        activities: zombie_nautilus_activities,
    }
    .make_brain(mob, packed)
}

pub fn fight_activity(speed_when_attacking: f32, dash_sound: Sound) -> ActivityData {
    ActivityData::with_pairs_and_conditions(
        Activity::Fight,
        vec![(
            0,
            Box::new(Timed::new(ChargeAttack::new(
                TIME_BETWEEN_ATTACKS,
                attack_target_conditions(),
                speed_when_attacking,
                ATTACK_KNOCKBACK_FORCE,
                MAX_CHARGE_DISTANCE,
                MAX_TARGET_DETECTION_DISTANCE,
                dash_sound,
            ))),
        )],
        vec![
            (types::ATTACK_TARGET.id(), MemoryStatus::ValuePresent),
            (types::TEMPTING_PLAYER.id(), MemoryStatus::ValueAbsent),
            (types::BREED_TARGET.id(), MemoryStatus::ValueAbsent),
            (types::CHARGE_COOLDOWN_TICKS.id(), MemoryStatus::ValueAbsent),
        ],
    )
}

pub fn nautilus_start_attacking() -> OneShot {
    start_attacking::create_with_mut_finder_and_reason(
        |_| true,
        find_nearest_valid_attack_target_mut,
        |_| TargetReason::ClosestEntity,
    )
}

fn find_nearest_valid_attack_target_mut(tick: &mut BrainTick<'_>) -> Option<Arc<dyn EntityBase>> {
    let mob = tick.mob;
    let entity = mob.get_entity();
    if tick.state.has_memory_value(types::BREED_TARGET.id())
        || !entity.is_in_water()
        || mob.as_ageable().is_some_and(AgeableMob::is_baby)
        || mob.is_tamed()
    {
        return None;
    }

    if let Some(&angry_uuid) = tick.state.get(types::ANGRY_AT) {
        let angry_target: Option<Arc<dyn EntityBase>> = tick
            .world
            .get_entity_by_uuid(angry_uuid)
            .or_else(|| {
                tick.world
                    .get_player_by_uuid(angry_uuid)
                    .map(|player| player as Arc<dyn EntityBase>)
            })
            .filter(|candidate| candidate.get_living_entity().is_some());
        if let Some(target) = angry_target
            && target.get_entity().is_in_water()
            && is_entity_attackable_ignoring_line_of_sight(&tick.visibility(), target.as_ref())
        {
            return Some(target);
        }
    }

    if tick
        .state
        .has_memory_value(types::ATTACK_TARGET_COOLDOWN.id())
    {
        return None;
    }

    let mut rng = mob.get_random();
    let cooldown =
        rng.random_range(TIME_BETWEEN_NON_PLAYER_ATTACKS_MIN..=TIME_BETWEEN_NON_PLAYER_ATTACKS_MAX);
    tick.state.set(types::ATTACK_TARGET_COOLDOWN, cooldown);
    if rng.random::<f32>() < 0.5 {
        return None;
    }

    let ctx = tick.visibility();
    tick.state
        .get(types::NEAREST_VISIBLE_LIVING_ENTITIES)
        .and_then(|visible| {
            visible.find_closest(&ctx, |candidate: &Arc<dyn EntityBase>| {
                candidate.get_entity().is_in_water()
                    && candidate
                        .get_entity()
                        .entity_type
                        .has_tag(&tag::EntityType::MINECRAFT_NAUTILUS_HOSTILES)
            })
        })
}

pub fn idle_stroll_gate() -> GateBehavior {
    let behaviors: Vec<(Box<dyn BehaviorControl>, i32)> = vec![
        (
            Box::new(random_stroll::swim(SPEED_MULTIPLIER_WHEN_IDLING_IN_WATER)),
            2,
        ),
        (
            Box::new(set_walk_target_from_look_target::create(
                SPEED_MULTIPLIER_WHEN_IDLING_IN_WATER,
                3,
            )),
            3,
        ),
    ];
    GateBehavior::new(
        "NautilusIdleStroll",
        vec![(types::WALK_TARGET.id(), MemoryStatus::ValueAbsent)],
        Vec::new(),
        OrderPolicy::Ordered,
        RunningPolicy::TryAll,
        behaviors,
    )
}

fn nautilus_activities(_mob: &dyn Mob) -> Vec<ActivityData> {
    vec![
        ActivityData::with_priority_start(
            Activity::Core,
            0,
            vec![
                Box::new(Timed::new(AnimalPanic::new(
                    SPEED_MULTIPLIER_WHEN_PANICKING,
                ))),
                Box::new(Timed::new(LookAtTargetSink::new(45, 90))),
                Box::new(Timed::new(MoveToTargetSink::default())),
                Box::new(CountDownCooldownTicks::new(
                    types::TEMPTATION_COOLDOWN_TICKS,
                )),
                Box::new(CountDownCooldownTicks::new(types::CHARGE_COOLDOWN_TICKS)),
                Box::new(CountDownCooldownTicks::new(types::ATTACK_TARGET_COOLDOWN)),
            ],
        ),
        ActivityData::with_pairs(
            Activity::Idle,
            vec![
                (
                    1,
                    Box::new(Timed::new(AnimalMakeLove::with_speed_and_distance(
                        &EntityType::NAUTILUS,
                        SPEED_MULTIPLIER_WHEN_MAKING_LOVE,
                        2,
                    ))),
                ),
                (
                    2,
                    Box::new(Timed::new(FollowTemptation::new(
                        |_| SPEED_MULTIPLIER_WHEN_TEMPTED,
                        |mob| {
                            if mob.get_mob_entity().living_entity.is_baby() {
                                2.5
                            } else {
                                3.5
                            }
                        },
                    ))),
                ),
                (3, Box::new(nautilus_start_attacking())),
                (4, Box::new(idle_stroll_gate())),
            ],
        ),
        fight_activity(SPEED_WHEN_ATTACKING, Sound::EntityNautilusDash),
    ]
}

fn zombie_nautilus_activities(_mob: &dyn Mob) -> Vec<ActivityData> {
    vec![
        ActivityData::with_priority_start(
            Activity::Core,
            0,
            vec![
                Box::new(Timed::new(LookAtTargetSink::new(45, 90))),
                Box::new(Timed::new(MoveToTargetSink::default())),
                Box::new(CountDownCooldownTicks::new(
                    types::TEMPTATION_COOLDOWN_TICKS,
                )),
                Box::new(CountDownCooldownTicks::new(types::CHARGE_COOLDOWN_TICKS)),
                Box::new(CountDownCooldownTicks::new(types::ATTACK_TARGET_COOLDOWN)),
            ],
        ),
        ActivityData::with_pairs(
            Activity::Idle,
            vec![
                (
                    1,
                    Box::new(Timed::new(FollowTemptation::new(
                        |_| ZOMBIE_SPEED_MULTIPLIER_WHEN_TEMPTED,
                        |mob| {
                            if mob.get_mob_entity().living_entity.is_baby() {
                                2.5
                            } else {
                                3.5
                            }
                        },
                    ))),
                ),
                (2, Box::new(nautilus_start_attacking())),
                (3, Box::new(idle_stroll_gate())),
            ],
        ),
        fight_activity(ZOMBIE_SPEED_WHEN_ATTACKING, Sound::EntityZombieNautilusDash),
    ]
}
