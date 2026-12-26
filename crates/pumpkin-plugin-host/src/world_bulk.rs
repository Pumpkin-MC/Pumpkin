use pumpkin_macros::api;

use crate::common::BlockPos;

pub const API_INTERFACE: &str = "world";

/// Represents a rectangular region of block states and block entity indices.
///
/// Block indices are calculated as `index = x + size_x * (z + size_z * y)`.
/// Coordinates are relative to the minimum corner of the region.
/// Each dimension is calculated as `max - min` along its respective axis.
/// `min` must be strictly less than `max` on every axis.
///
/// The region must contain at most 1,048,576 blocks and intersect at most 64 chunks.
#[api(since = "0.3.0")]
#[derive(Clone)]
pub struct BlockRegion {
    /// Inclusive minimum corner in absolute world coordinates.
    pub min: BlockPos,
    /// Exclusive maximum corner in absolute world coordinates.
    pub max: BlockPos,
    /// Dense array of block state IDs, ordered X fastest, then Z, then Y.
    /// The length must equal the region volume.
    pub states: Vec<u16>,
    /// Indices into `states` at which block entities are present.
    pub block_entities: Vec<u32>,
}

/// Represents a single block state change within a region.
#[api(since = "0.3.0")]
#[derive(Clone, Copy)]
pub struct BlockChange {
    /// Flattened index into the region using the same ordering as `BlockRegion.states`.
    pub index: u32,
    /// New block state ID.
    pub state: u16,
}

/// Represents a sparse collection of block state changes within a region.
///
/// Indices follow the same ordering as `BlockRegion.states` and must be
/// smaller than the region volume. Duplicate indices cause the host to
/// reject the entire diff before evaluating any changes.
/// The same bounds and size constraints as `BlockRegion` apply.
///
/// The region must contain at most 1,048,576 blocks and intersect at most 64 chunks.
#[api(since = "0.3.0")]
#[derive(Clone)]
pub struct BlockDiff {
    /// Inclusive minimum corner in absolute world coordinates.
    pub min: BlockPos,
    /// Exclusive maximum corner in absolute world coordinates.
    pub max: BlockPos,
    /// Sparse list of individual block state changes.
    pub changes: Vec<BlockChange>,
}
