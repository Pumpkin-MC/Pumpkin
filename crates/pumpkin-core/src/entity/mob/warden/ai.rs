use std::sync::{Arc, atomic::Ordering};

use pumpkin_data::{
    attributes::Attributes, entity::EntityPose, environment_attribute::Activity, sound::Sound,
};
use pumpkin_util::random::RandomImpl;

use super::{EMERGE_DURATION, WardenEntity, anger::ANGRY, sonic_boom::SonicBoom};
use crate::entity::{
    EntityBase,
    ai::brain::{
        Brain, BrainProvider, BrainState, BrainTick,
        activity::ActivityData,
        behavior::{
            Behavior, DoNothing, LookAtTargetSink, MoveToTargetSink, OneShot, Swim, Timed,
            go_to_target_location, interact::set_entity_look_target, melee_attack, random_stroll,
            run_one_with_conditions, set_walk_target_from_attack_target_if_target_out_of_reach,
            stop_attacking_if_target_invalid, utils,
        },
        memory::{
            BlockPosTracker, MemoryModuleId,
            MemoryStatus::{self, Registered, ValueAbsent, ValuePresent},
            PackedMemories, PositionTracker, types,
        },
        sensing::SensorType,
    },
    mob::Mob,
};

pub(super) const DIGGING_COOLDOWN: i64 = 1200;
const DIGGING_DURATION: i32 = 100;
const ROAR_DURATION: i32 = 84;
const SNIFFING_DURATION: i32 = 84;
const TICKS_BEFORE_PLAYING_ROAR_SOUND: i64 = 25;
const ROAR_ANGER_INCREASE: i32 = 20;

pub(super) fn make_brain(warden: &WardenEntity, packed: &PackedMemories) -> Brain {
    BrainProvider {
        memory_types: const {
            &[
                types::NEAREST_VISIBLE_NEMESIS.id(),
                types::RECENT_PROJECTILE.id(),
                types::TOUCH_COOLDOWN.id(),
                types::VIBRATION_COOLDOWN.id(),
            ]
        },
        sensor_types: &[SensorType::NearestPlayers, SensorType::WardenEntity],
        activities,
    }
    .make_brain(warden, packed)
}

pub(super) fn update_activity(brain: &mut BrainState) {
    brain.set_active_activity_to_first_valid(&[
        Activity::Emerge,
        Activity::Dig,
        Activity::Roar,
        Activity::Fight,
        Activity::Investigate,
        Activity::Sniff,
        Activity::Idle,
    ]);
}

fn activities(mob: &dyn Mob) -> Vec<ActivityData> {
    vec![
        ActivityData::with_priority_start(
            Activity::Core,
            0,
            vec![
                Box::new(Timed::new(Swim::new(0.8))),
                Box::new(set_look_target()),
                Box::new(Timed::new(LookAtTargetSink::new(45, 90))),
                Box::new(Timed::new(MoveToTargetSink::new(150, 250))),
            ],
        ),
        ActivityData::with_gate_memory(
            Activity::Emerge,
            5,
            vec![Box::new(Timed::new(Emerging))],
            types::IS_EMERGING.id(),
        ),
        ActivityData::with_pairs_and_conditions(
            Activity::Dig,
            vec![
                (
                    0,
                    Box::new(OneShot::new("ForceUnmount", vec![], |tick| {
                        if !tick.mob.get_entity().is_passenger() {
                            return false;
                        }
                        tick.defer(|mob| {
                            mob.get_entity().stop_riding();
                        });
                        true
                    })),
                ),
                (1, Box::new(Timed::new(Digging))),
            ],
            vec![
                (types::ROAR_TARGET.id(), ValueAbsent),
                (types::DIG_COOLDOWN.id(), ValueAbsent),
            ],
        ),
        ActivityData::with_priority_start(
            Activity::Idle,
            10,
            vec![
                Box::new(set_roar_target()),
                Box::new(try_to_sniff()),
                Box::new(run_one_with_conditions(
                    vec![(types::IS_SNIFFING.id(), ValueAbsent)],
                    vec![
                        (Box::new(random_stroll::stroll(0.5)), 2),
                        (Box::new(DoNothing::new(30, 60)), 1),
                    ],
                )),
            ],
        ),
        ActivityData::with_gate_memory(
            Activity::Roar,
            10,
            vec![Box::new(Timed::new(Roar))],
            types::ROAR_TARGET.id(),
        ),
        fight(mob),
        ActivityData::with_gate_memory(
            Activity::Investigate,
            5,
            vec![
                Box::new(set_roar_target()),
                Box::new(go_to_target_location::create(
                    types::DISTURBANCE_LOCATION,
                    2,
                    0.7,
                )),
            ],
            types::DISTURBANCE_LOCATION.id(),
        ),
        ActivityData::with_gate_memory(
            Activity::Sniff,
            5,
            vec![Box::new(set_roar_target()), Box::new(Timed::new(Sniffing))],
            types::IS_SNIFFING.id(),
        ),
    ]
}

fn fight(mob: &dyn Mob) -> ActivityData {
    let range = mob
        .get_mob_entity()
        .living_entity
        .get_attribute_value(&Attributes::FOLLOW_RANGE) as f32;
    ActivityData::with_gate_memory(
        Activity::Fight,
        10,
        vec![
            Box::new(OneShot::new(
                "SetDigCooldown",
                vec![(types::DIG_COOLDOWN.id(), Registered)],
                |tick| {
                    WardenEntity::refresh_dig_cooldown(tick.state);
                    true
                },
            )),
            Box::new(stop_attacking_if_target_invalid::create_with(
                |tick, target| {
                    tick.mob
                        .cast_any()
                        .downcast_ref::<WardenEntity>()
                        .is_none_or(|warden| {
                            warden.anger().active_anger(Some(target.as_ref())) < ANGRY
                        })
                },
                |tick, target| {
                    if !tick.mob.can_attack(target.as_ref())
                        && let Some(warden) = tick.mob.cast_any().downcast_ref::<WardenEntity>()
                    {
                        warden.anger().clear(target.as_ref());
                    }
                    WardenEntity::refresh_dig_cooldown(tick.state);
                },
                true,
                false,
            )),
            Box::new(set_entity_look_target::create_with_state(
                |state, target| {
                    state
                        .get(types::ATTACK_TARGET)
                        .is_some_and(|t| Arc::ptr_eq(t, target))
                },
                range,
            )),
            Box::new(set_walk_target_from_attack_target_if_target_out_of_reach::create(|_| 1.2)),
            Box::new(Timed::new(SonicBoom)),
            Box::new(melee_attack::create(18)),
        ],
        types::ATTACK_TARGET.id(),
    )
}

fn set_look_target() -> OneShot {
    OneShot::new(
        "SetWardenLookTarget",
        vec![
            (types::LOOK_TARGET.id(), Registered),
            (types::DISTURBANCE_LOCATION.id(), Registered),
            (types::ROAR_TARGET.id(), Registered),
            (types::ATTACK_TARGET.id(), ValueAbsent),
        ],
        |tick| {
            let Some(pos) = tick
                .state
                .get(types::ROAR_TARGET)
                .map(|target| target.get_entity().block_pos.load())
                .or_else(|| tick.state.get(types::DISTURBANCE_LOCATION).copied())
            else {
                return false;
            };
            tick.state.set(
                types::LOOK_TARGET,
                Arc::new(BlockPosTracker::new(pos)) as Arc<dyn PositionTracker>,
            );
            true
        },
    )
}

fn set_roar_target() -> OneShot {
    OneShot::new(
        "SetRoarTarget",
        vec![
            (types::ROAR_TARGET.id(), ValueAbsent),
            (types::ATTACK_TARGET.id(), ValueAbsent),
            (types::CANT_REACH_WALK_TARGET_SINCE.id(), Registered),
        ],
        |tick| {
            let Some(warden) = tick.mob.cast_any().downcast_ref::<WardenEntity>() else {
                return false;
            };
            let Some(target) = warden.angry_at(tick.state) else {
                return false;
            };
            tick.state.set(types::ROAR_TARGET, target);
            tick.state.erase(types::CANT_REACH_WALK_TARGET_SINCE.id());
            true
        },
    )
}

fn set_pose(tick: &mut BrainTick<'_>, pose: EntityPose) {
    tick.defer(move |mob| {
        if let Some(warden) = mob.cast_any().downcast_ref::<WardenEntity>() {
            warden.change_pose(pose);
        }
    });
}

fn try_to_sniff() -> OneShot {
    OneShot::new(
        "TryToSniff",
        vec![
            (types::IS_SNIFFING.id(), Registered),
            (types::WALK_TARGET.id(), Registered),
            (types::SNIFF_COOLDOWN.id(), ValueAbsent),
            (types::NEAREST_ATTACKABLE.id(), ValuePresent),
            (types::DISTURBANCE_LOCATION.id(), ValueAbsent),
        ],
        |tick| {
            let cooldown = 100
                + tick
                    .world
                    .random
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .next_bounded_i32(101);
            tick.state.set(types::IS_SNIFFING, ());
            tick.state
                .set_with_expiry(types::SNIFF_COOLDOWN, (), i64::from(cooldown));
            tick.state.erase(types::WALK_TARGET.id());
            set_pose(tick, EntityPose::Sniffing);
            true
        },
    )
}

struct Emerging;
impl Behavior for Emerging {
    fn debug_name(&self) -> &'static str {
        "Emerging"
    }
    fn min_duration(&self) -> i32 {
        EMERGE_DURATION
    }
    fn max_duration(&self) -> i32 {
        EMERGE_DURATION
    }
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        const CONDITIONS: &[(MemoryModuleId, MemoryStatus)] = &[
            (types::IS_EMERGING.id(), ValuePresent),
            (types::WALK_TARGET.id(), ValueAbsent),
            (types::LOOK_TARGET.id(), Registered),
        ];
        CONDITIONS
    }
    fn can_still_use(&mut self, _: &mut BrainTick<'_>) -> bool {
        true
    }
    fn start(&mut self, tick: &mut BrainTick<'_>) {
        set_pose(tick, EntityPose::Emerging);
        tick.defer(|mob| {
            if mob.get_entity().pose.load() == EntityPose::Emerging {
                mob.play_entity_sound(Sound::EntityWardenEmerge, 5.0, 1.0);
            }
        });
    }
    fn stop(&mut self, tick: &mut BrainTick<'_>, _: bool) {
        if tick.mob.get_entity().pose.load() == EntityPose::Emerging {
            set_pose(tick, EntityPose::Standing);
        }
    }
}

struct Digging;
impl Behavior for Digging {
    fn debug_name(&self) -> &'static str {
        "Digging"
    }
    fn min_duration(&self) -> i32 {
        DIGGING_DURATION
    }
    fn max_duration(&self) -> i32 {
        DIGGING_DURATION
    }
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        const CONDITIONS: &[(MemoryModuleId, MemoryStatus)] = &[
            (types::ATTACK_TARGET.id(), ValueAbsent),
            (types::WALK_TARGET.id(), ValueAbsent),
        ];
        CONDITIONS
    }
    fn check_extra_start_conditions(&mut self, tick: &mut BrainTick<'_>) -> bool {
        let entity = tick.mob.get_entity();
        entity.on_ground.load(Ordering::Relaxed) || entity.is_in_liquid()
    }
    fn can_still_use(&mut self, tick: &mut BrainTick<'_>) -> bool {
        !tick.mob.get_entity().is_removed()
    }
    fn start(&mut self, tick: &mut BrainTick<'_>) {
        if tick.mob.get_entity().on_ground.load(Ordering::Relaxed) {
            set_pose(tick, EntityPose::Digging);
            tick.defer(|mob| {
                if mob.get_entity().pose.load() == EntityPose::Digging {
                    mob.play_entity_sound(Sound::EntityWardenDig, 5.0, 1.0);
                }
            });
        } else {
            tick.defer(|mob| {
                mob.play_entity_sound(Sound::EntityWardenAgitated, 5.0, 1.0);
                super::bedrock_sound(mob.get_entity(), "agitated");
            });
            // Liquid-only digging discards immediately without a pose change.
            tick.defer(|mob| mob.get_entity().remove());
        }
    }
    fn stop(&mut self, tick: &mut BrainTick<'_>, _: bool) {
        tick.defer(|mob| {
            if mob.get_entity().pose.load() == EntityPose::Digging && !mob.get_entity().is_removed()
            {
                mob.get_entity().remove();
            }
        });
    }
}

struct Sniffing;
impl Behavior for Sniffing {
    fn debug_name(&self) -> &'static str {
        "Sniffing"
    }
    fn min_duration(&self) -> i32 {
        SNIFFING_DURATION
    }
    fn max_duration(&self) -> i32 {
        SNIFFING_DURATION
    }
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        const CONDITIONS: &[(MemoryModuleId, MemoryStatus)] = &[
            (types::IS_SNIFFING.id(), ValuePresent),
            (types::ATTACK_TARGET.id(), ValueAbsent),
            (types::WALK_TARGET.id(), ValueAbsent),
            (types::LOOK_TARGET.id(), Registered),
            (types::NEAREST_ATTACKABLE.id(), Registered),
            (types::DISTURBANCE_LOCATION.id(), Registered),
            (types::SNIFF_COOLDOWN.id(), Registered),
        ];
        CONDITIONS
    }
    fn can_still_use(&mut self, _: &mut BrainTick<'_>) -> bool {
        true
    }
    fn start(&mut self, tick: &mut BrainTick<'_>) {
        tick.defer(|mob| mob.play_entity_sound(Sound::EntityWardenSniff, 5.0, 1.0));
    }
    fn stop(&mut self, tick: &mut BrainTick<'_>, _: bool) {
        if tick.mob.get_entity().pose.load() == EntityPose::Sniffing {
            set_pose(tick, EntityPose::Standing);
        }
        tick.defer(|mob| {
            let Some(warden) = mob.cast_any().downcast_ref::<WardenEntity>() else {
                return;
            };
            let target = warden.mob_entity.with_brain(warden, |brain| {
                brain.erase(types::IS_SNIFFING.id());
                brain.get(types::NEAREST_ATTACKABLE).cloned()
            });
            if let Some(target) = target.filter(|t| warden.can_target_entity(t.as_ref())) {
                let delta = target.get_entity().pos.load() - warden.get_entity().pos.load();
                if delta.horizontal_length_squared() < 36.0 && delta.y.abs() < 20.0 {
                    let world = warden.get_entity().world.load_full();
                    let owner = warden.mob_entity.with_brain(warden, Brain::identity);
                    warden.increase_anger(&target, 35, true);
                    if !warden.still_current(&world, &owner) {
                        return;
                    }
                }
                if !warden.mob_entity.with_brain(warden, |brain| {
                    brain.has_memory_value(types::DISTURBANCE_LOCATION.id())
                }) {
                    warden.disturb(target.get_entity().block_pos.load());
                }
            }
        });
    }
}

struct Roar;
impl Behavior for Roar {
    fn debug_name(&self) -> &'static str {
        "Roar"
    }
    fn min_duration(&self) -> i32 {
        ROAR_DURATION
    }
    fn max_duration(&self) -> i32 {
        ROAR_DURATION
    }
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        const CONDITIONS: &[(MemoryModuleId, MemoryStatus)] = &[
            (types::ROAR_TARGET.id(), ValuePresent),
            (types::ATTACK_TARGET.id(), ValueAbsent),
            (types::ROAR_SOUND_COOLDOWN.id(), Registered),
            (types::ROAR_SOUND_DELAY.id(), Registered),
        ];
        CONDITIONS
    }
    fn can_still_use(&mut self, _: &mut BrainTick<'_>) -> bool {
        true
    }
    fn start(&mut self, tick: &mut BrainTick<'_>) {
        let Some(target) = tick.state.get(types::ROAR_TARGET).cloned() else {
            return;
        };
        tick.state
            .set_with_expiry(types::ROAR_SOUND_DELAY, (), TICKS_BEFORE_PLAYING_ROAR_SOUND);
        tick.state.erase(types::WALK_TARGET.id());
        utils::look_at_entity(tick.state, target.clone());
        set_pose(tick, EntityPose::Roaring);
        tick.defer(move |mob| {
            if let Some(warden) = mob.cast_any().downcast_ref::<WardenEntity>() {
                warden.increase_anger(&target, ROAR_ANGER_INCREASE, false);
            }
        });
    }
    fn tick(&mut self, tick: &mut BrainTick<'_>) {
        if !tick.state.has_memory_value(types::ROAR_SOUND_DELAY.id())
            && !tick.state.has_memory_value(types::ROAR_SOUND_COOLDOWN.id())
        {
            tick.state.set_with_expiry(
                types::ROAR_SOUND_COOLDOWN,
                (),
                i64::from(ROAR_DURATION) - TICKS_BEFORE_PLAYING_ROAR_SOUND,
            );
            tick.defer(|mob| mob.play_entity_sound(Sound::EntityWardenRoar, 3.0, 1.0));
        }
    }
    fn stop(&mut self, tick: &mut BrainTick<'_>, _: bool) {
        let revision = tick.state.attack_target_revision();
        if tick.mob.get_entity().pose.load() == EntityPose::Roaring {
            set_pose(tick, EntityPose::Standing);
        }
        let Some(target) = tick.state.get(types::ROAR_TARGET).cloned() else {
            return;
        };
        tick.defer(move |mob| {
            let Some(warden) = mob.cast_any().downcast_ref::<WardenEntity>() else {
                return;
            };
            let world = warden.get_entity().world.load_full();
            let owns_roar = |brain: &Brain| {
                brain
                    .get(types::ROAR_TARGET)
                    .is_some_and(|t| Arc::ptr_eq(t, &target))
            };
            let (owner, unchanged) = warden.mob_entity.with_brain(warden, |brain| {
                (
                    brain.identity(),
                    owns_roar(brain) && brain.attack_target_revision() == revision,
                )
            });
            let accepted = unchanged && warden.set_attack_target(target.clone());
            if !warden.still_current(&world, &owner) {
                return;
            }
            warden.mob_entity.with_brain(warden, |brain| {
                if owns_roar(brain) {
                    // A veto or an explicitly empty result must not start
                    // another roar. Preserve a callback's newer decision.
                    if accepted || brain.attack_target_revision() == revision {
                        warden.anger().clear(target.as_ref());
                    }
                    brain.erase(types::ROAR_TARGET.id());
                }
            });
        });
    }
}
