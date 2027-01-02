use std::collections::HashSet;

use crate::{
    BlockBatchResult, BlockChange, BlockDiff, BlockPos, BlockRegion, ConditionalBlockChange,
    ConditionalBlockDiff, RegionError,
};

pub(super) const MAX_DIFF_CHANGES: usize = 65_536;

pub(super) fn batches<T>(mut changes: impl Iterator<Item = T>) -> impl Iterator<Item = Vec<T>> {
    std::iter::from_fn(move || {
        let batch: Vec<T> = changes.by_ref().take(MAX_DIFF_CHANGES).collect();

        (!batch.is_empty()).then_some(batch)
    })
}

impl BlockRegion {
    // Returns `(index, old state, new state)`
    fn changed_states<'a>(
        &'a self,
        other: &'a Self,
    ) -> Result<impl Iterator<Item = (u32, u16, u16)> + 'a, RegionError> {
        self.validate()?;
        other.validate()?;

        if self.min.x != other.min.x
            || self.min.y != other.min.y
            || self.min.z != other.min.z
            || self.max.x != other.max.x
            || self.max.y != other.max.y
            || self.max.z != other.max.z
        {
            return Err(RegionError::IncompatibleBounds);
        }

        Ok(self
            .states
            .iter()
            .zip(&other.states)
            .enumerate()
            .filter_map(|(index, (&before, &after))| {
                (before != after).then_some((index as u32, before, after))
            }))
    }

    /// Returns the block state changes needed to match `other`.
    ///
    /// Both regions must have the same bounds and differ in at most 65,536 block states.
    pub fn diff(&self, other: &Self) -> Result<BlockDiff, RegionError> {
        let changes: Vec<BlockChange> = self
            .changed_states(other)?
            .map(|(index, _, state)| BlockChange { index, state })
            .take(MAX_DIFF_CHANGES + 1)
            .collect();

        if changes.len() > MAX_DIFF_CHANGES {
            return Err(RegionError::TooManyChanges);
        }

        Ok(BlockDiff {
            min: self.min,
            max: self.max,
            changes,
        })
    }

    /// Returns the changes needed to match `other`, using this region's states as the expected values.
    ///
    /// Both regions must have the same bounds and differ in at most 65,536 block states.
    pub fn conditional_diff(&self, other: &Self) -> Result<ConditionalBlockDiff, RegionError> {
        let changes: Vec<ConditionalBlockChange> = self
            .changed_states(other)?
            .map(|(index, expected, state)| ConditionalBlockChange {
                index,
                expected,
                state,
            })
            .take(MAX_DIFF_CHANGES + 1)
            .collect();

        if changes.len() > MAX_DIFF_CHANGES {
            return Err(RegionError::TooManyChanges);
        }

        Ok(ConditionalBlockDiff {
            min: self.min,
            max: self.max,
            changes,
        })
    }

    /// Returns an iterator over batches of up to 65,536 block state changes from this region to `other`.
    ///
    /// Each batch retains the original region bounds and indices.
    pub fn diff_batches<'a>(
        &'a self,
        other: &'a Self,
    ) -> Result<impl Iterator<Item = BlockDiff> + 'a, RegionError> {
        let changes = self
            .changed_states(other)?
            .map(|(index, _, state)| BlockChange { index, state });

        Ok(batches(changes).map(move |changes| BlockDiff {
            min: self.min,
            max: self.max,
            changes,
        }))
    }

    /// Returns an iterator over batches of up to 65,536 conditional changes from this region to `other`.
    ///
    /// Each batch retains the original region bounds and indices.
    pub fn conditional_diff_batches<'a>(
        &'a self,
        other: &'a Self,
    ) -> Result<impl Iterator<Item = ConditionalBlockDiff> + 'a, RegionError> {
        let changes =
            self.changed_states(other)?
                .map(|(index, expected, state)| ConditionalBlockChange {
                    index,
                    expected,
                    state,
                });

        Ok(batches(changes).map(move |changes| ConditionalBlockDiff {
            min: self.min,
            max: self.max,
            changes,
        }))
    }

    fn validate_changes(
        &self,
        min: BlockPos,
        max: BlockPos,
        indices: impl ExactSizeIterator<Item = u32>,
    ) -> Result<(), RegionError> {
        self.validate()?;

        if self.min.x != min.x
            || self.min.y != min.y
            || self.min.z != min.z
            || self.max.x != max.x
            || self.max.y != max.y
            || self.max.z != max.z
        {
            return Err(RegionError::IncompatibleBounds);
        }

        if indices.len() > MAX_DIFF_CHANGES {
            return Err(RegionError::TooManyChanges);
        }

        let volume = self.volume();
        let mut seen = HashSet::with_capacity(indices.len());

        for index in indices {
            if index as usize >= volume {
                return Err(RegionError::OutOfBounds);
            }

            if !seen.insert(index) {
                return Err(RegionError::DuplicateIndex);
            }
        }

        Ok(())
    }

    /// Applies a diff to this region after validating all changes.
    pub fn apply_diff(&mut self, diff: &BlockDiff) -> Result<(), RegionError> {
        self.validate_changes(diff.min, diff.max, diff.changes.iter().map(|c| c.index))?;

        for change in &diff.changes {
            self.states[change.index as usize] = change.state;
        }

        Ok(())
    }

    /// Applies changes to this region where the current block state matches the expected state.
    ///
    /// Mismatched states are skipped and reported as conflicts.
    pub fn apply_if_unchanged(
        &mut self,
        diff: &ConditionalBlockDiff,
    ) -> Result<BlockBatchResult, RegionError> {
        self.validate_changes(diff.min, diff.max, diff.changes.iter().map(|c| c.index))?;

        let mut changed = 0;
        let mut unchanged = 0;
        let mut conflicts = vec![];

        for change in &diff.changes {
            let current = self.states[change.index as usize];
            if current != change.expected {
                conflicts.push(change.index);
            } else if current == change.state {
                unchanged += 1;
            } else {
                self.states[change.index as usize] = change.state;
                changed += 1;
            }
        }

        Ok(BlockBatchResult {
            changed,
            unchanged,
            conflicts,
            unavailable: vec![],
        })
    }
}

impl ConditionalBlockDiff {
    /// Returns a diff with the expected and new states swapped for each change.
    #[must_use]
    pub fn reversed(&self) -> Self {
        Self {
            min: self.min,
            max: self.max,
            changes: self
                .changes
                .iter()
                .map(|c| ConditionalBlockChange {
                    index: c.index,
                    expected: c.state,
                    state: c.expected,
                })
                .collect(),
        }
    }

    /// Returns a diff that reverses only the changes applied by this batch.
    ///
    /// The result must come from applying this exact diff.
    pub fn reversed_applied(&self, result: &BlockBatchResult) -> Result<Self, RegionError> {
        if self.changes.len() != result.total_count() {
            return Err(RegionError::InvalidBatchResult);
        }

        let mut failed = HashSet::with_capacity(result.failed_count());
        for &index in result.conflicts.iter().chain(&result.unavailable) {
            if !failed.insert(index) {
                return Err(RegionError::InvalidBatchResult);
            }
        }

        let mut changes = Vec::new();
        let mut unchanged = 0;

        for change in &self.changes {
            if failed.remove(&change.index) {
                continue;
            }

            if change.expected == change.state {
                unchanged += 1;
                continue;
            }

            changes.push(ConditionalBlockChange {
                index: change.index,
                expected: change.state,
                state: change.expected,
            });
        }

        if !failed.is_empty()
            || changes.len() != result.changed as usize
            || unchanged != result.unchanged
        {
            return Err(RegionError::InvalidBatchResult);
        }

        Ok(Self {
            min: self.min,
            max: self.max,
            changes,
        })
    }
}

impl BlockBatchResult {
    /// Returns whether the batch had no conflicts or unavailable indices.
    #[must_use]
    pub const fn is_success(&self) -> bool {
        self.conflicts.is_empty() && self.unavailable.is_empty()
    }

    /// Returns the number of conflicting or unavailable entries.
    #[must_use]
    pub const fn failed_count(&self) -> usize {
        self.conflicts.len() + self.unavailable.len()
    }

    /// Returns the total number of entries, including unchanged and failed entries.
    #[must_use]
    pub const fn total_count(&self) -> usize {
        self.failed_count()
            .saturating_add(self.changed as usize)
            .saturating_add(self.unchanged as usize)
    }
}
