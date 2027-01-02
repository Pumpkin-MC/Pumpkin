use std::collections::BTreeMap;

use super::diff::{MAX_DIFF_CHANGES, batches};
use crate::{
    BlockChange, BlockDiff, BlockPos, BlockRegion, ConditionalBlockChange, ConditionalBlockDiff,
    RegionError,
};

/// Tracks pending block state changes without modifying the original region.
pub struct RegionEdit<'a> {
    original: &'a BlockRegion,
    changes: BTreeMap<u32, u16>,
}

impl BlockRegion {
    /// Validates the region and returns a new edit with no pending changes.
    pub fn edit(&self) -> Result<RegionEdit<'_>, RegionError> {
        self.validate()?;

        Ok(RegionEdit {
            original: self,
            changes: BTreeMap::new(),
        })
    }
}

impl<'a> RegionEdit<'a> {
    /// Returns the original region.
    #[must_use]
    pub const fn original(&self) -> &'a BlockRegion {
        self.original
    }

    /// Returns the number of pending changes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.changes.len()
    }

    /// Checks whether there are no pending changes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Returns the block state at an absolute world position, including pending changes.
    #[must_use]
    pub fn get(&self, pos: BlockPos) -> Option<u16> {
        let index = self.original.index_of(pos)?;

        Some(
            self.changes
                .get(&(index as u32))
                .copied()
                .unwrap_or_else(|| self.original.states[index]),
        )
    }

    /// Returns the block state at a region-relative position, including pending changes.
    #[must_use]
    pub fn get_relative(&self, pos: BlockPos) -> Option<u16> {
        self.get(self.original.to_absolute(pos)?)
    }

    /// Sets the block state at an absolute world position.
    ///
    /// Setting the block back to its original state removes the pending change.
    pub fn set(&mut self, pos: BlockPos, state: u16) -> Result<(), RegionError> {
        let index = self
            .original
            .index_of(pos)
            .ok_or(RegionError::OutOfBounds)?;

        if self.original.states[index] == state {
            self.changes.remove(&(index as u32));
        } else {
            self.changes.insert(index as u32, state);
        }

        Ok(())
    }

    /// Sets the block state at a region-relative position.
    ///
    /// Setting the block back to its original state removes the pending change.
    pub fn set_relative(&mut self, pos: BlockPos, state: u16) -> Result<(), RegionError> {
        self.set(
            self.original
                .to_absolute(pos)
                .ok_or(RegionError::OutOfBounds)?,
            state,
        )
    }

    /// Restores the original block state at an absolute world position.
    pub fn reset(&mut self, pos: BlockPos) -> Result<(), RegionError> {
        let index = self
            .original
            .index_of(pos)
            .ok_or(RegionError::OutOfBounds)?;
        self.changes.remove(&(index as u32));
        Ok(())
    }

    /// Restores the original block state at a region-relative position.
    pub fn reset_relative(&mut self, pos: BlockPos) -> Result<(), RegionError> {
        self.reset(
            self.original
                .to_absolute(pos)
                .ok_or(RegionError::OutOfBounds)?,
        )
    }

    /// Discards all pending changes.
    pub fn clear(&mut self) {
        self.changes.clear();
    }

    /// Checks whether an absolute world position has a pending change.
    #[must_use]
    pub fn is_changed(&self, pos: BlockPos) -> bool {
        self.original
            .index_of(pos)
            .is_some_and(|index| self.changes.contains_key(&(index as u32)))
    }

    /// Checks whether a region-relative position has a pending change.
    #[must_use]
    pub fn is_changed_relative(&self, pos: BlockPos) -> bool {
        self.original
            .to_absolute(pos)
            .is_some_and(|abs| self.is_changed(abs))
    }

    /// Returns an iterator over all absolute world positions in the region and their corresponding
    /// block states, including pending changes.
    pub fn iter(&self) -> impl Iterator<Item = (BlockPos, u16)> {
        self.original
            .iter()
            .enumerate()
            .map(|(index, (pos, state))| {
                (
                    pos,
                    self.changes.get(&(index as u32)).copied().unwrap_or(state),
                )
            })
    }

    /// Returns an iterator over pending changes in ascending order of region index.
    pub fn changes(&self) -> impl Iterator<Item = BlockChange> {
        self.changes
            .iter()
            .map(|(&index, &state)| BlockChange { index, state })
    }

    /// Returns an iterator over pending changes in ascending order of region index, using the
    /// original block states as the expected values.
    pub fn conditional_changes(&self) -> impl Iterator<Item = ConditionalBlockChange> {
        self.changes
            .iter()
            .map(|(&index, &state)| ConditionalBlockChange {
                index,
                expected: self.original.states[index as usize],
                state,
            })
    }

    /// Returns a diff of all pending changes.
    ///
    /// There must be at most 65,536 pending changes.
    pub fn diff(&self) -> Result<BlockDiff, RegionError> {
        if self.len() > MAX_DIFF_CHANGES {
            return Err(RegionError::TooManyChanges);
        }

        Ok(BlockDiff {
            min: self.original.min,
            max: self.original.max,
            changes: self.changes().collect(),
        })
    }

    /// Returns a conditional diff of all pending changes using the original block states as the
    /// expected values.
    ///
    /// There must be at most 65,536 pending changes.
    pub fn conditional_diff(&self) -> Result<ConditionalBlockDiff, RegionError> {
        if self.len() > MAX_DIFF_CHANGES {
            return Err(RegionError::TooManyChanges);
        }

        Ok(ConditionalBlockDiff {
            min: self.original.min,
            max: self.original.max,
            changes: self.conditional_changes().collect(),
        })
    }

    /// Returns an iterator over batches of up to 65,536 pending block state changes.
    ///
    /// Each batch retains the original region bounds and indices.
    pub fn diff_batches(&self) -> impl Iterator<Item = BlockDiff> {
        batches(self.changes()).map(move |changes| BlockDiff {
            min: self.original.min,
            max: self.original.max,
            changes,
        })
    }

    /// Returns an iterator over batches of up to 65,536 pending conditional changes.
    ///
    /// Each batch retains the original region bounds and indices.
    pub fn conditional_diff_batches(&self) -> impl Iterator<Item = ConditionalBlockDiff> {
        batches(self.conditional_changes()).map(move |changes| ConditionalBlockDiff {
            min: self.original.min,
            max: self.original.max,
            changes,
        })
    }

    /// Returns a copy of the original region with all pending changes applied.
    ///
    /// Block entity indices still represent the original snapshot.
    #[must_use]
    pub fn to_region(&self) -> BlockRegion {
        let mut region = self.original.clone();

        for (&index, &state) in &self.changes {
            region.states[index as usize] = state;
        }

        region
    }
}
