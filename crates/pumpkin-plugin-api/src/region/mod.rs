//! Local block region access and editing.
//!
//! Editing block states does not update block entity indices. These represent
//! the block entities present when the region was captured.

mod diff;
mod edit;
mod error;
mod iter;

pub use edit::RegionEdit;
pub use error::RegionError;

use crate::{BlockPos, BlockRegion};

const MAX_REGION_VOLUME: usize = 1 << 20;
const MAX_REGION_CHUNKS: usize = 64;
const CHUNK_WIDTH: i32 = 16;

impl BlockRegion {
    /// Returns the width of the region.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.max.x.abs_diff(self.min.x)
    }

    /// Returns the height of the region.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.max.y.abs_diff(self.min.y)
    }

    /// Returns the depth of the region.
    #[must_use]
    pub const fn depth(&self) -> u32 {
        self.max.z.abs_diff(self.min.z)
    }

    /// Returns the size of the region in the following format: `(width, height, depth)`.
    #[must_use]
    pub const fn size(&self) -> (u32, u32, u32) {
        (self.width(), self.height(), self.depth())
    }

    /// Returns the volume of the region.
    /// Volume will saturate to `usize::MAX` if dimensions are too large.
    #[must_use]
    pub const fn volume(&self) -> usize {
        (self.width() as usize)
            .saturating_mul(self.height() as usize)
            .saturating_mul(self.depth() as usize)
    }

    /// Checks whether an absolute position is contained within the region.
    #[must_use]
    pub fn contains(&self, pos: BlockPos) -> bool {
        (self.min.x..self.max.x).contains(&pos.x)
            && (self.min.y..self.max.y).contains(&pos.y)
            && (self.min.z..self.max.z).contains(&pos.z)
    }

    /// Validates a region against the region specification.
    pub fn validate(&self) -> Result<(), RegionError> {
        let volume = self.volume();
        if self.min.x >= self.max.x
            || self.min.y >= self.max.y
            || self.min.z >= self.max.z
            || volume > MAX_REGION_VOLUME
        {
            Err(RegionError::InvalidBounds)
        } else if self.states.len() != volume {
            Err(RegionError::InvalidStateCount)
        } else if self.block_entities.len() > volume {
            Err(RegionError::InvalidBlockEntityIndices)
        } else if let Some(&last) = self.block_entities.last()
            && last as usize >= volume
        {
            Err(RegionError::InvalidBlockEntityIndices)
        } else if self.block_entities.windows(2).any(|w| w[0] >= w[1]) {
            Err(RegionError::InvalidBlockEntityIndices)
        } else {
            let chunks_x = self
                .min
                .x
                .div_euclid(CHUNK_WIDTH)
                .abs_diff((self.max.x - 1).div_euclid(CHUNK_WIDTH))
                + 1;

            let chunks_z = self
                .min
                .z
                .div_euclid(CHUNK_WIDTH)
                .abs_diff((self.max.z - 1).div_euclid(CHUNK_WIDTH))
                + 1;

            if chunks_x * chunks_z > MAX_REGION_CHUNKS as u32 {
                return Err(RegionError::InvalidBounds);
            }

            Ok(())
        }
    }

    /// Converts absolute world coordinates to region-relative coordinates.
    #[must_use]
    pub fn to_relative(&self, pos: BlockPos) -> Option<BlockPos> {
        if !self.contains(pos) {
            return None;
        }
        Some(BlockPos {
            x: pos.x.checked_sub(self.min.x)?,
            y: pos.y.checked_sub(self.min.y)?,
            z: pos.z.checked_sub(self.min.z)?,
        })
    }

    /// Converts region-relative coordinates to absolute world coordinates.
    #[must_use]
    pub fn to_absolute(&self, pos: BlockPos) -> Option<BlockPos> {
        let absolute = BlockPos {
            x: self.min.x.checked_add(pos.x)?,
            y: self.min.y.checked_add(pos.y)?,
            z: self.min.z.checked_add(pos.z)?,
        };
        self.contains(absolute).then_some(absolute)
    }

    /// Returns the state index of an absolute world position.
    #[must_use]
    pub fn index_of(&self, pos: BlockPos) -> Option<usize> {
        let pos = self.to_relative(pos)?;

        let row = self
            .depth()
            .checked_mul(pos.y as u32)?
            .checked_add(pos.z as u32)?;

        let index = self.width().checked_mul(row)?.checked_add(pos.x as u32)?;

        Some(index as usize)
    }

    /// Returns the absolute world position of a region state index.
    #[must_use]
    pub fn position_of(&self, index: usize) -> Option<BlockPos> {
        // if any dimension is 0, volume will also be 0, index cannot be less than 0 because it is
        // usize, so if this check is false, we can divide by any dimension without risking 0-div
        if index >= self.volume() {
            return None;
        }

        let index = u32::try_from(index).ok()?;
        let row = index / self.width();
        self.to_absolute(BlockPos {
            x: i32::try_from(index % self.width()).ok()?,
            y: i32::try_from(row / self.depth()).ok()?,
            z: i32::try_from(row % self.depth()).ok()?,
        })
    }

    /// Returns the block state at an absolute world position.
    #[must_use]
    pub fn get(&self, pos: BlockPos) -> Option<u16> {
        self.states.get(self.index_of(pos)?).copied()
    }

    /// Returns a mutable reference to the block state at an absolute world position.
    #[must_use]
    pub fn get_mut(&mut self, pos: BlockPos) -> Option<&mut u16> {
        let index = self.index_of(pos)?;
        self.states.get_mut(index)
    }

    /// Returns the block state at a region-relative position.
    #[must_use]
    pub fn get_relative(&self, pos: BlockPos) -> Option<u16> {
        self.get(self.to_absolute(pos)?)
    }

    /// Returns a mutable reference to the block state at a region-relative position.
    #[must_use]
    pub fn get_relative_mut(&mut self, pos: BlockPos) -> Option<&mut u16> {
        self.get_mut(self.to_absolute(pos)?)
    }

    /// Sets the block state at an absolute world position.
    pub fn set(&mut self, pos: BlockPos, state: u16) -> Result<(), RegionError> {
        let index = self.index_of(pos).ok_or(RegionError::OutOfBounds)?;
        let current = self
            .states
            .get_mut(index)
            .ok_or(RegionError::InvalidStateCount)?;
        *current = state;
        Ok(())
    }

    /// Sets the block state at a region-relative position.
    pub fn set_relative(&mut self, pos: BlockPos, state: u16) -> Result<(), RegionError> {
        let pos = self.to_absolute(pos).ok_or(RegionError::OutOfBounds)?;
        self.set(pos, state)
    }

    /// Sets the block states of all blocks in the region to a specific state.
    pub fn fill(&mut self, state: u16) {
        self.states.fill(state);
    }

    /// Replaces all occurrences in the region of a specific block state with a new state returning
    /// the number of block states that were changed.
    pub fn replace(&mut self, from: u16, to: u16) -> usize {
        if from == to {
            return 0;
        }
        let mut changed = 0;

        for state in &mut self.states {
            if *state == from {
                *state = to;
                changed += 1;
            }
        }

        changed
    }
}
