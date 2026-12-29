//! Chunks within simulation distance, including those still loading.
//!
//! Random ticks draw a seed for each loaded chunk in iteration order. When
//! players explore new terrain, only a small part of the simulation area may
//! have loaded. Recording each position's place in that order lets the level
//! start with the loaded chunks and put them back in the same sequence.

use crate::chunk_system::ChunkPos;
use rustc_hash::FxHashMap;

/// The simulation area shared by the tick phases of one world.
///
/// Call [`Self::index_tick_order`] after a batch of changes. Until then the
/// level can still visit the positions directly in tick order.
#[derive(Clone, Default)]
pub struct ActiveChunks {
    positions: FxHashMap<ChunkPos, u32>,
    indexed: bool,
}

impl ActiveChunks {
    pub fn insert(&mut self, pos: ChunkPos) {
        self.positions.insert(pos, 0);
        self.indexed = false;
    }

    pub fn remove(&mut self, pos: &ChunkPos) {
        self.positions.remove(pos);
        self.indexed = false;
    }

    #[must_use]
    pub fn contains(&self, pos: &ChunkPos) -> bool {
        self.positions.contains_key(pos)
    }

    #[must_use]
    pub fn in_block_ticking_range(&self, pos: ChunkPos) -> bool {
        (-1..=1).any(|dx| (-1..=1).any(|dz| self.contains(&pos.add_raw(dx, dz))))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &ChunkPos> + Clone {
        self.positions.keys()
    }

    /// A resize can move every key, even when only one player crossed a
    /// chunk boundary. Index the final order once for the whole batch.
    pub fn index_tick_order(&mut self) {
        if !self.indexed && u32::try_from(self.len()).is_ok() {
            for (index, order) in (0..).zip(self.positions.values_mut()) {
                *order = index;
            }
            self.indexed = true;
        }
    }

    pub(crate) fn tick_order(&self) -> Option<&FxHashMap<ChunkPos, u32>> {
        self.indexed.then_some(&self.positions)
    }
}

impl FromIterator<ChunkPos> for ActiveChunks {
    fn from_iter<T: IntoIterator<Item = ChunkPos>>(iter: T) -> Self {
        let mut chunks = Self {
            positions: iter.into_iter().map(|pos| (pos, 0)).collect(),
            indexed: false,
        };
        chunks.index_tick_order();
        chunks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustc_hash::FxHashSet;

    #[test]
    fn tick_order_matches_the_active_set_after_players_move() {
        let mut original = FxHashSet::default();
        let mut active = ActiveChunks::default();
        for offset in [0, 1, 2, 34, -19] {
            for x in -16..=16 {
                for z in -16..=16 {
                    let pos = ChunkPos::new(x + offset, z);
                    if original.insert(pos) {
                        active.insert(pos);
                    }
                }
            }
            let removed: Vec<_> = original
                .iter()
                .copied()
                .filter(|pos| (pos.x - offset).abs() > 16)
                .collect();
            for pos in removed {
                original.remove(&pos);
                active.remove(&pos);
            }
            active.index_tick_order();
            assert!(active.iter().eq(original.iter()));
            for (index, pos) in original.iter().enumerate() {
                assert_eq!(active.tick_order().unwrap()[pos] as usize, index);
            }
        }
    }
}
