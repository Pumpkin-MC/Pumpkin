use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use pumpkin_data::attributes::Attributes;
use pumpkin_util::math::vector3::Vector3;

use super::{
    Control, MoveControlTrait,
    move_control::{MoveControl, Operation},
};
use crate::entity::mob::{Mob, guardian::GuardianState};

const SPEED_LERP: f32 = 0.125;
const VERTICAL_ACCELERATION: f64 = 0.1;
const SWAY: f64 = 0.05;
const LOOK_LERP: f64 = 0.125;

/// Vanilla `Guardian.GuardianMoveControl`.
pub struct GuardianMoveControl {
    inner: MoveControl,
    state: Arc<GuardianState>,
}

impl GuardianMoveControl {
    pub fn new(state: Arc<GuardianState>) -> Self {
        Self {
            inner: MoveControl::default(),
            state,
        }
    }
}

impl Control for GuardianMoveControl {}

impl MoveControlTrait for GuardianMoveControl {
    fn tick(&mut self, mob: &dyn Mob) {
        let mob_entity = mob.get_mob_entity();
        let living = &mob_entity.living_entity;
        let entity = &living.entity;
        if self.inner.operation != Operation::MoveTo || mob_entity.steered().navigator().is_done() {
            mob_entity.set_speed(0.0);
            self.state.set_moving(entity, false);
            return;
        }

        let pos = entity.pos.load();
        let delta = Vector3::new(
            self.inner.wanted_x - pos.x,
            self.inner.wanted_y - pos.y,
            self.inner.wanted_z - pos.z,
        );
        let length = delta.length();
        let direction = delta.normalize();
        let yaw = MoveControl::rotlerp(
            entity.yaw.load(),
            delta.z.atan2(delta.x).to_degrees() as f32 - 90.0,
            MoveControl::MAX_TURN,
        );
        entity.yaw.store(yaw);
        entity.body_yaw.store(yaw);

        let target_speed = (self.inner.speed_modifier
            * living.get_attribute_value(&Attributes::MOVEMENT_SPEED))
            as f32;
        let speed = living.get_speed() + SPEED_LERP * (target_speed - living.get_speed());
        mob_entity.set_speed(speed);

        let phase = f64::from(entity.tick_count.load(Relaxed) + entity.entity_id);
        let push = (phase * 0.5).sin() * SWAY;
        let (sin, cos) = f64::from(yaw.to_radians()).sin_cos();
        let y_push = (phase * 0.75).sin() * SWAY;
        entity.velocity.store(entity.velocity.load().add_raw(
            push * cos,
            y_push * (sin + cos) * 0.25 + f64::from(speed) * direction.y * VERTICAL_ACCELERATION,
            push * sin,
        ));

        if length > 0.0 {
            let eye_y = entity.get_eye_pos().y;
            let new_look = Vector3::new(
                pos.x + direction.x * 2.0,
                eye_y + direction.y / length,
                pos.z + direction.z * 2.0,
            );
            // Lock order: `move_control` (held by the caller), then `look_control`.
            let mut look_control = mob_entity
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let old_look = look_control
                .wanted_position()
                .filter(|_| look_control.is_looking_at_target())
                .unwrap_or(new_look);
            let look = old_look + (new_look - old_look) * LOOK_LERP;
            look_control.look_at_with_range(look.x, look.y, look.z, 10.0, 40.0);
        }
        self.state.set_moving(entity, true);
    }

    fn set_wanted_position(&mut self, x: f64, y: f64, z: f64, speed_modifier: f64) {
        self.inner.set_wanted_position(x, y, z, speed_modifier);
    }

    fn strafe(&mut self, forwards: f32, right: f32) {
        self.inner.strafe(forwards, right);
    }

    fn has_wanted(&self) -> bool {
        self.inner.has_wanted()
    }

    fn get_speed_modifier(&self) -> f64 {
        self.inner.get_speed_modifier()
    }

    fn get_wanted_position(&self) -> Vector3<f64> {
        MoveControlTrait::get_wanted_position(&self.inner)
    }
}
