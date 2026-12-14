use std::sync::Arc;

use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::Activity;
use pumpkin_data::sound::Sound;
use rand::RngExt;

use super::{Mob, PiglinAi, PiglinBruteEntity};
use crate::entity::EntityBase;
use crate::entity::ai::brain::{
    Brain, BrainProvider, BrainTick,
    activity::ActivityData,
    behavior::{
        DoNothing, GateBehavior, LookAtTargetSink, MoveToTargetSink, Timed, door,
        interact::{interact_with, set_entity_look_target, set_look_and_interact},
        melee_attack,
        poi_walk::{stroll_around_poi, stroll_to_poi},
        random_stroll, run_one, set_walk_target_from_attack_target_if_target_out_of_reach,
        start_attacking, stop_attacking_if_target_invalid, stop_being_angry_if_target_dead,
    },
    memory::{MemoryModuleId, PackedMemories, types},
    sensing::SensorType,
};
use crate::plugin::api::events::entity::entity_target::TargetReason;

const HOME_CLOSE_ENOUGH_DISTANCE: i32 = 2;
const HOME_TOO_FAR_DISTANCE: i32 = 100;
const HOME_STROLL_AROUND_DISTANCE: i32 = 5;
const ACTIVITY_SOUND_LIKELIHOOD_PER_TICK: f64 = 0.0125;
const MEMORY_TYPES: [MemoryModuleId; 1] = [types::NEAREST_VISIBLE_ADULT_PIGLINS.id()];

pub(super) fn make_brain(brute: &PiglinBruteEntity, packed: &PackedMemories) -> Brain {
    BrainProvider {
        memory_types: &MEMORY_TYPES,
        sensor_types: &[
            SensorType::NearestLivingEntities,
            SensorType::NearestPlayers,
            SensorType::NearestItems,
            SensorType::HurtBy,
            SensorType::PiglinBruteSpecific,
        ],
        activities,
    }
    .make_brain(brute, packed)
}

fn activities(_mob: &dyn Mob) -> Vec<ActivityData> {
    vec![
        ActivityData::with_priority_start(
            Activity::Core,
            0,
            vec![
                Box::new(Timed::new(LookAtTargetSink::new(45, 90))),
                Box::new(Timed::new(MoveToTargetSink::default())),
                Box::new(door::interact_with_door::create()),
                Box::new(stop_being_angry_if_target_dead::create()),
            ],
        ),
        ActivityData::with_priority_start(
            Activity::Idle,
            10,
            vec![
                Box::new(start_attacking::create_with_reason(
                    |_| true,
                    find_nearest_valid_attack_target,
                    |target| {
                        if target.get_player().is_some() {
                            TargetReason::ClosestPlayer
                        } else {
                            TargetReason::ClosestEntity
                        }
                    },
                )),
                Box::new(create_idle_look_behaviors()),
                Box::new(create_idle_movement_behaviors()),
                Box::new(set_look_and_interact::create(&EntityType::PLAYER, 4)),
            ],
        ),
        ActivityData::with_gate_memory(
            Activity::Fight,
            10,
            vec![
                Box::new(stop_attacking_if_target_invalid::create_with_target_events(
                    |tick, target| {
                        !tick.state.attack_target_is_plugin_override
                            && find_nearest_valid_attack_target(tick)
                                .is_none_or(|nearest| !Arc::ptr_eq(&nearest, target))
                    },
                    |_, _| {},
                )),
                Box::new(
                    set_walk_target_from_attack_target_if_target_out_of_reach::create(|_| 1.0),
                ),
                Box::new(melee_attack::create(PiglinAi::MELEE_ATTACK_COOLDOWN)),
            ],
            types::ATTACK_TARGET.id(),
        ),
    ]
}

fn create_idle_look_behaviors() -> GateBehavior {
    let look = |kind| set_entity_look_target::for_type(kind, PiglinAi::MAX_LOOK_DIST);
    run_one(vec![
        (Box::new(look(&EntityType::PLAYER)), 1),
        (Box::new(look(&EntityType::PIGLIN)), 1),
        (Box::new(look(&EntityType::PIGLIN_BRUTE)), 1),
        (
            Box::new(set_entity_look_target::any(PiglinAi::MAX_LOOK_DIST)),
            1,
        ),
        (Box::new(DoNothing::new(30, 60)), 1),
    ])
}

fn create_idle_movement_behaviors() -> GateBehavior {
    let speed = PiglinAi::SPEED_MULTIPLIER_WHEN_IDLING;
    let interact = |kind| {
        interact_with::of(
            kind,
            PiglinAi::INTERACTION_RANGE,
            types::INTERACTION_TARGET,
            speed,
            2,
        )
    };
    run_one(vec![
        (Box::new(random_stroll::stroll(speed)), 2),
        (Box::new(interact(&EntityType::PIGLIN)), 2),
        (Box::new(interact(&EntityType::PIGLIN_BRUTE)), 2),
        (
            Box::new(stroll_to_poi::create(
                types::HOME,
                speed,
                HOME_CLOSE_ENOUGH_DISTANCE,
                HOME_TOO_FAR_DISTANCE,
            )),
            2,
        ),
        (
            Box::new(stroll_around_poi::create(
                types::HOME,
                speed,
                HOME_STROLL_AROUND_DISTANCE,
            )),
            2,
        ),
        (Box::new(DoNothing::new(30, 60)), 1),
    ])
}

fn find_nearest_valid_attack_target(tick: &BrainTick<'_>) -> Option<Arc<dyn EntityBase>> {
    if let Some(target) = PiglinAi::anger_target(tick) {
        return Some(target);
    }
    if let Some(player) = tick.state.get(types::NEAREST_VISIBLE_ATTACKABLE_PLAYER) {
        return Some(player.clone());
    }
    tick.state.get(types::NEAREST_VISIBLE_NEMESIS).cloned()
}

pub(super) fn update_activity(brute: &PiglinBruteEntity) {
    let (changed, fighting, attacking) = brute.mob_entity.with_brain(brute, |brain| {
        let previous = brain.get_active_non_core_activity();
        brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Idle]);
        (
            previous != brain.get_active_non_core_activity(),
            brain.is_active(Activity::Fight),
            brain.has_memory_value(types::ATTACK_TARGET.id()),
        )
    });
    if changed && fighting {
        brute.make_sound(Sound::EntityPiglinBruteAngry);
    }
    brute.mob_entity.set_attacking(attacking);
    if f64::from(brute.get_random().random::<f32>()) < ACTIVITY_SOUND_LIKELIHOOD_PER_TICK
        && fighting
    {
        brute.make_sound(Sound::EntityPiglinBruteAngry);
    }
}
