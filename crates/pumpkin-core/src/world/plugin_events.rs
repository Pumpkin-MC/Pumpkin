//! Plugin event helpers on `World`.

use crate::plugin::api::events::{Cancellable, Payload};
use crate::world::World;
use pumpkin_data::Block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;

impl World {
    /// Fires the event built by `event`, or returns `None` without building it when no plugin listens.
    pub fn plugin_event<E: Payload + 'static>(&self, event: impl FnOnce() -> E) -> Option<E> {
        let server = self.server.upgrade()?;
        if !server.plugin_manager.has_handlers::<E>() {
            return None;
        }
        Some(server.plugin_manager.fire_blocking(&server, event()))
    }

    /// Whether a plugin cancelled the event, see [`Self::plugin_event`].
    pub fn cancelled_by_plugin<E: Payload + Cancellable + 'static>(
        &self,
        event: impl FnOnce() -> E,
    ) -> bool {
        self.plugin_event(event)
            .is_some_and(|event| event.cancelled())
    }

    pub fn populate_chunk(&self, chunk_pos: Vector2<i32>) {
        let populate_event =
            crate::plugin::api::events::world::chunk_populate::ChunkPopulateEvent::new(chunk_pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, populate_event);
        }
    }

    pub fn unload_chunk(&self, chunk_pos: Vector2<i32>) {
        let unload_event =
            crate::plugin::api::events::world::chunk_unload::ChunkUnloadEvent::new(chunk_pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, unload_event);
        }
    }

    pub fn load_entities(&self, chunk_pos: Vector2<i32>, entity_count: usize) {
        let load_event = crate::plugin::api::events::world::entities_load::EntitiesLoadEvent::new(
            chunk_pos,
            entity_count,
        );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, load_event);
        }
    }

    pub fn unload_entities(&self, chunk_pos: Vector2<i32>, entity_count: usize) {
        let unload_event =
            crate::plugin::api::events::world::entities_unload::EntitiesUnloadEvent::new(
                chunk_pos,
                entity_count,
            );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, unload_event);
        }
    }

    pub fn skip_time(&self, skip_amount: i64) {
        let time_event =
            crate::plugin::api::events::world::time_skip::TimeSkipEvent::new(skip_amount);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, time_event);
        }
    }

    pub fn trigger_raid(&self, pos: BlockPos) {
        let raid_event = crate::plugin::api::events::raid::raid_trigger::RaidTriggerEvent::new(pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, raid_event);
        }
    }

    pub fn spawn_raid_wave(&self, wave: u32, pos: BlockPos) {
        let wave_event =
            crate::plugin::api::events::raid::raid_spawn_wave::RaidSpawnWaveEvent::new(wave, pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, wave_event);
        }
    }

    pub fn finish_raid(&self, victory: bool) {
        let raid_event =
            crate::plugin::api::events::raid::raid_finish::RaidFinishEvent::new(victory);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, raid_event);
        }
    }

    pub fn stop_raid(&self, reason: String) {
        let raid_event = crate::plugin::api::events::raid::raid_stop::RaidStopEvent::new(reason);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, raid_event);
        }
    }

    pub fn async_structure_generate(
        &self,
        world_name: String,
        structure_name: String,
        pos: BlockPos,
    ) {
        let event = crate::plugin::api::events::world::async_structure_generate::AsyncStructureGenerateEvent::new(
            world_name,
            structure_name,
            pos,
        );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    pub fn async_structure_spawn(&self, world_name: String, structure_name: String, pos: BlockPos) {
        let event =
            crate::plugin::api::events::world::async_structure_spawn::AsyncStructureSpawnEvent::new(
                world_name,
                structure_name,
                pos,
            );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    /// Fires `event` and returns it, or `None` if it was cancelled, `block` is not at `position`,
    /// or a handler changed the state there.
    pub fn fire_block_event<E>(&self, position: &BlockPos, block: &Block, mut event: E) -> Option<E>
    where
        E: crate::plugin::api::events::Payload + crate::plugin::api::events::Cancellable + 'static,
    {
        // TODO: skip the state reads when no handler listens; this runs on every fluid spread.
        let state_id = self.get_block_state_id(position);
        if Block::from_state_id(state_id) != block {
            return None;
        }
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        (!event.cancelled() && self.get_block_state_id(position) == state_id).then_some(event)
    }
}
