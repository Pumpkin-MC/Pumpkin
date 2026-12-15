use std::sync::Arc;

use pumpkin_data::{BlockDirection, game_event::GameEvent, tag, tag::Taggable};
use pumpkin_util::math::{
    boundingbox::BoundingBox,
    position::{BlockPos, chunk_section_from_pos},
    vector2::Vector2,
    vector3::Vector3,
};
use pumpkin_world::generation::section_coords::section_to_block;

use super::{World, entity_islands};
use crate::{block::entities::BlockEntity, entity::EntityBase};

pub struct GameEventContext<'a> {
    pub source_entity: Option<&'a dyn EntityBase>,
}

pub trait GameEventListener {
    fn listener_position(&self) -> Vector3<f64>;

    fn listener_radius(&self) -> i32;

    fn handle_game_event(
        &self,
        world: &World,
        event: GameEvent,
        context: &GameEventContext<'_>,
        source_position: Vector3<f64>,
    ) -> bool;
}

/// Vanilla `VibrationSystem.getRedstoneStrengthForDistance`.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to [1, 15]"
)]
pub fn redstone_strength_for_distance(distance: f32, listener_radius: i32) -> u8 {
    let power_scale = 15.0 / f64::from(listener_radius);
    let strength = 15 - (power_scale * f64::from(distance)).floor() as i32;
    strength.clamp(1, 15) as u8
}

/// Vanilla `VibrationSystem.Listener.isOccluded`.
///
/// Nudges the centered origin in each cardinal direction by `1.0e-5` and checks
/// whether every ray hits a block in `minecraft:occludes_vibration_signals`.
#[must_use]
pub fn is_vibration_occluded(world: &World, origin: Vector3<f64>, dest: Vector3<f64>) -> bool {
    let from = Vector3::new(
        origin.x.floor() + 0.5,
        origin.y.floor() + 0.5,
        origin.z.floor() + 0.5,
    );
    let to = Vector3::new(
        dest.x.floor() + 0.5,
        dest.y.floor() + 0.5,
        dest.z.floor() + 0.5,
    );

    for direction in BlockDirection::all() {
        let offset = direction.to_offset();
        let nudged = Vector3::new(
            from.x + f64::from(offset.x) * 1.0e-5,
            from.y + f64::from(offset.y) * 1.0e-5,
            from.z + f64::from(offset.z) * 1.0e-5,
        );
        if !ray_hits_occluding_block(world, nudged, to) {
            return false;
        }
    }
    true
}

/// Voxel traversal matching vanilla `BlockGetter.traverseBlocks` for `ClipBlockStateContext`.
fn ray_hits_occluding_block(world: &World, start: Vector3<f64>, end: Vector3<f64>) -> bool {
    let is_occluding = |pos: &BlockPos| {
        world
            .get_block(pos)
            .has_tag(&tag::Block::MINECRAFT_OCCLUDES_VIBRATION_SIGNALS)
    };

    let mut x = start.x.floor() as i32;
    let mut y = start.y.floor() as i32;
    let mut z = start.z.floor() as i32;
    if is_occluding(&BlockPos::new(x, y, z)) {
        return true;
    }

    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let dz = end.z - start.z;
    if dx.abs() < 1.0e-7 && dy.abs() < 1.0e-7 && dz.abs() < 1.0e-7 {
        return false;
    }

    let step_x = if dx > 0.0 {
        1
    } else if dx < 0.0 {
        -1
    } else {
        0
    };
    let step_y = if dy > 0.0 {
        1
    } else if dy < 0.0 {
        -1
    } else {
        0
    };
    let step_z = if dz > 0.0 {
        1
    } else if dz < 0.0 {
        -1
    } else {
        0
    };

    let t_delta_x = if step_x == 0 {
        f64::MAX
    } else {
        f64::from(step_x) / dx
    };
    let t_delta_y = if step_y == 0 {
        f64::MAX
    } else {
        f64::from(step_y) / dy
    };
    let t_delta_z = if step_z == 0 {
        f64::MAX
    } else {
        f64::from(step_z) / dz
    };

    let frac = |v: f64| v - v.floor();
    let mut t_max_x = t_delta_x
        * if step_x > 0 {
            1.0 - frac(start.x)
        } else {
            frac(start.x)
        };
    let mut t_max_y = t_delta_y
        * if step_y > 0 {
            1.0 - frac(start.y)
        } else {
            frac(start.y)
        };
    let mut t_max_z = t_delta_z
        * if step_z > 0 {
            1.0 - frac(start.z)
        } else {
            frac(start.z)
        };

    while t_max_x <= 1.0 || t_max_y <= 1.0 || t_max_z <= 1.0 {
        if t_max_x < t_max_y {
            if t_max_x < t_max_z {
                x += step_x;
                t_max_x += t_delta_x;
            } else {
                z += step_z;
                t_max_z += t_delta_z;
            }
        } else if t_max_y < t_max_z {
            y += step_y;
            t_max_y += t_delta_y;
        } else {
            z += step_z;
            t_max_z += t_delta_z;
        }
        if is_occluding(&BlockPos::new(x, y, z)) {
            return true;
        }
    }
    false
}

fn notified_sections(center: BlockPos, radius: i32) -> (Vector3<i32>, Vector3<i32>) {
    (
        chunk_section_from_pos(&center.offset(Vector3::new(-radius, -radius, -radius))),
        chunk_section_from_pos(&center.offset(Vector3::new(radius, radius, radius))),
    )
}

/// The chunk sections whose listeners an event at `position` can notify.
#[must_use]
pub fn notified_area(position: Vector3<f64>, radius: i32) -> BoundingBox {
    let (section_min, section_max) = notified_sections(BlockPos::floored_v(position), radius);
    let block_min = |section: i32| f64::from(section_to_block(section));
    BoundingBox::new(
        Vector3::new(
            block_min(section_min.x),
            block_min(section_min.y),
            block_min(section_min.z),
        ),
        Vector3::new(
            block_min(section_max.x + 1),
            block_min(section_max.y + 1),
            block_min(section_max.z + 1),
        ),
    )
}

impl World {
    pub(super) fn post_game_event(
        &self,
        event: GameEvent,
        position: Vector3<f64>,
        context: &GameEventContext<'_>,
    ) {
        let radius = event.notification_radius();
        let center = BlockPos::floored_v(position);
        let (section_min, section_max) = notified_sections(center, radius);
        let area = notified_area(position, radius);
        for x in section_min.x..=section_max.x {
            for z in section_min.z..=section_max.z {
                let chunk = pumpkin_util::math::vector2::Vector2::new(x, z);
                if !self.level.is_chunk_loaded(&chunk) {
                    continue;
                }
                self.migrate_pending_block_entities(chunk);
                let listeners: Vec<_> =
                    self.block_entities
                        .get(&chunk)
                        .map_or_else(Vec::new, |entities| {
                            entities
                                .values()
                                .filter(|entity| entity.game_event_listener().is_some())
                                .cloned()
                                .collect()
                        });
                for entity in listeners {
                    let Some(listener) = entity.game_event_listener() else {
                        continue;
                    };
                    let block = BlockPos::floored_v(listener.listener_position());
                    let section = chunk_section_from_pos(&block);
                    if section.y >= section_min.y
                        && section.y <= section_max.y
                        && block.squared_distance(&center) <= listener.listener_radius().pow(2)
                    {
                        listener.handle_game_event(self, event, context, position);
                    }
                }
            }
        }
        for entity in self.entity_index.listeners(self.entities.load_full(), area) {
            let Some(mob) = entity.get_mob() else {
                continue;
            };
            if !self
                .level
                .is_chunk_loaded(&entity.get_entity().chunk_pos.load())
            {
                continue;
            }
            mob.for_each_game_event_listener(&mut |listener| {
                let listener_block = BlockPos::floored_v(listener.listener_position());
                let section = chunk_section_from_pos(&listener_block);
                let listener_radius = listener.listener_radius();
                if section.x < section_min.x
                    || section.y < section_min.y
                    || section.z < section_min.z
                    || section.x > section_max.x
                    || section.y > section_max.y
                    || section.z > section_max.z
                    || listener_block.squared_distance(&center) > listener_radius * listener_radius
                {
                    return;
                }
                entity_islands::check_reached(entity.get_entity().entity_id);
                listener.handle_game_event(self, event, context, position);
            });
        }

        // Dispatch to block-entity listeners (e.g. sculk sensors) in the notified chunk sections.
        let mut block_listeners: Vec<Arc<dyn BlockEntity>> = Vec::new();
        for cx in section_min.x..=section_max.x {
            for cz in section_min.z..=section_max.z {
                if let Some(chunk_entities) = self.block_entities.get(&Vector2::new(cx, cz)) {
                    for be in chunk_entities.values() {
                        let section = chunk_section_from_pos(&be.get_position());
                        if section.y >= section_min.y && section.y <= section_max.y {
                            block_listeners.push(be.clone());
                        }
                    }
                }
            }
        }
        for be in block_listeners {
            be.handle_game_event(self, event, context, position);
        }
    }
}
