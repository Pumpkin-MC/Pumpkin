//! Distance queries for players in a world. Spawning uses the positions at
//! the start of its pass. Mob AI needs the positions after the latest move.

use super::entity_index::CELL_SIZE;
use crossbeam::atomic::AtomicCell;
use pumpkin_util::math::vector3::{Axis, Vector3};

pub(super) const MIN_PLAYERS_TO_SORT: usize = 32;

/// Sort along the wider horizontal axis so a search can skip distant players.
pub(super) fn sort_by_position<T>(
    players: &mut [T],
    position: impl Fn(&T) -> Vector3<f64>,
) -> Axis {
    let [width, depth] = Axis::horizontal().map(|axis| {
        let mut min = f64::MAX;
        let mut max = f64::MIN;
        for player in players.iter() {
            let value = position(player).get_axis(axis);
            min = min.min(value);
            max = max.max(value);
        }
        max - min
    });
    let axis = if width >= depth { Axis::X } else { Axis::Z };
    players.sort_unstable_by(|a, b| {
        position(a)
            .get_axis(axis)
            .total_cmp(&position(b).get_axis(axis))
    });
    axis
}

/// Search outwards from the insertion point. The distance to the near edge
/// of a cell rules out that cell and every cell farther along the same side.
/// A spawning pass has fixed positions, so its cells have zero width.
pub(super) fn nearest_distance_sq<T>(
    players: &[T],
    center: f64,
    width: f64,
    start: impl Fn(&T) -> f64,
    distance: impl Fn(&T) -> Option<f64>,
) -> Option<f64> {
    let split = players.partition_point(|p| start(p) < center);
    let (left, right) = players.split_at(split);
    let mut best = f64::MAX;
    for player in right {
        let delta = start(player) - center;
        if delta * delta >= best {
            break;
        }
        if let Some(d) = distance(player) {
            best = best.min(d);
        }
    }
    for player in left.iter().rev() {
        let delta = center - (start(player) + width);
        if delta > 0.0 && delta * delta >= best {
            break;
        }
        if let Some(d) = distance(player) {
            best = best.min(d);
        }
    }
    (best < f64::MAX).then_some(best)
}

struct PlayerPosition {
    pos: AtomicCell<Vector3<f64>>,
    slot: usize,
    cell_start: f64,
}

fn cell_start(value: f64) -> f64 {
    (value / CELL_SIZE).floor() * CELL_SIZE
}

/// Players ordered by cell along one horizontal axis. The reverse lookup
/// lets a moving player update its position without searching the list.
pub(super) struct PlayerPositions {
    players: Vec<PlayerPosition>,
    ranks: Vec<usize>,
    axis: Axis,
}

impl PlayerPositions {
    pub(super) fn new(positions: impl Iterator<Item = Vector3<f64>>) -> Self {
        let mut points: Vec<_> = positions.enumerate().collect();
        let axis = sort_by_position(&mut points, |&(_, pos)| pos);
        let mut ranks = vec![0; points.len()];
        let players = points
            .into_iter()
            .enumerate()
            .map(|(rank, (slot, pos))| {
                ranks[slot] = rank;
                PlayerPosition {
                    pos: AtomicCell::new(pos),
                    slot,
                    cell_start: cell_start(pos.get_axis(axis)),
                }
            })
            .collect();
        Self {
            players,
            ranks,
            axis,
        }
    }

    /// Inside a cell, movement needs only the index's shared lock.
    pub(super) fn update_in_cell(&self, slot: usize, pos: Vector3<f64>) -> bool {
        let player = &self.players[self.ranks[slot]];
        if cell_start(pos.get_axis(self.axis)) != player.cell_start {
            return false;
        }
        player.pos.store(pos);
        true
    }

    pub(super) fn update(&mut self, slot: usize, pos: Vector3<f64>) {
        let mut rank = self.ranks[slot];
        let start = cell_start(pos.get_axis(self.axis));
        self.players[rank].pos.store(pos);
        self.players[rank].cell_start = start;
        while rank > 0 && self.players[rank - 1].cell_start > start {
            self.players.swap(rank, rank - 1);
            self.ranks[self.players[rank].slot] = rank;
            rank -= 1;
        }
        while rank + 1 < self.players.len() && self.players[rank + 1].cell_start < start {
            self.players.swap(rank, rank + 1);
            self.ranks[self.players[rank].slot] = rank;
            rank += 1;
        }
        self.ranks[slot] = rank;
    }

    pub(super) fn nearby(
        &self,
        pos: Vector3<f64>,
        radius: f64,
    ) -> impl Iterator<Item = (usize, f64)> + '_ {
        let center = pos.get_axis(self.axis);
        let limit = radius * radius;
        let start = self.players.partition_point(|p| {
            let delta = center - (p.cell_start + CELL_SIZE);
            delta > 0.0 && delta * delta > limit
        });
        self.players[start..]
            .iter()
            .take_while(move |p| {
                let delta = p.cell_start - center;
                !(delta > 0.0 && delta * delta > limit)
            })
            .filter_map(move |p| {
                let distance = p.pos.load().squared_distance_to_vec(&pos);
                (distance <= limit).then_some((p.slot, distance))
            })
    }

    pub(super) fn nearest(
        &self,
        pos: Vector3<f64>,
        eligible: impl Fn(usize) -> bool,
    ) -> Option<f64> {
        nearest_distance_sq(
            &self.players,
            pos.get_axis(self.axis),
            CELL_SIZE,
            |p| p.cell_start,
            |p| eligible(p.slot).then(|| p.pos.load().squared_distance_to_vec(&pos)),
        )
    }
}
