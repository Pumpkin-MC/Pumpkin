//! World events and block destroy stages sent to players (vanilla `levelEvent` / `globalLevelEvent`).

use crate::entity::{EntityBase, player::Player};
use crate::net::java::chunk_data::anti_xray::AntiXraySettings;
use crate::world::World;
use pumpkin_data::{Block, BlockStateId, world::WorldEvent};
use pumpkin_protocol::java::client::play::{CSetBlockDestroyStage, CWorldEvent};
use pumpkin_util::math::position::BlockPos;
use std::sync::Arc;

/// How far a world event reaches, in blocks.
const WORLD_EVENT_RANGE: f64 = 64.0;
/// How far from a player a global world event is placed at most, in blocks.
const GLOBAL_EVENT_DISTANCE: f64 = 32.0;

impl World {
    pub fn sync_world_event(&self, world_event: WorldEvent, position: BlockPos, data: i32) {
        self.sync_world_event_from(None, world_event, position, data);
    }

    pub(in crate::world) fn hidden_world_event(
        &self,
        event: WorldEvent,
        position: BlockPos,
        data: i32,
    ) -> Option<Arc<AntiXraySettings>> {
        let id = match event {
            WorldEvent::ParticlesMobblockSpawn => Block::SPAWNER.default_state.id,
            WorldEvent::ParticlesDestroyBlock | WorldEvent::ParticlesAndSoundDestroyBlock => {
                BlockStateId::new(u16::try_from(data).ok()?)?
            }
            WorldEvent::ParticlesTrialSpawnerDetectPlayer
            | WorldEvent::ParticlesTrialSpawnerDetectPlayerOminous => {
                Block::TRIAL_SPAWNER.default_state.id
            }
            _ => return None,
        };
        let settings = self.anti_xray.load();
        let rules = settings.rules.as_ref()?;
        if !rules.protects(position, id) {
            return None;
        }
        // Break effects carry the previous state. Only spawner effects need to distinguish
        // the live block from a minecart using the same event.
        if let Some((current, faces)) = self.exposed_faces(rules, position, false)
            && (faces.open != 0 || (event == WorldEvent::ParticlesMobblockSpawn && current != id))
        {
            return None;
        }
        Some(arc_swap::Guard::into_inner(settings))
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
        let players = self.players.load();
        if players.is_empty() {
            return;
        }
        let recipients = players.iter().filter(|p| {
            source.is_none_or(|source| source.entity_id() != p.entity_id())
                && p.get_entity().pos.load().squared_distance_to_vec(&origin)
                    < WORLD_EVENT_RANGE * WORLD_EVENT_RANGE
        });
        let Some(settings) = self.hidden_world_event(world_event, position, data) else {
            Self::broadcast_java_players(&packet, recipients);
            return;
        };
        if settings.config.use_permission {
            Self::broadcast_java_clients(
                &packet,
                recipients.filter_map(|player| {
                    let client = player.client.java()?;
                    self.anti_xray_bypass(&settings, client).then_some(client)
                }),
            );
        }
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
