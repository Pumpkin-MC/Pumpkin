use super::{EnderDragonEntity, EnderDragonPhase, Phase};
use crate::entity::{EntityBase, ai::target_predicate::TargetPredicate};
use pumpkin_util::math::{atan2, wrap_degrees_f64};
use std::sync::{PoisonError, atomic::Ordering};

const SITTING_SCANNING_IDLE_TICKS: i32 = 100;
const SITTING_ATTACK_Y_VIEW_RANGE: f64 = 10.0;
const SITTING_ATTACK_VIEW_RANGE: f64 = 20.0;
const SITTING_CHARGE_VIEW_RANGE: f64 = 150.0;

impl Phase {
    pub(super) fn scan(&self, dragon: &EnderDragonEntity) {
        let scanning_time = self.ticks.fetch_add(1, Ordering::Relaxed) + 1;
        let entity = dragon.get_entity();
        let world = entity.world.load();
        let pos = entity.pos.load();
        let scan =
            TargetPredicate::create_attackable().set_base_max_distance(SITTING_ATTACK_VIEW_RANGE);
        let nearest = world.get_nearest_player(pos, SITTING_ATTACK_VIEW_RANGE, |player| {
            (player.get_entity().pos.load().y - pos.y).abs() <= SITTING_ATTACK_Y_VIEW_RANGE
                && scan.test(&world, Some(dragon), player.as_ref())
        });
        if let Some(player) = nearest {
            if scanning_time > 25 {
                dragon.set_phase(EnderDragonPhase::SitAttacking);
                return;
            }
            let target = player.get_entity().pos.load();
            let angle = dragon.angle_to(target);
            if angle > 10.0 {
                let head = dragon.parts[0].entity.pos.load();
                let x = target.x - head.x;
                let z = target.z - head.z;
                let yaw = entity.yaw.load();
                let delta = wrap_degrees_f64(
                    180.0 - atan2(x, z) * 180.0 / f64::from(std::f32::consts::PI) - f64::from(yaw),
                )
                .clamp(-100.0, 100.0);
                let speed = x.hypot(z) as f32 + 1.0;
                let mut accel = dragon
                    .yaw_rot_accel
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                *accel *= 0.8;
                *accel += delta as f32 * Self::turn_speed(speed);
                entity.yaw.store(yaw + *accel);
            }
        } else if scanning_time >= SITTING_SCANNING_IDLE_TICKS {
            let charge = TargetPredicate::create_attackable()
                .set_base_max_distance(SITTING_CHARGE_VIEW_RANGE);
            let target = world.get_nearest_player(pos, SITTING_CHARGE_VIEW_RANGE, |player| {
                charge.test(&world, Some(dragon), player.as_ref())
            });
            dragon.set_phase(EnderDragonPhase::TakingOff);
            if let Some(player) = target {
                dragon.set_phase(EnderDragonPhase::Charging);
                dragon
                    .phase_manager
                    .get_phase(EnderDragonPhase::Charging)
                    .flight()
                    .target = Some(player.get_entity().pos.load());
            }
        }
    }
}
