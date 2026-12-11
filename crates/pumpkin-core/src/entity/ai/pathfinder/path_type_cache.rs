use std::sync::Mutex;

use pumpkin_util::math::vector3::Vector3;
use rustc_hash::FxHashMap;

use crate::entity::ai::pathfinder::node::PathType;

const CACHE_SIZE: usize = 4096;
const CACHE_MASK: usize = CACHE_SIZE - 1;
const MAX_POOLED_CACHES: usize = 32;

struct PooledBuffers {
    positions: Vec<i64>,
    stamps: Vec<u32>,
    path_types: Vec<PathType>,
    generation: u32,
}

static CACHE_POOL: Mutex<Vec<PooledBuffers>> = Mutex::new(Vec::new());

/// Direct-mapped path-type cache backed by a small generation-stamped buffer pool.
/// Acquiring a cache reuses existing buffers with O(1) generation bump (zero heap alloc / memset).
#[derive(Debug, Clone)]
pub struct PathTypeCache {
    positions: Vec<i64>,
    stamps: Vec<u32>,
    path_types: Vec<PathType>,
    generation: u32,
    overflow_cache: FxHashMap<Vector3<i32>, PathType>,
}

impl PathTypeCache {
    #[must_use]
    pub fn new() -> Self {
        let pooled = CACHE_POOL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop();
        if let Some(mut buf) = pooled {
            buf.generation = buf.generation.wrapping_add(1);
            if buf.generation == 0 {
                buf.stamps.fill(0);
                buf.generation = 1;
            }
            Self {
                positions: buf.positions,
                stamps: buf.stamps,
                path_types: buf.path_types,
                generation: buf.generation,
                overflow_cache: FxHashMap::default(),
            }
        } else {
            Self {
                positions: vec![0; CACHE_SIZE],
                stamps: vec![0; CACHE_SIZE],
                path_types: vec![PathType::Blocked; CACHE_SIZE],
                generation: 1,
                overflow_cache: FxHashMap::default(),
            }
        }
    }

    pub fn get_or_compute<F>(&mut self, pos: Vector3<i32>, compute_fn: F) -> PathType
    where
        F: FnOnce() -> PathType,
    {
        let key = Self::position_to_key(pos);
        let index = Self::key_to_index(key);

        if let Some(cached_type) = self.get_from_array(index, key) {
            return cached_type;
        }

        if let Some(&cached_type) = self.overflow_cache.get(&pos) {
            return cached_type;
        }

        let path_type = compute_fn();
        self.insert_internal(pos, key, index, path_type);
        path_type
    }

    #[must_use]
    pub fn get(&self, pos: Vector3<i32>) -> Option<PathType> {
        let key = Self::position_to_key(pos);
        let index = Self::key_to_index(key);

        if let Some(cached_type) = self.get_from_array(index, key) {
            return Some(cached_type);
        }

        self.overflow_cache.get(&pos).copied()
    }

    pub fn insert(&mut self, pos: Vector3<i32>, path_type: PathType) {
        let key = Self::position_to_key(pos);
        let index = Self::key_to_index(key);
        self.insert_internal(pos, key, index, path_type);
    }

    fn insert_internal(&mut self, pos: Vector3<i32>, key: i64, index: usize, path_type: PathType) {
        if self.stamps[index] != self.generation || self.positions[index] != key {
            self.positions[index] = key;
            self.stamps[index] = self.generation;
            self.path_types[index] = path_type;
        } else {
            self.overflow_cache.insert(pos, path_type);
        }
    }

    fn get_from_array(&self, index: usize, key: i64) -> Option<PathType> {
        (self.stamps[index] == self.generation && self.positions[index] == key)
            .then(|| self.path_types[index])
    }

    pub fn invalidate(&mut self, pos: Vector3<i32>) {
        let key = Self::position_to_key(pos);
        let index = Self::key_to_index(key);

        if self.stamps[index] == self.generation && self.positions[index] == key {
            self.stamps[index] = 0;
        }

        self.overflow_cache.remove(&pos);
    }

    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.stamps.fill(0);
            self.generation = 1;
        }
        self.overflow_cache.clear();
    }

    fn position_to_key(pos: Vector3<i32>) -> i64 {
        ((i64::from(pos.x) & 0x03FF_FFFF) << 38)
            | ((i64::from(pos.z) & 0x03FF_FFFF) << 12)
            | (i64::from(pos.y) & 0xFFF)
    }

    const fn key_to_index(key: i64) -> usize {
        let hash = Self::hash_long(key);
        (hash as usize) & CACHE_MASK
    }

    const fn hash_long(mut x: i64) -> i64 {
        x ^= x >> 32;
        x = x.wrapping_mul(0xd6e8_feb8_6659_fd93u64 as i64);
        x ^= x >> 32;
        x = x.wrapping_mul(0xd6e8_feb8_6659_fd93u64 as i64);
        x ^= x >> 32;
        x
    }
}

impl Default for PathTypeCache {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PathTypeCache {
    fn drop(&mut self) {
        if self.positions.len() == CACHE_SIZE
            && self.stamps.len() == CACHE_SIZE
            && self.path_types.len() == CACHE_SIZE
            && let Ok(mut pool) = CACHE_POOL.try_lock()
            && pool.len() < MAX_POOLED_CACHES
        {
            pool.push(PooledBuffers {
                positions: std::mem::take(&mut self.positions),
                stamps: std::mem::take(&mut self.stamps),
                path_types: std::mem::take(&mut self.path_types),
                generation: self.generation,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_type_cache_round_trip() {
        let mut cache = PathTypeCache::new();
        let pos = Vector3::new(10, 64, -5);
        assert_eq!(cache.get(pos), None);
        cache.insert(pos, PathType::Walkable);
        assert_eq!(cache.get(pos), Some(PathType::Walkable));
        cache.invalidate(pos);
        assert_eq!(cache.get(pos), None);
    }
}
