use pumpkin_data::{BlockState, game_event::GameEvent};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::{
    boundingbox::BoundingBox,
    position::{BlockPos, chunk_section_from_pos},
    vector3::Vector3,
};
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::generation::section_coords::section_to_block;
use std::sync::{Arc, Weak, atomic::Ordering};

pub(crate) mod vibration;

use super::{World, entity_islands};
use crate::entity::EntityBase;
pub use vibration::is_occluded as is_vibration_occluded;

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

    fn delivery_by_distance(&self) -> bool {
        false
    }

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
    pub(crate) fn game_event(
        &self,
        source: Option<&dyn EntityBase>,
        event: GameEvent,
        position: Vector3<f64>,
    ) {
        self.emit_game_event_with_context(
            event.name(),
            position,
            &GameEventContext::new(source, None),
        );
    }

    pub(crate) fn block_change_event(
        &self,
        source: Option<&dyn EntityBase>,
        pos: &BlockPos,
        state: &BlockState,
    ) {
        self.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            pos.to_centered_f64(),
            &GameEventContext::new(source, Some(state)),
        );
    }

    // Saved entries remain in the chunk after promotion. Cache only the latest snapshots
    // in a small neighbourhood per thread. A collision simply repeats the lazy lookup.
    fn prepare_event_listeners(&self, pos: Vector2<i32>) -> bool {
        thread_local! {
            static PROMOTED: std::cell::RefCell<[(Weak<ChunkData>, u64); 16]> =
                const { std::cell::RefCell::new([const { (Weak::new(), 0) }; 16]) };
        }
        let slot = ((pos.x & 3) + 4 * (pos.y & 3)) as usize;
        let Some(snapshot) = self.level.read_chunk_sync(&pos, |chunk| {
            let revision = chunk.block_entity_snapshot_revision.load(Ordering::Acquire);
            let seen = PROMOTED.with_borrow(|entries| {
                let (previous, version) = &entries[slot];
                *version == revision && std::ptr::eq(previous.as_ptr(), Arc::as_ptr(chunk))
            });
            (!seen).then(|| (Arc::downgrade(chunk), revision))
        }) else {
            return false;
        };
        if let Some(snapshot) = snapshot {
            // Callbacks can write new NBT or unload the chunk. Only remember the revision
            // we actually inspected, and release all guards before promotion.
            self.migrate_pending_block_entities(pos);
            PROMOTED.with_borrow_mut(|entries| entries[slot] = snapshot);
        }
        true
    }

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
        let mut by_distance = Vec::new();
        for x in section_min.x..=section_max.x {
            for z in section_min.z..=section_max.z {
                let chunk = Vector2::new(x, z);
                if !self.prepare_event_listeners(chunk) {
                    continue;
                }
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
                        if listener.delivery_by_distance() {
                            let distance = listener
                                .listener_position()
                                .squared_distance_to_vec(&position);
                            by_distance.push((distance, entity));
                        } else {
                            listener.handle_game_event(self, event, context, position);
                        }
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
        by_distance.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, entity) in by_distance {
            if let Some(listener) = entity.game_event_listener() {
                listener.handle_game_event(self, event, context, position);
            }
        }
    }

    pub fn emit_game_event(&self, event_key: impl Into<String>, position: Vector3<f64>) {
        self.emit_game_event_with_context(event_key, position, &GameEventContext::new(None, None));
    }

    pub fn emit_game_event_with_context(
        &self,
        event_key: impl Into<String>,
        position: Vector3<f64>,
        context: &GameEventContext<'_>,
    ) {
        let mut event = crate::plugin::api::events::world::generic_game::GenericGameEvent::new(
            event_key.into(),
            position,
        );
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled {
            return;
        }
        if let Some(kind) = pumpkin_data::game_event::GameEvent::from_name(&event.event_key) {
            self.post_game_event(kind, event.position, context);
        }
    }
}
