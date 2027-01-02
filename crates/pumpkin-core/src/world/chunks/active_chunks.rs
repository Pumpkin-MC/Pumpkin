//! Tracks which chunks the world should simulate as players move around.
//!
//! A player's simulation distance defines a square of chunks around them.
//! Moving one chunk east adds a strip along the eastern edge and removes
//! one along the western edge. Chunks in the overlap keep ticking without
//! going through activation again.
//!
//! Each player in range contributes one to the chunk's count. Forcing the
//! chunk adds one more. This way a player can leave without stopping ticks
//! in a chunk that another player or a command is keeping active.

use std::sync::Arc;

use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::{
    chunk_system::ChunkPos, level::Level, region::DeferredRegions, tick::ActiveChunks,
};
use rustc_hash::{FxHashMap, FxHashSet};
use uuid::Uuid;

/// A turn keeps its simulation area even if another tick moves a player.
/// Only the regions due for this turn may use it. Apply that restriction
/// to the chunks we visit so late regions can share the same area.
#[derive(Clone, Default)]
pub(in crate::world) struct TickingChunks {
    pub area: Arc<ActiveChunks>,
    pub deferred: Option<Arc<DeferredRegions>>,
    pub entities: Option<Arc<crate::world::tick::EntitySelection>>,
}

impl TickingChunks {
    pub fn includes(&self, pos: ChunkPos) -> bool {
        self.deferred
            .as_ref()
            .is_none_or(|skip| !skip.contains_chunk(pos))
    }

    pub fn contains(&self, pos: ChunkPos) -> bool {
        self.area.contains(&pos) && self.includes(pos)
    }

    /// A chunk can finish loading between callbacks, weather and spawning.
    /// Each phase gets the latest positions in the original tick order.
    pub fn loaded(&self, level: &Level) -> Arc<[ChunkPos]> {
        let loaded = level.loaded_active_chunks(&self.area);
        let Some(skip) = &self.deferred else {
            return loaded;
        };
        loaded
            .iter()
            .copied()
            .filter(|&pos| !skip.contains_chunk(pos))
            .collect()
    }
}

#[cfg(test)]
impl FromIterator<ChunkPos> for TickingChunks {
    fn from_iter<T: IntoIterator<Item = ChunkPos>>(iter: T) -> Self {
        Self {
            area: Arc::new(iter.into_iter().collect()),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::world) struct ActivePlayerArea {
    pub center: Vector2<i32>,
    pub simulation_distance: i32,
}

/// Maintains the counts behind the world's active chunks.
///
/// A chunk can enter simulation distance before it finishes loading.
/// The world checks both activation and chunk load events before
/// processing the chunk's contents.
#[derive(Default)]
pub(in crate::world) struct ActiveChunkTracker {
    pub players: FxHashMap<Uuid, ActivePlayerArea>,
    watcher_counts: FxHashMap<Vector2<i32>, u32>,
    pub(in crate::world) forced_chunks: FxHashSet<Vector2<i32>>,
}

impl ActiveChunkTracker {
    fn add_chunk(
        &mut self,
        pos: Vector2<i32>,
        active_chunks: &mut ActiveChunks,
        newly_active: &mut Vec<Vector2<i32>>,
    ) {
        let count = self.watcher_counts.entry(pos).or_default();
        *count += 1;
        if *count == 1 {
            active_chunks.insert(pos);
            newly_active.push(pos);
        }
    }

    fn remove_chunk(&mut self, pos: Vector2<i32>, active_chunks: &mut ActiveChunks) {
        let Some(count) = self.watcher_counts.get_mut(&pos) else {
            return;
        };
        *count -= 1;
        if *count == 0 {
            self.watcher_counts.remove(&pos);
            active_chunks.remove(&pos);
        }
    }

    fn add_area(
        &mut self,
        area: ActivePlayerArea,
        active_chunks: &mut ActiveChunks,
        newly_active: &mut Vec<Vector2<i32>>,
    ) {
        let offsets = pumpkin_data::chunk_view_lut::get_chebyshev_square(
            area.simulation_distance.max(0) as u8,
        );
        for &(dx, dz) in offsets {
            self.add_chunk(
                area.center.add_raw(dx as i32, dz as i32),
                active_chunks,
                newly_active,
            );
        }
    }

    fn remove_area(&mut self, area: ActivePlayerArea, active_chunks: &mut ActiveChunks) {
        let offsets = pumpkin_data::chunk_view_lut::get_chebyshev_square(
            area.simulation_distance.max(0) as u8,
        );
        for &(dx, dz) in offsets {
            self.remove_chunk(area.center.add_raw(dx as i32, dz as i32), active_chunks);
        }
    }

    /// Appends a chunk to `newly_active` only when its count goes from zero to one.
    pub fn update_player(
        &mut self,
        id: Uuid,
        area: ActivePlayerArea,
        active_chunks: &mut ActiveChunks,
        newly_active: &mut Vec<Vector2<i32>>,
    ) {
        let previous = self.players.insert(id, area);
        match previous {
            None => self.add_area(area, active_chunks, newly_active),
            Some(previous) if previous != area => {
                let prev_offsets = pumpkin_data::chunk_view_lut::get_chebyshev_square(
                    previous.simulation_distance.max(0) as u8,
                );
                for &(dx, dz) in prev_offsets {
                    let pos = previous.center.add_raw(dx as i32, dz as i32);
                    if (pos.x - area.center.x).abs() > area.simulation_distance
                        || (pos.y - area.center.y).abs() > area.simulation_distance
                    {
                        self.remove_chunk(pos, active_chunks);
                    }
                }
                let curr_offsets = pumpkin_data::chunk_view_lut::get_chebyshev_square(
                    area.simulation_distance.max(0) as u8,
                );
                for &(dx, dz) in curr_offsets {
                    let pos = area.center.add_raw(dx as i32, dz as i32);
                    if (pos.x - previous.center.x).abs() > previous.simulation_distance
                        || (pos.y - previous.center.y).abs() > previous.simulation_distance
                    {
                        self.add_chunk(pos, active_chunks, newly_active);
                    }
                }
            }
            Some(_) => {}
        }
    }

    pub fn remove_player(&mut self, id: Uuid, active_chunks: &mut ActiveChunks) {
        if let Some(area) = self.players.remove(&id) {
            self.remove_area(area, active_chunks);
        }
    }

    pub fn sync_forced_chunks(
        &mut self,
        forced_chunks: &FxHashSet<Vector2<i32>>,
        active_chunks: &mut ActiveChunks,
        newly_active: &mut Vec<Vector2<i32>>,
    ) {
        let removed: Vec<_> = self
            .forced_chunks
            .difference(forced_chunks)
            .copied()
            .collect();
        let added: Vec<_> = forced_chunks
            .difference(&self.forced_chunks)
            .copied()
            .collect();
        for pos in removed {
            self.remove_chunk(pos, active_chunks);
        }
        for pos in added {
            self.add_chunk(pos, active_chunks, newly_active);
        }
        self.forced_chunks.clone_from(forced_chunks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: i32, z: i32, simulation_distance: i32) -> ActivePlayerArea {
        ActivePlayerArea {
            center: Vector2::new(x, z),
            simulation_distance,
        }
    }

    #[test]
    fn follows_player_boundary_crossing() {
        let id = Uuid::from_u128(1);
        let mut tracker = ActiveChunkTracker::default();
        let mut active = ActiveChunks::default();
        let mut newly_active = Vec::new();

        tracker.update_player(id, area(0, 0, 1), &mut active, &mut newly_active);
        assert_eq!(active.len(), 9);
        newly_active.clear();

        tracker.update_player(id, area(1, 0, 1), &mut active, &mut newly_active);

        assert_eq!(active.len(), 9);
        assert_eq!(newly_active.len(), 3);
        assert!(!active.contains(&Vector2::new(-1, 0)));
        assert!(active.contains(&Vector2::new(2, 0)));
    }

    #[test]
    fn removes_chunks_when_player_leaves() {
        let id = Uuid::from_u128(1);
        let mut tracker = ActiveChunkTracker::default();
        let mut active = ActiveChunks::default();
        let mut newly_active = Vec::new();

        tracker.update_player(id, area(0, 0, 1), &mut active, &mut newly_active);
        tracker.remove_player(id, &mut active);

        assert!(active.is_empty());
        assert!(tracker.watcher_counts.is_empty());
    }

    #[test]
    fn keeps_overlaps_active_until_both_players_leave() {
        let first = Uuid::from_u128(1);
        let second = Uuid::from_u128(2);
        let mut tracker = ActiveChunkTracker::default();
        let mut active = ActiveChunks::default();
        let mut newly_active = Vec::new();

        tracker.update_player(first, area(0, 0, 1), &mut active, &mut newly_active);
        tracker.update_player(second, area(0, 0, 1), &mut active, &mut newly_active);
        tracker.remove_player(first, &mut active);

        assert_eq!(active.len(), 9);
        assert!(tracker.watcher_counts.values().all(|count| *count == 1));

        tracker.remove_player(second, &mut active);
        assert!(active.is_empty());
    }
}
