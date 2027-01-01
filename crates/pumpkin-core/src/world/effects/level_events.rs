//! World events and block destroy stages sent to players (vanilla `levelEvent` / `globalLevelEvent`).

use crate::entity::{EntityBase, player::Player};
use crate::world::World;
use pumpkin_data::world::WorldEvent;
use pumpkin_protocol::java::client::play::{CSetBlockDestroyStage, CWorldEvent};
use pumpkin_util::math::position::BlockPos;

/// How far a world event reaches, in blocks.
const WORLD_EVENT_RANGE: f64 = 64.0;
/// How far from a player a global world event is placed at most, in blocks.
const GLOBAL_EVENT_DISTANCE: f64 = 32.0;

impl World {
    pub fn sync_world_event(&self, world_event: WorldEvent, position: BlockPos, data: i32) {
        self.sync_world_event_from(None, world_event, position, data);
    }

    /// Like [`Self::sync_world_event`], but skips `source`, whose client already played it.
    pub fn sync_world_event_from(
        &self,
        source: Option<&Player>,
        world_event: WorldEvent,
        position: BlockPos,
        data: i32,
    ) {
        let packet = CWorldEvent::new(world_event as i32, position, data, false);
        let origin = position.0.to_f64();
        let range_sq = WORLD_EVENT_RANGE * WORLD_EVENT_RANGE;
        let pad = WORLD_EVENT_RANGE + 1.0;
        let players = self.players.load_full();
        let mut recipients = Vec::new();
        self.entity_index.for_each_player_in_xz(
            &players,
            origin.x - pad,
            origin.x + pad,
            origin.z - pad,
            origin.z + pad,
            |p| {
                if source.is_none_or(|source| source.entity_id() != p.entity_id())
                    && p.get_entity().pos.load().squared_distance_to_vec(&origin) < range_sq
                {
                    recipients.push(p.clone());
                }
            },
        );
        Self::broadcast_java_players(&packet, recipients.iter());
    }

    /// Sends a world event every player hears when `global_sound_events` is on, and a
    /// normal world event otherwise.
    pub fn sync_global_world_event(&self, world_event: WorldEvent, position: BlockPos, data: i32) {
        if !self.level_info.load().game_rules.global_sound_events {
            self.sync_world_event(world_event, position, data);
            return;
        }
        let Some(server) = self.server.upgrade() else {
            return;
        };
        let center = position.to_centered_f64();
        for player in server.get_all_players() {
            let player_pos = player.get_entity().pos.load();
            // Far players get it 32 blocks away in its direction, other dimensions on themselves.
            let sound_pos = if !std::ptr::eq(player.world().as_ref(), self) {
                player_pos
            } else if player_pos.squared_distance_to_vec(&center) < GLOBAL_EVENT_DISTANCE.powi(2) {
                center
            } else {
                player_pos + (center - player_pos).normalize() * GLOBAL_EVENT_DISTANCE
            };
            let packet = CWorldEvent::new(
                world_event as i32,
                BlockPos::floored_v(sound_pos),
                data,
                true,
            );
            Self::broadcast_java_players(&packet, std::iter::once(&player));
        }
    }

    pub fn set_block_destroy_stage(&self, entity_id: i32, location: BlockPos, stage: i8) {
        let chunk_pos = location.chunk_position();
        let packet = CSetBlockDestroyStage::new(entity_id.into(), location, stage);
        self.broadcast_to_chunk(chunk_pos, &packet);
    }
}
