pub mod armor_stand;
pub mod cushion;
pub mod display;
pub mod end_crystal;
pub mod item_frame;
pub mod leash_knot;
pub mod mannequin;
pub mod painting;

fn attachment_ignores_explosion(
    explosion: &crate::world::Explosion<'_>,
    world: &crate::world::World,
) -> bool {
    explosion
        .source()
        .is_some_and(|source| source.get_entity().is_in_water())
        || !explosion.should_affect_blocklike_entities(world)
}

use super::EntityBase;
use crate::world::game_event::GameEventContext;
use pumpkin_data::game_event::GameEvent;
use std::sync::{Arc, OnceLock};

pub(crate) struct LastDamage {
    pub(crate) cause: Option<Arc<dyn EntityBase>>,
    pub(crate) time: i64,
}

fn mob_damage_blocked(entity: &super::Entity, cause: Option<&dyn EntityBase>) -> bool {
    cause.is_some_and(|entity| entity.get_mob().is_some())
        && !entity
            .world
            .load()
            .level_info
            .load()
            .game_rules
            .mob_griefing
}

fn kill_with_damage(
    source: &dyn EntityBase,
    damage: &OnceLock<LastDamage>,
    cause: Option<&dyn EntityBase>,
) -> bool {
    let entity = source.get_entity();
    let world = entity.world.load_full();
    let context = GameEventContext::new(Some(source), None);
    // The victim is already the event source. A strong self-reference would keep it alive.
    let cause = cause.filter(|other| !std::ptr::eq(other.get_entity(), entity));
    let cause = GameEventContext::new(cause, None).captured_source;
    if entity.is_removed()
        || damage
            .set(LastDamage {
                cause,
                time: world.get_world_age(),
            })
            .is_err()
    {
        return false;
    }
    if !world.discard_entity(source) {
        return false;
    }
    world.emit_game_event_with_context(GameEvent::EntityDie.name(), entity.pos.load(), &context);
    true
}

use pumpkin_data::BlockDirection;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

/// Vanilla `HangingEntity`: half a pixel short of the block's center, against the wall.
const SHIFT_TO_BLOCK_WALL: f64 = 0.46875;

/// The offset of a hanging entity's position from the center of the block it hangs in
/// (vanilla `calculateBoundingBox`). A painting with an even width or height is shifted
/// half a block to its left or up; an item frame is one block in size.
fn hanging_offset(facing: BlockDirection, width: u32, height: u32) -> Vector3<f64> {
    let wall = facing.to_offset().to_f64() * -SHIFT_TO_BLOCK_WALL;
    let horizontal = if width.is_multiple_of(2) { 0.5 } else { 0.0 };
    let vertical = if height.is_multiple_of(2) { 0.5 } else { 0.0 };
    let left = if horizontal == 0.0 {
        Vector3::new(0.0, 0.0, 0.0)
    } else {
        facing.rotate_counter_clockwise().to_offset().to_f64() * horizontal
    };
    wall + left + Vector3::new(0.0, vertical, 0.0)
}

/// The position of a hanging entity that hangs in `block`, facing `facing`.
#[must_use]
pub fn hanging_position(
    block: BlockPos,
    facing: BlockDirection,
    width: u32,
    height: u32,
) -> Vector3<f64> {
    block.0.to_f64() + Vector3::new(0.5, 0.5, 0.5) + hanging_offset(facing, width, height)
}

/// The block a hanging entity at `position` hangs in (vanilla `HangingEntity.pos`), the
/// inverse of [`hanging_position`].
#[must_use]
pub fn hanging_block(
    position: Vector3<f64>,
    facing: BlockDirection,
    width: u32,
    height: u32,
) -> BlockPos {
    BlockPos::floored_v(position - hanging_offset(facing, width, height))
}

#[cfg(test)]
mod tests {
    use super::{hanging_block, hanging_position};
    use pumpkin_data::BlockDirection;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector3::Vector3;

    #[test]
    fn hanging_block_inverts_hanging_position() {
        let block = BlockPos(Vector3::new(10, 64, -20));
        for facing in [
            BlockDirection::North,
            BlockDirection::South,
            BlockDirection::West,
            BlockDirection::East,
        ] {
            for width in 1..=4 {
                for height in 1..=4 {
                    let position = hanging_position(block, facing, width, height);
                    assert_eq!(
                        hanging_block(position, facing, width, height),
                        block,
                        "{facing:?} {width}x{height}"
                    );
                }
            }
        }
        for facing in [BlockDirection::Up, BlockDirection::Down] {
            let position = hanging_position(block, facing, 1, 1);
            assert_eq!(hanging_block(position, facing, 1, 1), block);
        }
    }

    /// Vanilla: a 2x2 painting facing north sits half a block left and up of its block.
    #[test]
    fn even_sized_painting_sits_off_its_block_center() {
        let block = BlockPos(Vector3::new(10, 64, 19));
        let position = hanging_position(block, BlockDirection::North, 2, 2);
        assert_eq!(position.x, 10.0);
        assert_eq!(position.y, 65.0);
        assert!((position.z - 19.96875).abs() < 1e-9);
        // The client's `BlockPos.containing` of that position would be a different block,
        // which is why the block itself is sent.
        assert_ne!(BlockPos::floored_v(position), block);
    }
}
