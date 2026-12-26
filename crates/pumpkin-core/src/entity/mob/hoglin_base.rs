use std::sync::atomic::{AtomicI32, Ordering};

use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityStatus;
use pumpkin_protocol::bedrock::server::ActorEventID;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::RandomImpl;

use crate::enchantment::EnchantmentHelper;
use crate::entity::mob::Mob;
use crate::entity::{EntityBase, y_rot};
use crate::world::World;

pub const ATTACK_ANIMATION_DURATION: i32 = 10;
pub const PROBABILITY_OF_SPAWNING_AS_BABY: f32 = 0.2;
pub const OTHER_TARGET_MAX_EXTRA_DIST: f64 = 4.0;

#[derive(Default)]
pub(super) struct AttackAnimation(AtomicI32);

impl AttackAnimation {
    pub(super) fn start(&self, body: &dyn Mob) {
        self.0.store(ATTACK_ANIMATION_DURATION, Ordering::Relaxed);
        let entity = body.get_entity();
        entity.world.load().send_entity_status(
            entity,
            EntityStatus::StartAttacking,
            ActorEventID::StartAttacking,
        );
    }

    pub(super) fn remaining_ticks(&self) -> i32 {
        self.0.load(Ordering::Relaxed)
    }

    pub(super) fn tick(&self) {
        let _ = self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |ticks| {
                (ticks > 0).then_some(ticks - 1)
            });
    }
}

#[must_use]
pub fn should_spawn_as_baby(world: &World) -> bool {
    world
        .random
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .next_f32()
        < PROBABILITY_OF_SPAWNING_AS_BABY
}

// Vanilla `Vec3.normalize()` treats lengths below `1.0e-5F` as zero.
const MIN_NORMALIZE_LENGTH: f64 = 1.0e-5f32 as f64;

/// Vanilla `HoglinBase.hurtAndThrowTarget`.
pub fn hurt_and_throw_target(body: &dyn Mob, target: &dyn EntityBase) -> bool {
    let body_living = &body.get_mob_entity().living_entity;
    let attack_damage = body_living.get_attribute_value(&Attributes::ATTACK_DAMAGE) as f32;
    let is_baby = body_living.is_baby();
    let actual_damage = if !is_baby && (attack_damage as i32) > 0 {
        let roll = body_living
            .entity
            .world
            .load()
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_bounded_i32(attack_damage as i32);
        attack_damage / 2.0 + roll as f32
    } else {
        attack_damage
    };

    let damaged = target.damage_with_context(
        target,
        actual_damage,
        DamageType::MOB_ATTACK,
        None,
        Some(body),
        Some(body),
    );
    if damaged {
        EnchantmentHelper::on_post_attack(
            body,
            target,
            &body_living.held_item(body),
            DamageType::MOB_ATTACK,
        );
        if !is_baby {
            throw_target(body, target);
        }
    }
    damaged
}

/// Vanilla `HoglinBase.throwTarget`.
pub fn throw_target(body: &dyn Mob, target: &dyn EntityBase) {
    let body_living = &body.get_mob_entity().living_entity;
    let knockback_power = body_living.get_attribute_value(&Attributes::ATTACK_KNOCKBACK);
    let knockback_resistance = target.get_living_entity().map_or(0.0, |living| {
        living.get_attribute_value(&Attributes::KNOCKBACK_RESISTANCE)
    });
    let effective_knockback_power = knockback_power - knockback_resistance;
    if effective_knockback_power <= 0.0 {
        return;
    }

    let body_pos = body_living.entity.pos.load();
    let target_entity = target.get_entity();
    let target_pos = target_entity.pos.load();
    let xd = target_pos.x - body_pos.x;
    let zd = target_pos.z - body_pos.z;

    let (horizontal_push_angle, horizontal_scale, vertical_scale) = {
        let world = body_living.entity.world.load();
        let mut random = world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let angle = (random.next_bounded_i32(21) - 10) as f32;
        let horizontal = effective_knockback_power * f64::from(random.next_f32() * 0.5 + 0.2);
        let vertical = effective_knockback_power * f64::from(random.next_f32()) * 0.5;
        (angle, horizontal, vertical)
    };

    let dist = xd.hypot(zd);
    let horizontal_dir = if dist < MIN_NORMALIZE_LENGTH {
        Vector3::default()
    } else {
        Vector3::new(xd / dist, 0.0, zd / dist)
    };
    let horizontal_push_vector = y_rot(horizontal_dir * horizontal_scale, horizontal_push_angle);

    target_entity.push_by(Vector3::new(
        horizontal_push_vector.x,
        vertical_scale,
        horizontal_push_vector.z,
    ));
    target_entity.mark_hurt();
}
