//! A viewer who missed a move needs an absolute position before the next delta.
//! Corrections belong to the pairing so they expire on reconnect.

use super::{
    BatchRecipients, Bytes, CEntityPositionSync, CHeadRot, CURRENT_MC_VERSION, ClientPacket,
    JavaClient, OnceCell, Ordering, PoisonError, Relaxed, TrackedEntity, TrackingViewer, Vector3,
    Viewers, World,
};
use crate::net::java::Enqueued;
use pumpkin_protocol::bedrock::client::CMovePlayer;
use tokio::sync::oneshot::{Receiver, error::TryRecvError};

pub(super) const DEFER_AT: usize = 64 * 1024;
const RESUME_AT: usize = 16 * 1024;

pub(super) enum PositionCorrection {
    Deferred,
    Writing { result: Receiver<bool>, moved: bool },
    Cancelled,
}

impl PositionCorrection {
    // The writer must confirm the correction before another move makes it stale.
    fn delivered(&mut self) -> bool {
        let Self::Writing { result, moved } = self else {
            return false;
        };
        let sent = match result.try_recv() {
            Err(TryRecvError::Empty) => return false,
            outcome => matches!(outcome, Ok(true)),
        };
        if sent && !*moved {
            return true;
        }
        *self = if *moved {
            Self::Deferred
        } else {
            Self::Cancelled
        };
        false
    }

    fn needs_correction(&mut self) -> bool {
        if self.delivered() {
            return false;
        }
        self.missed_move();
        true
    }

    fn missed_move(&mut self) {
        if let Self::Writing { moved, .. } = self {
            *moved = true;
        } else {
            *self = Self::Deferred;
        }
    }
}

impl TrackedEntity {
    fn player_position_packet(&self) -> Option<Bytes> {
        let entity = self.entity.get_entity();
        let packet = CEntityPositionSync::new(
            self.entity_id.into(),
            entity.pos.load(),
            Vector3::default(),
            entity.yaw.load(),
            entity.pitch.load(),
            entity.head_yaw.load(),
            entity.on_ground.load(Relaxed),
        );
        JavaClient::encode_packet(&packet).ok()
    }

    pub(crate) fn send_bedrock_position_sync(
        &self,
        player: &super::Player,
        world: &World,
        on_ground: bool,
    ) {
        if self.has_bedrock_watchers() {
            // Bedrock ignores head yaw on teleport. A normal move restores it.
            for mode in [CMovePlayer::MODE_TELEPORT, CMovePlayer::MODE_NORMAL] {
                self.send_to_tracking_players_bedrock(
                    &player.bedrock_move_packet(mode, on_ground, 0),
                    world,
                );
            }
        }
    }

    pub(crate) fn send_player_move(
        &self,
        world: &World,
        movement: &impl ClientPacket,
        head: Option<&CHeadRot>,
    ) {
        if let Ok(body) = JavaClient::encode_packet(movement) {
            let head = head.and_then(|packet| JavaClient::encode_packet(packet).ok());
            self.send_encoded_player_move(world, None, &body, head.as_ref());
        }
    }

    pub(super) fn send_encoded_player_move(
        &self,
        world: &World,
        move_seq: Option<u64>,
        body: &Bytes,
        head: Option<&Bytes>,
    ) {
        let mut viewers = self.seen_by.write().unwrap_or_else(PoisonError::into_inner);
        if viewers.is_empty() {
            return;
        }
        // Only rescan after a pairing change. An unfinished spawn keeps the upper bound at MAX.
        if move_seq.is_some() && viewers.latest_spawn_seq == u64::MAX {
            viewers.latest_spawn_seq = viewers
                .players
                .values()
                .map(|viewer| viewer.spawn_move_seq.load(Ordering::Acquire))
                .max()
                .unwrap_or_default();
        }
        let all_ready = move_seq.is_none_or(|seq| seq > viewers.latest_spawn_seq);
        let ready = |viewer: &TrackingViewer| {
            move_seq.is_none_or(|seq| viewer.spawn_move_seq.load(Ordering::Acquire) < seq)
        };
        let Viewers {
            players,
            audience,
            shared,
            corrections,
            ..
        } = &mut *viewers;
        let observed = world.observes_packets();
        if !corrections.is_empty() {
            corrections.retain(|_, state| state.needs_correction());
        }
        let shared = if all_ready
            && !observed
            && let Some(player) = self.entity.get_player()
        {
            shared.send(
                &player.client,
                players,
                corrections.keys(),
                body,
                head,
                DEFER_AT,
            )
        } else {
            None
        };
        let sorted = if shared.is_none()
            && !observed
            && let Some(audience) = BatchRecipients::cached(audience, players.values())
        {
            audience.send(body, head, DEFER_AT, |viewer| {
                ready(viewer) && !corrections.contains_key(&viewer.player.gameprofile.id)
            })
        } else {
            None
        };
        let mut individual = |viewer: &TrackingViewer| {
            let Some(client) = viewer.player.client.java() else {
                return;
            };
            let id = viewer.player.gameprofile.id;
            if !ready(viewer) || corrections.contains_key(&id) {
                return;
            }
            let direct = !observed && client.version.load() == CURRENT_MC_VERSION;
            if direct && client.pending_bytes.load(Relaxed) >= DEFER_AT {
                corrections.insert(id, PositionCorrection::Deferred);
                return;
            }
            if direct {
                client.enqueue_unobserved_update(body, head);
                return;
            }
            client.try_enqueue_packet(body.clone());
            if let Some(head) = head {
                client.try_enqueue_packet(head.clone());
            }
        };
        if let Some(others) = shared {
            for id in &others {
                if let Some(viewer) = players.get(id) {
                    individual(viewer);
                }
            }
        } else if let Some(others) = sorted {
            others.into_iter().for_each(individual);
        } else {
            for viewer in players.values() {
                individual(viewer);
            }
        }
        self.deferred_player_moves
            .store(!corrections.is_empty(), Ordering::Release);
    }

    /// Sends outstanding position corrections even after the player stops moving.
    pub(crate) fn flush_player_moves(&self, world: &World) {
        if !self.deferred_player_moves.load(Ordering::Acquire) {
            return;
        }
        let observed = world.observes_packets();
        let mut viewers = self.seen_by.write().unwrap_or_else(PoisonError::into_inner);
        let Viewers {
            players,
            corrections,
            ..
        } = &mut *viewers;
        let snapshot = OnceCell::new();
        let mut pending = false;
        corrections.retain(|id, state| {
            let Some(client) = players.get(id).and_then(|v| v.player.client.java()) else {
                return false;
            };
            if client.is_closed() || state.delivered() {
                return false;
            }
            if matches!(state, PositionCorrection::Cancelled) {
                // Retry a cancelled correction only after the next move.
                return true;
            }
            if matches!(state, PositionCorrection::Deferred)
                && (observed || client.pending_bytes.load(Relaxed) <= RESUME_AT)
                && let Some(data) = snapshot.get_or_init(|| self.player_position_packet())
            {
                match client.try_enqueue_position_sync(data.clone()) {
                    Enqueued::Queued => return false,
                    Enqueued::Tracked(result) => {
                        *state = PositionCorrection::Writing {
                            result,
                            moved: false,
                        }
                    }
                    Enqueued::Dropped => {}
                }
            }
            pending = true;
            true
        });
        self.deferred_player_moves.store(pending, Ordering::Release);
    }
}
