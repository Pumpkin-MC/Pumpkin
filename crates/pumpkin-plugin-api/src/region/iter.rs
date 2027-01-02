use crate::{BlockPos, BlockRegion};

fn positions_between(min: BlockPos, max: BlockPos) -> impl Iterator<Item = BlockPos> {
    (min.y..max.y).flat_map(move |y| {
        (min.z..max.z).flat_map(move |z| (min.x..max.x).map(move |x| BlockPos { x, y, z }))
    })
}

impl BlockRegion {
    /// Returns an iterator over the absolute world positions of all blocks in the region.
    ///
    /// Positions are yielded in the same order as the block states, with X changing
    /// fastest, followed by Z and then Y.
    pub fn positions(&self) -> impl Iterator<Item = BlockPos> + use<> {
        positions_between(self.min, self.max)
    }

    fn positions_relative(&self) -> impl Iterator<Item = BlockPos> + use<> {
        positions_between(
            BlockPos { x: 0, y: 0, z: 0 },
            BlockPos {
                x: self.max.x.checked_sub(self.min.x).unwrap_or_default(),
                y: self.max.y.checked_sub(self.min.y).unwrap_or_default(),
                z: self.max.z.checked_sub(self.min.z).unwrap_or_default(),
            },
        )
    }

    /// Returns an iterator over absolute world positions and their corresponding block states.
    pub fn iter(&self) -> impl Iterator<Item = (BlockPos, u16)> {
        self.positions().zip(self.states.iter().copied())
    }

    /// Returns an iterator over absolute world positions and mutable references to their
    /// corresponding block states.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (BlockPos, &mut u16)> {
        self.positions().zip(self.states.iter_mut())
    }

    /// Returns an iterator over region-relative positions and their corresponding block states.
    pub fn iter_relative(&self) -> impl Iterator<Item = (BlockPos, u16)> {
        self.positions_relative().zip(self.states.iter().copied())
    }

    /// Returns an iterator over region-relative positions and mutable references to their
    /// corresponding block states.
    pub fn iter_relative_mut(&mut self) -> impl Iterator<Item = (BlockPos, &mut u16)> {
        self.positions_relative().zip(self.states.iter_mut())
    }

    /// Returns an iterator over the absolute world positions of block entities
    /// present when the region was captured.
    ///
    /// Local modifications to block states do not update these positions.
    pub fn block_entity_positions(&self) -> impl Iterator<Item = BlockPos> {
        self.block_entities
            .iter()
            .filter_map(|&index| self.position_of(index as usize))
    }

    fn layer_range(&self, y: i32) -> Option<std::ops::Range<usize>> {
        let start = self.index_of(BlockPos {
            x: self.min.x,
            y,
            z: self.min.z,
        })?;
        let end = start.checked_add((self.width() as usize).checked_mul(self.depth() as usize)?)?;
        Some(start..end)
    }

    /// Returns a slice of block states at the specified absolute Y coordinate.
    ///
    /// States are ordered with X changing fastest, followed by Z.
    #[must_use]
    pub fn layer(&self, y: i32) -> Option<&[u16]> {
        self.states.get(self.layer_range(y)?)
    }

    /// Returns a mutable slice of block states at the specified absolute Y coordinate.
    ///
    /// States are ordered with X changing fastest, followed by Z.
    #[must_use]
    pub fn layer_mut(&mut self, y: i32) -> Option<&mut [u16]> {
        let range = self.layer_range(y)?;
        self.states.get_mut(range)
    }

    /// Returns an iterator over the block states at the specified absolute X and Z
    /// coordinates, from the bottom of the region to the top.
    #[must_use]
    pub fn column(&self, x: i32, z: i32) -> Option<impl Iterator<Item = u16>> {
        let volume = self.volume();
        if volume == 0 || self.states.len() != volume {
            return None;
        }
        let start = self.index_of(BlockPos {
            x,
            y: self.min.y,
            z,
        })?;
        let step = (self.width() as usize).checked_mul(self.depth() as usize)?;
        Some(
            self.states
                .get(start..)?
                .iter()
                .step_by(step)
                .copied()
                .take(self.height() as usize),
        )
    }
}
