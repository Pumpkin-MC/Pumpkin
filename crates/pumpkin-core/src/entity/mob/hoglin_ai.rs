use std::sync::Arc;

use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::Activity;
use pumpkin_data::sound::Sound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::RandomImpl;

use crate::entity::EntityBase;
use crate::entity::ai::brain::activity::ActivityData;
use crate::entity::ai::brain::behavior::crisis::set_walk_target_away_from;
use crate::entity::ai::brain::behavior::{
    AnimalMakeLove, BehaviorControl, DoNothing, LookAtTargetSink, MoveToTargetSink, OneShot, Timed,
    baby_follow_adult, become_passive_if_memory_present, erase_memory_if, melee_attack, one_shot,
    random_stroll, run_one, set_entity_look_target_sometimes,
    set_walk_target_from_attack_target_if_target_out_of_reach, set_walk_target_from_look_target,
    start_attacking, stop_attacking_if_target_invalid, utils,
};
use crate::entity::ai::brain::memory::{MemoryStatus, types};
use crate::entity::ai::brain::sensing::{DEFAULT_SCAN_RATE, SensorType, is_entity_attackable};
use crate::entity::ai::brain::{BrainProvider, BrainState, BrainTick, VetoBackoff};
use crate::entity::mob::hoglin::HoglinEntity;
use crate::entity::mob::piglin_ai::PiglinAi;
use crate::entity::mob::{Mob, hoglin_base};
use crate::plugin::api::events::entity::entity_target::TargetReason;
use crate::world::World;

pub const REPELLENT_DETECTION_RANGE_HORIZONTAL: i32 = 8;
pub const REPELLENT_DETECTION_RANGE_VERTICAL: i32 = 4;
const ATTACK_DURATION: i64 = 200;
const DESIRED_DISTANCE_FROM_PIGLIN_WHEN_IDLING: i32 = 8;
const DESIRED_DISTANCE_FROM_PIGLIN_WHEN_RETREATING: i32 = 15;
const DESIRED_DISTANCE_FROM_REPELLENT: i32 = 8;
const ATTACK_INTERVAL: i32 = 40;
const BABY_ATTACK_INTERVAL: i32 = 15;
const REPELLENT_PACIFY_TIME: i32 = 200;
const ADULT_FOLLOW_RANGE_MIN: i32 = 5;
const ADULT_FOLLOW_RANGE_MAX: i32 = 16;
const SPEED_MULTIPLIER_WHEN_AVOIDING_REPELLENT: f32 = 1.0;
const SPEED_MULTIPLIER_WHEN_RETREATING: f32 = 1.3;
const SPEED_MULTIPLIER_WHEN_MAKING_LOVE: f32 = 0.6;
const SPEED_MULTIPLIER_WHEN_IDLING: f32 = 0.4;
const SPEED_MULTIPLIER_WHEN_FOLLOWING_ADULT: f32 = 0.6;
const SPEED_MULTIPLIER_WHEN_FIGHTING: f32 = 1.0;
const MAKE_LOVE_CLOSE_ENOUGH_DISTANCE: i32 = 2;
const CORE_LOOK_MIN_DURATION: i32 = 45;
const CORE_LOOK_MAX_DURATION: i32 = 90;
const LOOK_MAX_DIST: f32 = 8.0;
const LOOK_MIN_INTERVAL: i32 = 30;
const LOOK_MAX_INTERVAL: i32 = 60;
const WALK_TO_LOOK_CLOSE_ENOUGH_DIST: i32 = 3;
const DO_NOTHING_MIN_DURATION: i32 = 30;
const DO_NOTHING_MAX_DURATION: i32 = 60;
const NEAR_REPELLENT_DISTANCE: f64 = 8.0;

const SENSOR_TYPES: [SensorType; 4] = [
    SensorType::NearestLivingEntities,
    SensorType::NearestPlayers,
    SensorType::NearestAdult,
    SensorType::HoglinSpecific,
];

const ACTIVITY_PRIORITY: [Activity; 3] = [Activity::Fight, Activity::Avoid, Activity::Idle];

pub const BRAIN_PROVIDER: BrainProvider = BrainProvider {
    memory_types: &[],
    sensor_types: &SENSOR_TYPES,
    activities: get_activities,
};

fn get_activities(_mob: &dyn Mob) -> Vec<ActivityData> {
    vec![
        init_core_activity(),
        init_idle_activity(),
        init_fight_activity(),
        init_retreat_activity(),
    ]
}

fn init_core_activity() -> ActivityData {
    ActivityData::with_priority_start(
        Activity::Core,
        0,
        vec![
            Box::new(Timed::new(LookAtTargetSink::new(
                CORE_LOOK_MIN_DURATION,
                CORE_LOOK_MAX_DURATION,
            ))),
            Box::new(Timed::new(MoveToTargetSink::default())),
        ],
    )
}

fn init_idle_activity() -> ActivityData {
    ActivityData::with_priority_start(
        Activity::Idle,
        10,
        vec![
            Box::new(become_passive_if_memory_present::create(
                types::NEAREST_REPELLENT.id(),
                REPELLENT_PACIFY_TIME,
            )),
            Box::new(make_love()),
            Box::new(set_walk_target_away_from::pos(
                types::NEAREST_REPELLENT,
                SPEED_MULTIPLIER_WHEN_AVOIDING_REPELLENT,
                DESIRED_DISTANCE_FROM_REPELLENT,
                true,
            )),
            Box::new(start_attacking::create_with_retry(
                |tick| {
                    find_nearest_valid_attack_target(tick)
                        .map(|target| (target, TargetReason::ClosestPlayer))
                },
                DEFAULT_SCAN_RATE,
            )),
            Box::new(one_shot::sequence(
                "TriggerIfAdult",
                |tick| is_adult(tick.mob),
                set_walk_target_away_from::entity(
                    types::NEAREST_VISIBLE_ADULT_PIGLIN,
                    SPEED_MULTIPLIER_WHEN_IDLING,
                    DESIRED_DISTANCE_FROM_PIGLIN_WHEN_IDLING,
                    false,
                ),
            )),
            Box::new(look_sometimes()),
            Box::new(baby_follow_adult::create(
                ADULT_FOLLOW_RANGE_MIN,
                ADULT_FOLLOW_RANGE_MAX,
                SPEED_MULTIPLIER_WHEN_FOLLOWING_ADULT,
            )),
            Box::new(idle_movement_behaviors()),
        ],
    )
}

fn init_fight_activity() -> ActivityData {
    ActivityData::with_gate_memory(
        Activity::Fight,
        10,
        vec![
            Box::new(become_passive_if_memory_present::create(
                types::NEAREST_REPELLENT.id(),
                REPELLENT_PACIFY_TIME,
            )),
            Box::new(make_love()),
            Box::new(
                set_walk_target_from_attack_target_if_target_out_of_reach::create(|_| {
                    SPEED_MULTIPLIER_WHEN_FIGHTING
                }),
            ),
            Box::new(melee_attack::create_with(is_adult, ATTACK_INTERVAL)),
            Box::new(melee_attack::create_with(is_baby, BABY_ATTACK_INTERVAL)),
            Box::new(stop_attacking_if_target_invalid::create_with_target_events(
                |_, _| false,
                |_, _| {},
            )),
            Box::new(stop_attacking_if_breeding()),
        ],
        types::ATTACK_TARGET.id(),
    )
}

fn init_retreat_activity() -> ActivityData {
    ActivityData::with_gate_memory(
        Activity::Avoid,
        10,
        vec![
            Box::new(set_walk_target_away_from::entity(
                types::AVOID_TARGET,
                SPEED_MULTIPLIER_WHEN_RETREATING,
                DESIRED_DISTANCE_FROM_PIGLIN_WHEN_RETREATING,
                false,
            )),
            Box::new(idle_movement_behaviors()),
            Box::new(look_sometimes()),
            Box::new(erase_memory_if::create(
                |tick| wants_to_stop_fleeing(tick.mob, tick.state),
                types::AVOID_TARGET.id(),
            )),
        ],
        types::AVOID_TARGET.id(),
    )
}

fn stop_attacking_if_breeding() -> OneShot {
    let mut backoff = VetoBackoff::default();
    OneShot::new(
        "EraseMemoryIf",
        vec![(types::ATTACK_TARGET.id(), MemoryStatus::ValuePresent)],
        move |tick| {
            utils::is_breeding(tick.state)
                && tick.defer_drop_attack_target(
                    TargetReason::ForgotTarget,
                    &mut backoff,
                    DEFAULT_SCAN_RATE,
                    |_| {},
                )
        },
    )
}

fn make_love() -> Timed<AnimalMakeLove> {
    Timed::new(AnimalMakeLove::with_speed_and_distance(
        &EntityType::HOGLIN,
        SPEED_MULTIPLIER_WHEN_MAKING_LOVE,
        MAKE_LOVE_CLOSE_ENOUGH_DISTANCE,
    ))
}

fn look_sometimes() -> OneShot {
    set_entity_look_target_sometimes::create(LOOK_MAX_DIST, LOOK_MIN_INTERVAL, LOOK_MAX_INTERVAL)
}

fn idle_movement_behaviors() -> impl BehaviorControl {
    run_one(vec![
        (
            Box::new(random_stroll::stroll(SPEED_MULTIPLIER_WHEN_IDLING)),
            2,
        ),
        (
            Box::new(set_walk_target_from_look_target::create(
                SPEED_MULTIPLIER_WHEN_IDLING,
                WALK_TO_LOOK_CLOSE_ENOUGH_DIST,
            )),
            2,
        ),
        (
            Box::new(DoNothing::new(
                DO_NOTHING_MIN_DURATION,
                DO_NOTHING_MAX_DURATION,
            )),
            1,
        ),
    ])
}

fn is_adult(mob: &dyn Mob) -> bool {
    !mob.get_mob_entity().living_entity.is_baby()
}

fn is_baby(mob: &dyn Mob) -> bool {
    mob.get_mob_entity().living_entity.is_baby()
}

pub fn update_activity(hoglin: &HoglinEntity) {
    let world = hoglin.get_entity().world.load();
    let (sound, attacking) = hoglin.mob_entity.with_brain(hoglin, |brain| {
        let old_activity = brain.get_active_non_core_activity();
        brain.set_active_activity_to_first_valid(&ACTIVITY_PRIORITY);
        let new_activity = brain.get_active_non_core_activity();
        let sound = if old_activity == new_activity {
            None
        } else {
            new_activity.map(|activity| sound_for_activity(hoglin, brain, &world, activity))
        };
        (sound, brain.has_memory_value(types::ATTACK_TARGET.id()))
    });
    if let Some(sound) = sound {
        hoglin.make_sound(sound);
    }
    hoglin.mob_entity.set_attacking(attacking);
}

pub fn on_hit_target(hoglin: &HoglinEntity, target: &dyn EntityBase) {
    if is_baby(hoglin) {
        return;
    }
    let world = hoglin.get_entity().world.load_full();
    let Some(target) = world.get_entity_by_uuid(target.get_entity().entity_uuid) else {
        return;
    };
    let retreat = target.get_entity().entity_type == &EntityType::PIGLIN
        && hoglin
            .mob_entity
            .with_brain(hoglin, |brain| piglins_outnumber_hoglins(hoglin, brain));
    if retreat {
        let retreat_duration = sample_retreat_duration(&world);
        set_avoid_target(hoglin, target.clone(), retreat_duration);
        broadcast_retreat(hoglin, &target);
    } else {
        broadcast_attack_target(hoglin, &target);
    }
}

fn broadcast_retreat(hoglin: &HoglinEntity, target: &Arc<dyn EntityBase>) {
    for other in visible_adult_hoglins(hoglin) {
        if let Some(other) = other.get_mob().and_then(|mob| mob.as_hoglin()) {
            retreat_from_nearest_target(other, target);
        }
    }
}

fn retreat_from_nearest_target(hoglin: &HoglinEntity, new_avoid_target: &Arc<dyn EntityBase>) {
    let retreat_duration = sample_retreat_duration(&hoglin.get_entity().world.load());
    let nearest = hoglin.mob_entity.with_brain(hoglin, |brain| {
        let nearest = utils::get_nearest_target(
            hoglin,
            brain.get(types::AVOID_TARGET).cloned(),
            Arc::clone(new_avoid_target),
        );
        utils::get_nearest_target(hoglin, brain.get(types::ATTACK_TARGET).cloned(), nearest)
    });
    set_avoid_target(hoglin, nearest, retreat_duration);
}

fn sample_retreat_duration(world: &World) -> i32 {
    world
        .random
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .next_inbetween_i32(
            PiglinAi::RETREAT_DURATION_MIN,
            PiglinAi::RETREAT_DURATION_MAX,
        )
}

fn set_avoid_target(
    hoglin: &HoglinEntity,
    avoid_target: Arc<dyn EntityBase>,
    retreat_duration: i32,
) {
    hoglin
        .mob_entity
        .drop_brain_target_then(hoglin, TargetReason::Fleeing, |brain| {
            brain.erase(types::WALK_TARGET.id());
            brain.set_with_expiry(
                types::AVOID_TARGET,
                avoid_target,
                i64::from(retreat_duration),
            );
        });
}

fn find_nearest_valid_attack_target(tick: &BrainTick<'_>) -> Option<Arc<dyn EntityBase>> {
    if brain_is_pacified(tick.state) || utils::is_breeding(tick.state) {
        return None;
    }
    tick.state
        .get(types::NEAREST_VISIBLE_ATTACKABLE_PLAYER)
        .map(|player| Arc::clone(player) as Arc<dyn EntityBase>)
}

#[must_use]
pub fn is_pos_near_nearest_repellent(repellent: Option<BlockPos>, pos: &BlockPos) -> bool {
    repellent.is_some_and(|repellent| {
        f64::from(repellent.squared_distance(pos))
            < NEAR_REPELLENT_DISTANCE * NEAR_REPELLENT_DISTANCE
    })
}

fn wants_to_stop_fleeing(mob: &dyn Mob, brain: &BrainState) -> bool {
    is_adult(mob) && !piglins_outnumber_hoglins(mob, brain)
}

fn piglins_outnumber_hoglins(mob: &dyn Mob, brain: &BrainState) -> bool {
    if is_baby(mob) {
        return false;
    }
    let piglin_count = brain
        .get(types::VISIBLE_ADULT_PIGLIN_COUNT)
        .copied()
        .unwrap_or(0);
    let hoglin_count = brain
        .get(types::VISIBLE_ADULT_HOGLIN_COUNT)
        .copied()
        .unwrap_or(0)
        + 1;
    piglin_count > hoglin_count
}

pub fn was_hurt_by(hoglin: &HoglinEntity, attacker: &dyn EntityBase) {
    let world = hoglin.get_entity().world.load_full();
    hoglin.mob_entity.with_brain(hoglin, |brain| {
        brain.erase(types::PACIFIED.id());
        brain.erase(types::BREED_TARGET.id());
    });
    let Some(attacker) = world.get_entity_by_uuid(attacker.get_entity().entity_uuid) else {
        return;
    };
    if is_baby(hoglin) {
        retreat_from_nearest_target(hoglin, &attacker);
    } else {
        maybe_retaliate(hoglin, &world, &attacker);
    }
}

fn maybe_retaliate(hoglin: &HoglinEntity, world: &Arc<World>, attacker: &Arc<dyn EntityBase>) {
    let attacker_type = attacker.get_entity().entity_type;
    let retaliate = hoglin.mob_entity.with_brain(hoglin, |brain| {
        (!brain.is_active(Activity::Avoid) || attacker_type != &EntityType::PIGLIN)
            && attacker_type != &EntityType::HOGLIN
            && !utils::is_other_target_much_further_away_than_current_attack_target(
                brain,
                hoglin,
                attacker.as_ref(),
                hoglin_base::OTHER_TARGET_MAX_EXTRA_DIST,
            )
            && is_entity_attackable(&brain.visibility(world, hoglin), attacker.as_ref())
    });
    if retaliate {
        set_attack_target(
            hoglin,
            Arc::clone(attacker),
            TargetReason::TargetAttackedEntity,
        );
        broadcast_attack_target(hoglin, attacker);
    }
}

fn set_attack_target(hoglin: &HoglinEntity, target: Arc<dyn EntityBase>, reason: TargetReason) {
    hoglin.mob_entity.set_brain_target_with_expiry(
        hoglin,
        target,
        reason,
        ATTACK_DURATION,
        &[
            types::CANT_REACH_WALK_TARGET_SINCE.id(),
            types::BREED_TARGET.id(),
        ],
    );
}

fn broadcast_attack_target(hoglin: &HoglinEntity, target: &Arc<dyn EntityBase>) {
    for other in visible_adult_hoglins(hoglin) {
        if let Some(other) = other.get_mob().and_then(|mob| mob.as_hoglin()) {
            set_attack_target_if_closer_than_current(other, target);
        }
    }
}

fn set_attack_target_if_closer_than_current(
    hoglin: &HoglinEntity,
    new_target: &Arc<dyn EntityBase>,
) {
    let nearest = hoglin.mob_entity.with_brain(hoglin, |brain| {
        (!brain_is_pacified(brain)).then(|| {
            utils::get_nearest_target(
                hoglin,
                brain.get(types::ATTACK_TARGET).cloned(),
                Arc::clone(new_target),
            )
        })
    });
    if let Some(nearest) = nearest {
        set_attack_target(hoglin, nearest, TargetReason::TargetAttackedNearbyEntity);
    }
}

pub fn get_sound_for_current_activity(hoglin: &HoglinEntity) -> Option<Sound> {
    let world = hoglin.get_entity().world.load();
    hoglin.mob_entity.with_brain(hoglin, |brain| {
        brain
            .get_active_non_core_activity()
            .map(|activity| sound_for_activity(hoglin, brain, &world, activity))
    })
}

fn sound_for_activity(
    hoglin: &HoglinEntity,
    brain: &BrainState,
    world: &World,
    activity: Activity,
) -> Sound {
    if activity == Activity::Avoid || hoglin.is_converting(world) {
        Sound::EntityHoglinRetreat
    } else if activity == Activity::Fight {
        Sound::EntityHoglinAngry
    } else if brain.has_memory_value(types::NEAREST_REPELLENT.id()) {
        Sound::EntityHoglinRetreat
    } else {
        Sound::EntityHoglinAmbient
    }
}

fn visible_adult_hoglins(hoglin: &HoglinEntity) -> Vec<Arc<dyn EntityBase>> {
    hoglin.mob_entity.with_brain(hoglin, |brain| {
        brain
            .get(types::NEAREST_VISIBLE_ADULT_HOGLINS)
            .cloned()
            .unwrap_or_default()
    })
}

fn brain_is_pacified(brain: &BrainState) -> bool {
    brain.has_memory_value(types::PACIFIED.id())
}

pub fn is_pacified(hoglin: &HoglinEntity) -> bool {
    hoglin
        .mob_entity
        .with_brain(hoglin, |brain| brain_is_pacified(brain))
}
