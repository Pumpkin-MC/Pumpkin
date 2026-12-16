//! Fixed-capacity guest-side LRU cache for reusing per-chunk column data across phases.

/// Fixed-capacity LRU cache keyed by chunk coordinates `(chunk_x, chunk_z)`.
///
/// Useful for sharing expensive terrain heightmaps or biome grids across the `biomes`,
/// `noise`, `surface`, and `features` phases within a single worker instance.
///
/// Uses an `O(N)` linear scan over a flat `Vec`, intended for small capacities (e.g. `4..=64`
/// chunks).
#[derive(Debug, Clone)]
pub struct ChunkColumnCache<T, const N: usize> {
    /// Stored from least-recently-used (index 0) to most-recently-used (last element).
    entries: Vec<((i32, i32), T)>,
}

impl<T, const N: usize> Default for ChunkColumnCache<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const N: usize> ChunkColumnCache<T, N> {
    /// Creates an empty cache holding at most `N` chunks.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Maximum number of chunks retained before evicting the least-recently-used entry.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        N
    }

    /// Number of chunks currently cached.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache holds no entries.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drops all cached entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Whether `(chunk_x, chunk_z)` is currently cached (does not change recency order).
    #[must_use]
    pub fn contains(&self, chunk_x: i32, chunk_z: i32) -> bool {
        let key = (chunk_x, chunk_z);
        self.entries.iter().any(|(k, _)| *k == key)
    }

    /// Returns a cached entry for `(chunk_x, chunk_z)` and marks it most-recently-used.
    pub fn get(&mut self, chunk_x: i32, chunk_z: i32) -> Option<&T> {
        let key = (chunk_x, chunk_z);
        let idx = self.entries.iter().position(|(k, _)| *k == key)?;
        self.touch(idx);
        self.entries.last().map(|(_, v)| v)
    }

    /// Returns a mutable reference to a cached entry for `(chunk_x, chunk_z)` and marks it
    /// most-recently-used.
    pub fn get_mut(&mut self, chunk_x: i32, chunk_z: i32) -> Option<&mut T> {
        let key = (chunk_x, chunk_z);
        let idx = self.entries.iter().position(|(k, _)| *k == key)?;
        self.touch(idx);
        self.entries.last_mut().map(|(_, v)| v)
    }

    /// Inserts or replaces the cached value for `(chunk_x, chunk_z)`.
    ///
    /// When `N == 0`, the value is not stored.
    pub fn insert(&mut self, chunk_x: i32, chunk_z: i32, value: T) {
        if N == 0 {
            return;
        }
        let key = (chunk_x, chunk_z);
        if let Some(idx) = self.entries.iter().position(|(k, _)| *k == key) {
            self.entries[idx].1 = value;
            self.touch(idx);
        } else {
            self.push_evicting(key, value);
        }
    }

    /// Returns the cached value for `(chunk_x, chunk_z)`, computing and storing it on a miss.
    ///
    /// Fails to compile if `N == 0` because no reference to a stored value can be returned.
    pub fn get_or_compute(
        &mut self,
        chunk_x: i32,
        chunk_z: i32,
        compute: impl FnOnce() -> T,
    ) -> &T {
        const {
            assert!(N > 0, "ChunkColumnCache::get_or_compute requires N > 0");
        }
        let key = (chunk_x, chunk_z);
        if let Some(idx) = self.entries.iter().position(|(k, _)| *k == key) {
            self.touch(idx);
        } else {
            self.push_evicting(key, compute());
        }
        &self.entries[self.entries.len() - 1].1
    }

    fn push_evicting(&mut self, key: (i32, i32), value: T) {
        if self.entries.len() >= N {
            self.entries.remove(0);
        }
        self.entries.push((key, value));
    }

    fn touch(&mut self, idx: usize) {
        if idx + 1 < self.entries.len() {
            self.entries[idx..].rotate_left(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ChunkColumnCache;

    #[test]
    fn lru_evicts_oldest_and_promotes_hits() {
        let mut cache: ChunkColumnCache<i32, 2> = ChunkColumnCache::new();
        let mut calls = 0;

        assert_eq!(
            *cache.get_or_compute(0, 0, || {
                calls += 1;
                10
            }),
            10
        );
        assert_eq!(
            *cache.get_or_compute(1, 0, || {
                calls += 1;
                20
            }),
            20
        );
        // Promote (0, 0) via get_mut so (1, 0) becomes least-recently-used.
        if let Some(val) = cache.get_mut(0, 0) {
            *val = 15;
        }
        assert_eq!(
            *cache.get_or_compute(2, 0, || {
                calls += 1;
                30
            }),
            30
        );

        assert_eq!(calls, 3);
        assert_eq!(cache.len(), 2);
        assert!(!cache.contains(1, 0));
        assert!(cache.contains(0, 0));
        assert_eq!(cache.get(0, 0), Some(&15));
        assert_eq!(cache.get(2, 0), Some(&30));
    }
}
