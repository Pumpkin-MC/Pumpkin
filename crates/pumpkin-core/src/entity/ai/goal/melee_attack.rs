use super::{Controls, Goal, GoalReach};

use crate::entity::EntityBase;
use crate::entity::ai::goal::revenge::MobFilter;
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::mob::Mob;
use crate::entity::predicate::EntityPredicate;
use crate::plugin::api::events::entity::entity_target::TargetReason;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

const MAX_ATTACK_TIME: i64 = 20;

type AttackCheck = fn(&mut MeleeAttackGoal, &dyn Mob, &dyn EntityBase);

pub struct MeleeAttackGoal {
    goal_control: Controls,
    speed: f64,
    pause_when_mob_idle: bool,
    //path: Path, TODO: add path when Navigation is implemented
    #[expect(dead_code)]
    target_location: Vector3<f64>,
    update_countdown_ticks: i32,
    cooldown: i32,
    #[expect(dead_code)]
    attack_interval_ticks: i32,
    last_update_time: i64,
    last_target_position: Option<Vector3<f64>>,
    gate: Option<MobFilter>,
    attack: Option<fn(&dyn Mob, &dyn EntityBase)>,
    check: Option<AttackCheck>,
    on_stop: Option<fn(&dyn Mob)>,
}

impl MeleeAttackGoal {
    #[must_use]
    pub fn new(speed: f64, pause_when_mob_idle: bool) -> Self {
        Self {
            goal_control: Controls::MOVE | Controls::LOOK,
            speed,
            pause_when_mob_idle,
            target_location: Vector3::new(0.0, 0.0, 0.0),
            update_countdown_ticks: 0,
            cooldown: 0,
            attack_interval_ticks: 20,
            last_update_time: 0,
            last_target_position: None,
            gate: None,
            attack: None,
            check: None,
            on_stop: None,
        }
    }

    /// Extra condition for starting and for continuing
    #[must_use]
    pub const fn gated_by(mut self, gate: MobFilter) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Replaces the swing and hit, vanilla `checkAndPerformAttack` overrides.
    #[must_use]
    pub const fn performing(mut self, attack: fn(&dyn Mob, &dyn EntityBase)) -> Self {
        self.attack = Some(attack);
        self
    }

    /// Replaces the whole `checkAndPerformAttack`, which runs every tick once the target is set.
    /// When set, `performing` is ignored.
    #[must_use]
    pub const fn checking(mut self, check: AttackCheck) -> Self {
        self.check = Some(check);
        self
    }

    /// Runs at the start of `stop`, for subclasses that override it.
    #[must_use]
    pub const fn on_stop(mut self, step: fn(&dyn Mob)) -> Self {
        self.on_stop = Some(step);
        self
    }

    #[must_use]
    pub fn get_max_cooldown(&self) -> i32 {
        self.get_tick_count(20)
    }

    pub fn reset_attack_cooldown(&mut self) {
        self.cooldown = self.get_max_cooldown();
    }

    #[must_use]
    pub const fn get_ticks_until_next_attack(&self) -> i32 {
        self.cooldown
    }

    #[cfg(test)]
    pub(crate) const fn set_ticks_until_next_attack(&mut self, ticks: i32) {
        self.cooldown = ticks;
    }

    #[must_use]
    pub const fn is_time_to_attack(&self) -> bool {
        self.get_ticks_until_next_attack() <= 0
    }

    #[must_use]
    pub fn can_perform_attack(&self, mob: &dyn Mob, target: &dyn EntityBase) -> bool {
        self.is_time_to_attack()
            && mob.is_in_attack_range(target)
            && mob.has_line_of_sight(target.get_entity())
    }

    fn check_and_perform_attack(&mut self, mob: &dyn Mob, target: &dyn EntityBase) {
        if let Some(check) = self.check {
            check(self, mob, target);
            return;
        }
        if !self.can_perform_attack(mob, target) {
            return;
        }
        self.reset_attack_cooldown();
        if let Some(attack) = self.attack {
            attack(mob, target);
            return;
        }

        mob.get_mob_entity().living_entity.swing_hand();
        let damaged = mob.do_hurt_target(target);
        if damaged {
            mob.on_attack(target);
        }
    }
}

impl Goal for MeleeAttackGoal {
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        let links = mob
            .get_mob_entity()
            .get_target()
            .map(|target| target.get_entity().entity_id)
            .into_iter()
            .collect();
        Some(GoalReach {
            speed: if running || mob.get_mob_entity().get_target().is_some() {
                self.speed
            } else {
                0.0
            },
            links,
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if self.gate.is_some_and(|gate| !gate(mob)) {
            return false;
        }
        let time = mob.get_entity().world.load().get_world_age();

        if time - self.last_update_time < MAX_ATTACK_TIME {
            return false;
        }
        self.last_update_time = time;

        let target = mob.get_mob_entity().get_target();

        let Some(target) = target.as_ref() else {
            return false;
        };
        if !target.get_entity().is_alive() {
            return false;
        }
        // TODO: add path when is implemented Navigation
        true //TODO: modify that because if a path to the target not exists then call mob.is_in_attack_range(target)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        if self.gate.is_some_and(|gate| !gate(mob)) {
            return false;
        }
        let target = mob.get_mob_entity().get_target().clone();

        let Some(target) = target else {
            return false;
        };
        if !target.get_entity().is_alive() {
            return false;
        }

        if !self.pause_when_mob_idle {
            let is_idle = mob.is_navigator_idle();
            return !is_idle;
        }

        let is_valid_target = !target
            .get_player()
            .is_some_and(|p| p.is_spectator() || p.is_creative());

        let in_range = mob
            .get_mob_entity()
            .is_in_position_target_range_pos(&target.get_entity().block_pos.load());

        in_range && is_valid_target
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity().set_attacking(true);

        let target = mob.get_mob_entity().get_target().clone();
        if let Some(target) = target {
            let steered = mob.get_mob_entity().steered();
            let mut navigator = steered.navigator();
            let target_pos = target.get_entity().pos.load();
            navigator.set_progress(NavigatorGoal {
                current_progress: mob.get_entity().pos.load(),
                destination: target_pos,
                speed: self.speed,
            });
            self.last_target_position = Some(target_pos);
        }
        self.update_countdown_ticks = 0;
        self.cooldown = 0;
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(on_stop) = self.on_stop {
            on_stop(mob);
        }
        // Only clear target if they switched to creative/spectator
        let should_clear = mob
            .get_mob_entity()
            .get_target()
            .as_deref()
            .is_some_and(|entity| {
                !EntityPredicate::ExceptCreativeOrSpectator.test(entity.get_entity())
            });
        if should_clear {
            mob.set_mob_target(None, TargetReason::ForgotTarget);
        }

        mob.get_mob_entity().set_attacking(false);

        // Vanilla: this.mob.getNavigation().stop()
        mob.get_mob_entity().steered().navigator().stop();
        self.last_target_position = None;
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let target = mob.get_mob_entity().get_target().clone();
        let Some(target) = target else {
            return;
        };

        mob.get_mob_entity()
            .look_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .look_at_entity_with_range(&target, 30.0, 30.0);

        self.update_countdown_ticks = (self.update_countdown_ticks - 1).max(0);

        let current_target_pos = target.get_entity().pos.load();
        let has_line_of_sight =
            self.pause_when_mob_idle || mob.has_line_of_sight(target.get_entity());
        let should_update_nav = has_line_of_sight
            && self.update_countdown_ticks <= 0
            && (self.last_target_position.is_none_or(|last_pos| {
                current_target_pos.squared_distance_to_vec(&last_pos) >= 1.0
            }) || mob.get_random().random::<f32>() < 0.05);

        if should_update_nav {
            let mob_pos = mob.get_entity().pos.load();
            let dist_sq = mob_pos.squared_distance_to_vec(&current_target_pos);
            let steered = mob.get_mob_entity().steered();
            let mut navigator = steered.navigator();
            navigator.set_progress(NavigatorGoal {
                current_progress: mob_pos,
                destination: current_target_pos,
                speed: self.speed,
            });
            self.last_target_position = Some(current_target_pos);
            self.update_countdown_ticks = 4 + mob.get_random().random_range(0..7);
            if dist_sq > 1024.0 {
                self.update_countdown_ticks += 10;
            } else if dist_sq > 256.0 {
                self.update_countdown_ticks += 5;
            }
            // TODO: add 15 more ticks when the path request fails.
            self.update_countdown_ticks = self.get_tick_count(self.update_countdown_ticks);
        }

        self.cooldown = (self.cooldown - 1).max(0);
        self.check_and_perform_attack(mob, target.as_ref());
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn controls(&self) -> Controls {
        self.goal_control
    }
}
