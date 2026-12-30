//! Bouncing off blocks after a move: vanilla `Entity.restituteMovementAfterCollisions`.
//!
//! Beds and slime blocks bounce through their `bounce_restitution`, walls and ceilings through
//! the `BOUNCINESS` attribute. Players bounce on their own client, so this only runs for
//! entities the server moves.

use std::sync::atomic::Ordering;

use pumpkin_data::attributes::Attributes;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockState};
use pumpkin_util::math::vector3::Vector3;

use super::EntityBase;

/// Vanilla `getBlockBounciness`: entities that aren't living keep 80% of a block's bounce.
const NON_LIVING_BLOCK_BOUNCE_SCALE: f32 = 0.8;

/// Vanilla `getEntityBounciness`: the `BOUNCINESS` attribute for living entities, else none.
pub fn entity_bounciness(entity: &dyn EntityBase) -> f64 {
    entity.get_living_entity().map_or(0.0, |living| {
        living.get_attribute_value(&Attributes::BOUNCINESS)
    })
}

/// Vanilla `getBlockBounciness`.
fn block_bounciness(entity: &dyn EntityBase, block: &Block) -> f64 {
    let bounciness = if entity.get_living_entity().is_some() {
        block.bounce_restitution
    } else {
        block.bounce_restitution * NON_LIVING_BLOCK_BOUNCE_SCALE
    };
    f64::from(bounciness)
}

/// Vanilla `getEffectiveGravity`.
fn effective_gravity(entity: &dyn EntityBase) -> f64 {
    entity.get_living_entity().map_or_else(
        || {
            if entity.get_entity().has_no_gravity() {
                0.0
            } else {
                entity.get_gravity()
            }
        },
        |living| living.get_effective_gravity(entity),
    )
}

/// Vanilla `getAirDrag`.
fn air_drag(entity: &dyn EntityBase) -> f64 {
    entity.get_living_entity().map_or_else(
        || entity.get_air_drag(),
        |living| living.get_air_drag(entity),
    )
}

/// Vanilla `Entity.restituteMovementAfterCollisions`.
///
/// `movement` is what the entity actually moved this step, `effect_block` / `effect_state` the
/// block under its feet (`getOnPosLegacy`). The vertical collision is read from the entity,
/// `vertical_collision_below` says it was a landing.
pub fn restitute_movement_after_collisions(
    entity: &dyn EntityBase,
    effect_block: &'static Block,
    effect_state: &'static BlockState,
    x_collision: bool,
    z_collision: bool,
    still_current: &impl Fn() -> bool,
    movement: Vector3<f64>,
) {
    let base = entity.get_entity();
    let suppressing_bounce = entity.is_suppressing_bounce();
    let mut restitution = if suppressing_bounce {
        0.0
    } else {
        entity_bounciness(entity)
    };
    let current = base.velocity.load();
    let mut after = current;
    if x_collision {
        after.x = -current.x * restitution;
    }
    if z_collision {
        after.z = -current.z * restitution;
    }

    let mut bounced = restitution > 0.0 && (x_collision || z_collision);
    if base.vertical_collision.load(Ordering::Relaxed) {
        let gravity = effective_gravity(entity);
        if base.vertical_collision_below.load(Ordering::Relaxed) {
            restitution = if -current.y > gravity
                && !suppressing_bounce
                && !effect_block.has_tag(&tag::Block::MINECRAFT_SUPPRESSES_BOUNCE)
            {
                restitution.max(block_bounciness(entity, effect_block))
            } else {
                0.0
            };
        }

        let (gravity_compensation, effective_drag) = if restitution > 0.0 {
            bounced = true;
            let portion_with_movement = movement.y / current.y;
            (
                portion_with_movement * gravity,
                (air_drag(entity) - 1.0).mul_add(portion_with_movement, 1.0),
            )
        } else {
            (0.0, 1.0)
        };
        after.y = (gravity_compensation - current.y) * effective_drag * restitution;
    }

    if bounced {
        let world = base.world.load_full();
        let pos = base.get_block_pos_below_that_affects_my_movement();
        world.block_registry.bounce_on(
            &world,
            effect_block,
            effect_state,
            &pos,
            entity,
            base.fall_distance.load(),
        );
        if !still_current() {
            return;
        }
        base.emit_own_game_event(entity, GameEvent::Bounce);
        if !still_current() {
            return;
        }
        if base.uses_vehicle_collisions() {
            base.sync_position.store(true, Ordering::Release);
        }
        base.velocity_dirty.store(true, Ordering::Relaxed);
    }

    // Vanilla `setDeltaMovement` drops a non-finite vector. A piston pushing a bouncy entity
    // without vertical speed into a ceiling divides by zero above.
    if after.y.is_finite() {
        base.velocity.store(after);
    }
}
