//! Players with overlapping views can share a batch. The tracker decides who receives each update.

use super::{Arc, ClientPlatform, Player, World};
use crate::net::java::PacketBatch;
use uuid::Uuid;

const MIN_GROUP_SIZE: usize = PacketBatch::MIN_GROUP;

const fn connection(player: &Player) -> (Uuid, &Arc<ClientPlatform>) {
    (player.gameprofile.id, &player.client)
}

struct BatchPlayer<'a> {
    player: &'a Player,
    bounds: [[i32; 2]; 2],
}

impl BatchPlayer<'_> {
    // Gaps between watched chunks separate groups within the same region.
    fn group(clients: &mut [Self], axis: usize, batch: &mut PacketBatch) {
        if axis < 2 && clients.len() >= 2 * MIN_GROUP_SIZE {
            let [start, end] = clients[0].bounds[axis];
            let center = start.midpoint(end);
            let mut first = 0;
            if !clients.iter().all(|client| {
                let [lo, hi] = client.bounds[axis];
                lo <= center && center <= hi
            }) {
                clients.sort_unstable_by_key(|client| client.bounds[axis][0]);
                let mut reach = i32::MIN;
                for i in 0..=clients.len() - MIN_GROUP_SIZE {
                    let [lo, hi] = clients[i].bounds[axis];
                    if lo > reach && i - first >= MIN_GROUP_SIZE {
                        Self::group(&mut clients[first..i], axis + 1, batch);
                        first = i;
                    }
                    reach = reach.max(hi);
                }
            }
            return Self::group(&mut clients[first..], axis + 1, batch);
        }

        clients.sort_unstable_by_key(|entry| Arc::as_ptr(&entry.player.client).addr());
        batch.include(clients.iter().map(|entry| connection(entry.player)), true);
    }
}

impl World {
    pub(crate) fn packet_batch<'a>(
        &self,
        players: impl Iterator<Item = &'a Player>,
    ) -> PacketBatch {
        let (_, upper) = players.size_hint();
        let mut batch = PacketBatch::with_capacity(upper.unwrap_or_default());
        if upper.is_some_and(|n| n < MIN_GROUP_SIZE) || self.observes_packets() {
            batch.include(players.map(connection), false);
            return batch;
        }
        let mut clients: Vec<_> = players
            .filter(|player| player.client.java().is_some())
            .map(|player| BatchPlayer {
                player,
                bounds: [[0; 2]; 2],
            })
            .collect();
        if clients.len() < MIN_GROUP_SIZE {
            batch.include(
                clients.into_iter().map(|entry| connection(entry.player)),
                false,
            );
            return batch;
        }
        if clients.len() >= MIN_GROUP_SIZE * 2 {
            for client in &mut clients {
                let (min, max) = client.player.watched_section.load().chunk_bounds();
                client.bounds = [[min.x, max.x], [min.y, max.y]];
            }
        }
        BatchPlayer::group(&mut clients, 0, &mut batch);
        batch
    }
}
