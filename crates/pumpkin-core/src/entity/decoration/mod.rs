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

use crate::world::World;
use pumpkin_data::BlockDirection;
use pumpkin_data::block_properties::Axis;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use std::sync::atomic::{AtomicU8, Ordering};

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

/// Vanilla `BlockAttachedEntity`: support is checked once `ticksSinceLastCheck` passes this.
const CHECK_INTERVAL: u8 = 100;

/// Depth of a painting or item frame's box against the wall.
const HANGING_DEPTH: f64 = 0.0625;

/// The farthest a hanging entity's box reaches from its position: half of a 4x4 painting.
const MAX_HANGING_HALF_EXTENT: f64 = 2.0;

/// Vanilla `BlockAttachedEntity.tick`, which checks the counter before incrementing it.
fn support_check_due(ticks_since_last_check: &AtomicU8) -> bool {
    if ticks_since_last_check.fetch_add(1, Ordering::Relaxed) < CHECK_INTERVAL {
        return false;
    }
    ticks_since_last_check.store(0, Ordering::Relaxed);
    true
}

/// Vanilla `AABB.ofSize` for a painting or item frame of `width` by `height` centered on `center`.
fn hanging_bounding_box(
    center: Vector3<f64>,
    facing: BlockDirection,
    width: f64,
    height: f64,
) -> BoundingBox {
    let size = match facing.to_axis() {
        Axis::X => Vector3::new(HANGING_DEPTH, height, width),
        Axis::Y => Vector3::new(width, HANGING_DEPTH, height),
        Axis::Z => Vector3::new(width, height, HANGING_DEPTH),
    };
    let half = size * 0.5;
    BoundingBox::new(center - half, center + half)
}

/// The vanilla box and facing of a painting or item frame (vanilla `HangingEntity`).
fn hanging_box_of(entity: &dyn EntityBase) -> Option<(BoundingBox, BlockDirection)> {
    let entity = entity.cast_any();
    if let Some(painting) = entity.downcast_ref::<painting::PaintingEntity>() {
        return Some((painting.bounding_box(), painting.facing()));
    }
    entity
        .downcast_ref::<item_frame::ItemFrameEntity>()
        .map(|frame| (frame.bounding_box(), frame.get_facing()))
}

/// Vanilla `HangingEntity.canCoexist`: no other painting or item frame overlapping `pop_box`
/// faces the same way or, unless `allow_same_type`, has the same type.
fn hanging_can_coexist(
    entity: &super::Entity,
    facing: BlockDirection,
    pop_box: &BoundingBox,
    allow_same_type: bool,
) -> bool {
    // Hanging entities keep a smaller box than vanilla's, so search around it and test the real one.
    let search = pop_box.expand_all(MAX_HANGING_HALF_EXTENT);
    entity
        .world
        .load()
        .get_entities_at_box(&search)
        .iter()
        .all(|other| {
            let other_entity = other.get_entity();
            if other_entity.entity_id == entity.entity_id || other_entity.is_removed() {
                return true;
            }
            let Some((other_box, other_facing)) = hanging_box_of(other.as_ref()) else {
                return true;
            };
            let conflicts = other_facing == facing
                || (!allow_same_type && other_entity.entity_type == entity.entity_type);
            !conflicts || !other_box.intersects(pop_box)
        })
}

/// Whether every chunk under `bounding_box` is loaded, since unloaded blocks read as air.
fn chunks_loaded_under(world: &World, bounding_box: &BoundingBox) -> bool {
    let min = bounding_box.min_block_pos();
    let max = bounding_box.max_block_pos();
    world.has_chunks_at(min.0.x, min.0.z, max.0.x, max.0.z)
}

#[cfg(test)]
mod tests {
    use super::{CHECK_INTERVAL, hanging_block, hanging_position};
    use crate::entity::ai::test_support::server;
    use crate::entity::decoration::item_frame::ItemFrameEntity;
    use crate::entity::decoration::painting::PaintingEntity;
    use crate::entity::{Entity, EntityBase};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::{Block, BlockDirection};
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::world::BlockFlags;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hanging_entities_break_once_their_wall_is_gone()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.level.loaded_chunks.insert(
            pumpkin_util::math::vector2::Vector2::new(0, 0),
            ChunkData::empty_sync(0, 0),
        );

        let facing = BlockDirection::South;
        let walls = [2, 5, 8].map(|x| BlockPos::new(x, 64, 2));
        for wall in walls {
            world.set_block_state(&wall, Block::STONE.default_state.id, BlockFlags::NOTIFY_ALL);
        }
        let hang = |wall: BlockPos, entity_type| {
            let entity = Entity::new(
                world.clone(),
                hanging_position(wall.offset(facing.to_offset()), facing, 1, 1),
                entity_type,
            );
            entity
                .data
                .store(i32::from(facing.to_index()), Ordering::Relaxed);
            entity
        };
        let painting = Arc::new(PaintingEntity::new(hang(walls[0], &EntityType::PAINTING)));
        let frame = Arc::new(ItemFrameEntity::new(hang(
            walls[1],
            &EntityType::ITEM_FRAME,
        )));
        let fixed_frame = Arc::new(ItemFrameEntity::new(hang(
            walls[2],
            &EntityType::ITEM_FRAME,
        )));
        fixed_frame.set_fixed(true);
        let hanging: [Arc<dyn EntityBase>; 3] = [painting, frame, fixed_frame];
        for entity in &hanging {
            assert!(world.spawn_entity(entity.clone()));
        }
        let items = || {
            world
                .entities
                .load()
                .iter()
                .filter(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
                .count()
        };
        let run_checks = || {
            for _ in 0..=CHECK_INTERVAL {
                for entity in &hanging {
                    if !entity.get_entity().is_removed() {
                        entity.tick(entity.as_ref(), &server);
                    }
                }
            }
        };

        run_checks();
        assert!(
            hanging
                .iter()
                .all(|entity| !entity.get_entity().is_removed())
        );

        for wall in walls {
            world.set_block_state(&wall, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        }
        let items_before = items();
        run_checks();
        let removed = hanging
            .each_ref()
            .map(|entity| entity.get_entity().is_removed());
        assert_eq!(removed, [true, true, false], "painting, frame, fixed frame");
        assert_eq!(items() - items_before, 2);

        server.shutdown().await;
        Ok(())
    }
}
