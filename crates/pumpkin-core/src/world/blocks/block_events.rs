//! Synced block events, such as chest lids and note blocks.
//!
//! Vanilla `BlockEventData` and `ServerLevel.runBlockEvents`.

use crate::block::BlockEvent;
use crate::entity::EntityBase;
use crate::world::chunks::active_chunks::TickingChunks;
use crate::world::{World, tick};
use pumpkin_data::Block;
use pumpkin_protocol::bedrock::client::block_event::CBlockEvent as CBedrockBlockEvent;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::CBlockEvent;
use pumpkin_util::math::position::BlockPos;
use rustc_hash::FxHashSet;
use std::sync::Arc;

/// Vanilla `ServerLevel.runBlockEvents` broadcast range.
const BLOCK_EVENT_RANGE: f64 = 64.0;

impl World {
    /// Returns whether this region is processing the level tick, including block events.
    #[must_use]
    pub fn is_handling_tick(&self) -> bool {
        tick::ChunkTickScope::is_active(self)
    }

    pub fn add_synced_block_event(&self, pos: BlockPos, block: &Block, r#type: u8, data: u8) {
        self.synced_block_event_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(BlockEvent {
                pos,
                block: block.id,
                r#type,
                data,
            });
    }

    /// Runs pending events when the caller already has access to the whole world.
    pub fn flush_synced_block_events(self: &Arc<Self>) {
        let active = self.ticking_chunks(&pumpkin_world::region::DeferredRegions::default());
        let waiting = FxHashSet::default();
        loop {
            let events = self.ready_block_events(&active, &waiting);
            if events.is_empty() {
                break;
            }
            self.apply_block_events(events);
        }
    }

    pub(in crate::world) fn ready_block_events(
        &self,
        active: &TickingChunks,
        waiting: &FxHashSet<BlockEvent>,
    ) -> Vec<BlockEvent> {
        let mut events: Vec<_> = self
            .synced_block_event_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .filter(|event| {
                let chunk = event.pos.chunk_position();
                active.includes(chunk)
                    && active.area.in_block_ticking_range(chunk)
                    && !waiting.contains(event)
            })
            .collect();
        events.retain(|event| self.level.is_chunk_loaded(&event.pos.chunk_position()));
        events
    }

    pub(in crate::world) fn apply_block_events(self: &Arc<Self>, events: Vec<BlockEvent>) {
        let _scope = tick::ChunkTickScope::enter(self, FxHashSet::default());
        for event in events {
            let chunk_pos = event.pos.chunk_position();
            // Leave each event in the set until its turn. An earlier handler can
            // cancel it or queue a duplicate, and can enqueue itself again.
            if !self.level.is_chunk_loaded(&chunk_pos)
                || !self
                    .synced_block_event_queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&event)
            {
                continue;
            }
            // A busy region may have missed the pre-event flush. Only take the
            // change for this event now that we own its chunk.
            let pending = self
                .unsent_block_changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&event.pos);
            if let Some(state) = pending {
                self.send_block_updates([(event.pos, state)]);
            }
            let block = self.get_block(&event.pos);
            if block.id != event.block
                || !self.block_registry.on_synced_block_event(
                    block,
                    self,
                    &event.pos,
                    event.r#type,
                    event.data,
                )
            {
                continue;
            }
            // Vanilla sends it to players within 64 blocks of the block corner, not to every
            // chunk viewer.
            let origin = event.pos.0.to_f64();
            let range_sq = BLOCK_EVENT_RANGE * BLOCK_EVENT_RANGE;
            let pad = BLOCK_EVENT_RANGE + 1.0;
            let players = self.players.load_full();
            let mut recipients = Vec::new();
            self.entity_index.for_each_player_in_xz(
                &players,
                origin.x - pad,
                origin.x + pad,
                origin.z - pad,
                origin.z + pad,
                |player| {
                    if player
                        .get_entity()
                        .pos
                        .load()
                        .squared_distance_to_vec(&origin)
                        < range_sq
                    {
                        recipients.push(player.clone());
                    }
                },
            );
            Self::broadcast_editioned_to(
                &CBlockEvent::new(
                    event.pos,
                    event.r#type,
                    event.data,
                    VarInt(event.block.as_u16() as i32),
                ),
                &CBedrockBlockEvent {
                    block_position: event.pos,
                    event_type: event.r#type.into(),
                    event_value: event.data.into(),
                },
                recipients.iter(),
            );
        }
    }
}
