use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityStatus;
use pumpkin_protocol::bedrock::server::ActorEventID;
use pumpkin_util::Difficulty;

use super::{Controls, Goal};
use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use crate::entity::mob::{Mob, guardian::GuardianState};
use crate::plugin::api::events::entity::entity_target::TargetReason;

const ATTACK_TIME: i32 = 80;
const ELDER_ATTACK_TIME: i32 = 60;
/// Ticks of aiming before the beam locks on and shows.
const WARMUP_TICKS: i32 = 10;
pub(crate) const MIN_TARGET_DISTANCE_SQ: f64 = 9.0;

fn is_living(target: &dyn EntityBase) -> bool {
    target
        .get_living_entity()
        .is_some_and(LivingEntity::is_alive)
}

/// Vanilla `Guardian.GuardianAttackGoal`.
pub struct GuardianAttackGoal {
    state: Arc<GuardianState>,
    elder: bool,
    attack_time: i32,
    finished: bool,
}

impl GuardianAttackGoal {
    #[must_use]
    pub const fn new(state: Arc<GuardianState>, elder: bool) -> Self {
        Self {
            state,
            elder,
            attack_time: 0,
            finished: false,
        }
    }

    fn look_at(mob: &dyn Mob, target: &Arc<dyn EntityBase>) {
        mob.get_mob_entity()
            .look_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .look_at_entity_with_range(target, 90.0, 90.0);
    }

    fn finish(&mut self, mob: &dyn Mob) {
        // A plugin can retain or replace the target. The next beam still needs a full charge.
        self.finished = true;
        mob.set_mob_target(None, TargetReason::ForgotTarget);
    }

    fn hit(&self, mob: &dyn Mob, target: &Arc<dyn EntityBase>) {
        let entity = mob.get_entity();
        let mut magic_damage = 1.0;
        if entity.world.load().level_info.load().difficulty == Difficulty::Hard {
            magic_damage += 2.0;
        }
        if self.elder {
            magic_damage += 2.0;
        }
        let attacker: &dyn EntityBase = mob;
        target.damage_with_context(
            target.as_ref(),
            magic_damage,
            DamageType::INDIRECT_MAGIC,
            None,
            Some(attacker),
            Some(attacker),
        );
        mob.get_mob_entity().try_attack(attacker, target.as_ref());
    }
}

impl Goal for GuardianAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        mob.get_mob_entity()
            .get_target()
            .is_some_and(|target| is_living(target.as_ref()))
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        if self.finished {
            return false;
        }
        let entity = mob.get_entity();
        mob.get_mob_entity().get_target().is_some_and(|target| {
            is_living(target.as_ref())
                && (self.elder
                    || entity
                        .pos
                        .load()
                        .squared_distance_to_vec(&target.get_entity().pos.load())
                        > MIN_TARGET_DISTANCE_SQ)
        })
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.finished = false;
        self.attack_time = -WARMUP_TICKS;
        let mob_entity = mob.get_mob_entity();
        mob_entity.steered().navigator().stop();
        if let Some(target) = mob_entity.get_target() {
            Self::look_at(mob, &target);
        }
        mob.get_entity().velocity_dirty.store(true, Relaxed);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.state.set_attack_target(mob.get_entity(), 0);
        if !self.finished {
            self.finish(mob);
        }
        self.state.stroll_trigger.store(true, Relaxed);
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if self.finished {
            return;
        }
        let mob_entity = mob.get_mob_entity();
        let Some(target) = mob_entity.get_target() else {
            return;
        };
        mob_entity.steered().navigator().stop();
        Self::look_at(mob, &target);
        if !mob.has_line_of_sight(target.get_entity()) {
            self.finish(mob);
            return;
        }

        let entity = mob.get_entity();
        let target_id = target.get_entity().entity_id;
        if self.attack_time >= 0 && self.state.attack_target_id() != target_id {
            self.state.set_attack_target(entity, 0);
            self.attack_time = -WARMUP_TICKS;
        }
        self.attack_time += 1;
        let duration = if self.elder {
            ELDER_ATTACK_TIME
        } else {
            ATTACK_TIME
        };
        if self.attack_time == 0 {
            self.state.set_attack_target(entity, target_id);
            if !entity.is_silent() {
                entity.world.load().send_entity_status(
                    entity,
                    EntityStatus::GuardianAttackSound,
                    ActorEventID::GuardianAttackSound,
                );
            }
        } else if self.attack_time >= duration {
            self.hit(mob, &target);
            self.finish(mob);
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }
}
