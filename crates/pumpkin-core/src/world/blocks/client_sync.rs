//! Collects block changes and sends them to the players who watch the chunk.
//!
//! Vanilla `ChunkHolder.broadcastChanges`.

use crate::entity::player::Player;
use crate::net::ClientPlatform;
use crate::world::World;
use pumpkin_data::{BlockState, BlockStateId};
use pumpkin_protocol::bedrock::client::CUpdateBlock;
use pumpkin_protocol::bedrock::client::block_actor_data::CBlockActorData;
use pumpkin_protocol::java::client::play::{CBlockUpdate, CMultiBlockUpdate};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::{BlockPos, chunk_section_from_pos};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::palette::bedrock_water_state;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl World {
    pub(in crate::world) fn send_block_updated(
        &self,
        position: &BlockPos,
        old_state: BlockStateId,
        new_state: BlockStateId,
    ) {
        self.register_block_change(*position, new_state);
        // Extracted collision lists are canonical VoxelShape.toAabbs() geometry.
        if old_state.to_state().collision_shapes == new_state.to_state().collision_shapes {
            return;
        }
        let ticking = {
            let active = self
                .active_chunks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.contains(&position.chunk_position())
        };
        if !ticking {
            return;
        }
        let sequence = self
            .navigation_change_sequence
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        let reach = self.current_navigation_path_reach();
        if reach == 0 {
            return;
        }
        let reach_f = f64::from(reach);
        let origin = position.0.to_f64();
        let area =
            BoundingBox::new(origin, origin + Vector3::new(1.0, 1.0, 1.0)).expand_all(reach_f);
        for entity in self.entity_index.query(&self.entities, area) {
            if let Some(mob) = entity.get_mob() {
                mob.get_mob_entity()
                    .on_navigation_block_changed(*position, self.uuid, sequence);
            }
        }
    }

    pub fn register_block_change(&self, position: BlockPos, block_state_id: BlockStateId) {
        self.unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(position, block_state_id);
    }

    /// Queues block state changes for broadcast to nearby players.
    ///
    /// Call [`flush_block_updates`](Self::flush_block_updates) afterward to send the packets.
    pub fn queue_block_updates(&self, changes: &[(BlockPos, BlockStateId)]) {
        let mut guard = self
            .unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (pos, state_id) in changes {
            guard.insert(*pos, *state_id);
        }
    }

    /// Sends the queued block changes, one packet per chunk section.
    pub fn flush_block_updates(&self) {
        let mut changes = std::mem::take(
            &mut *self
                .block_change_buffer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        changes.extend(
            self.unsent_block_changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .drain(),
        );
        let players = self.players.load();
        if !changes.is_empty() && !players.is_empty() {
            self.send_block_changes(&players, &mut changes);
        }
        changes.clear();
        *self
            .block_change_buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = changes;
    }

    pub(in crate::world) fn send_block_updates(
        &self,
        mut updates: impl AsMut<[(BlockPos, BlockStateId)]>,
    ) {
        let changes = updates.as_mut();
        let players = self.players.load();
        if !changes.is_empty() && !players.is_empty() {
            self.send_block_changes(&players, changes);
        }
    }

    fn send_block_changes(
        &self,
        players: &[Arc<Player>],
        changes: &mut [(BlockPos, BlockStateId)],
    ) {
        let section_key = |(pos, _): &(BlockPos, BlockStateId)| {
            let section = chunk_section_from_pos(pos);
            (section.x, section.z, section.y)
        };
        changes.sort_unstable_by_key(section_key);
        let has_bedrock = players
            .iter()
            .any(|player| matches!(player.client.as_ref(), ClientPlatform::Bedrock(_)));

        // TODO: only send packet to players who have the chunks loaded
        // TODO: Send light updates to update the wire directly next to a broken block
        for updates in changes.chunk_by(|a, b| section_key(a) == section_key(b)) {
            let section = chunk_section_from_pos(&updates[0].0);
            let chunk_pos = Vector2::new(section.x, section.z);

            if let [(block_pos, block_state_id)] = updates {
                self.broadcast_to_chunk_editioned(
                    chunk_pos,
                    &CBlockUpdate::new(*block_pos, i32::from(block_state_id.as_u16()).into()),
                    &CUpdateBlock::new(*block_pos, BlockState::to_be_network_id(*block_state_id)),
                );
            } else {
                let mut watchers = Vec::new();
                self.for_each_chunk_watcher(chunk_pos, |p| watchers.push(p.clone()));
                Self::broadcast_java_players(&CMultiBlockUpdate::new(updates), watchers.iter());
                if has_bedrock {
                    for player in &watchers {
                        if let ClientPlatform::Bedrock(client) = player.client.as_ref() {
                            for (block_pos, block_state_id) in updates {
                                let packet = CUpdateBlock::new(
                                    *block_pos,
                                    BlockState::to_be_network_id(*block_state_id),
                                );
                                if let Ok(data) = client.serialize_packet(&packet) {
                                    client.try_enqueue_packet(data);
                                }
                            }
                        }
                    }
                }
            }

            // Vanilla `broadcastBlockEntityIfNeeded`: only states with a block entity.
            for (block_pos, block_state_id) in updates {
                if !block_state_id.to_block().has_block_entity() {
                    continue;
                }
                let Some(block_entity) = self.get_block_entity(block_pos) else {
                    continue;
                };
                if !self.publish_dirty_block_entity(&block_entity) {
                    continue;
                }
                self.broadcast_block_entity_update(chunk_pos, *block_pos, block_entity.as_ref());
                if has_bedrock
                    && let Some(data) = block_entity.bedrock_block_actor_data(*block_state_id)
                {
                    self.broadcast_to_chunk_bedrock(
                        chunk_pos,
                        &CBlockActorData::new(*block_pos, data),
                    );
                }
            }

            if has_bedrock {
                self.for_each_chunk_watcher(chunk_pos, |player| {
                    if let ClientPlatform::Bedrock(client) = player.client.as_ref() {
                        for (block_pos, block_state_id) in updates {
                            let packet = CUpdateBlock::with_layer(
                                *block_pos,
                                BlockState::to_be_network_id(bedrock_water_state(*block_state_id)),
                                1,
                            );
                            if let Ok(data) = client.serialize_packet(&packet) {
                                client.try_enqueue_packet(data);
                            }
                        }
                    }
                });
            }
        }
    }
}
