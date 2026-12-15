use pumpkin_data::{BlockState, game_event::GameEvent};
use pumpkin_util::math::{
    boundingbox::BoundingBox,
    position::{BlockPos, chunk_section_from_pos},
    vector2::Vector2,
    vector3::Vector3,
};
use pumpkin_world::generation::section_coords::section_to_block;
use std::sync::Arc;

pub use super::vibration::is_occluded as is_vibration_occluded;
use super::{World, entity_islands};
use crate::{block::entities::BlockEntity, entity::EntityBase};

pub struct GameEventContext<'a> {
    pub source_entity: Option<&'a dyn EntityBase>,
    pub affected_state: Option<&'a BlockState>,
    pub(crate) captured_source: Option<Arc<dyn EntityBase>>,
}

impl<'a> GameEventContext<'a> {
    #[must_use]
    pub fn new(
        source_entity: Option<&'a dyn EntityBase>,
        affected_state: Option<&'a BlockState>,
    ) -> Self {
        // A synchronous game-event callback can remove the source before listeners run.
        let captured_source = source_entity.and_then(|source| {
            let entity = source.get_entity();
            entity
                .world
                .load()
                .get_entity_by_uuid(entity.entity_uuid)
                .filter(|found| std::ptr::eq(found.get_entity(), entity))
        });
        Self {
            source_entity,
            affected_state,
            captured_source,
        }
    }

    pub(crate) fn from_source(
        source: Option<&'a Arc<dyn EntityBase>>,
        affected_state: Option<&'a BlockState>,
    ) -> Self {
        Self {
            source_entity: source.map(AsRef::as_ref),
            affected_state,
            captured_source: source.cloned(),
        }
    }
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
