//! Per-column values sampled for a chunk plus a border, for lookups that cross the chunk edge.

/// Values sampled for each column of a chunk plus a `pad`-wide border around it, so slopes,
/// neighbour checks and blends see the neighbouring chunks' columns at the chunk edge.
///
/// Coordinates are chunk-local: `0..16` is the chunk itself and `-pad..16 + pad` is sampled.
/// Lookups outside that range are clamped to the nearest sampled column.
#[derive(Debug, Clone)]
pub struct PaddedColumns<T> {
    pad: u8,
    side: usize,
    values: Vec<T>,
}

impl<T> PaddedColumns<T> {
    /// Samples `sample(world_x, world_z)` for every column of chunk `(chunk_x, chunk_z)` and
    /// a `pad`-wide border, `(16 + 2 * pad)^2` calls in total.
    pub fn sample<F>(chunk_x: i32, chunk_z: i32, pad: u8, mut sample: F) -> Self
    where
        F: FnMut(i32, i32) -> T,
    {
        let side = 16 + 2 * usize::from(pad);
        let base_x = i64::from(chunk_x.saturating_mul(16));
        let base_z = i64::from(chunk_z.saturating_mul(16));
        let pad_i64 = i64::from(pad);
        let mut values = Vec::with_capacity(side * side);
        for x in 0..side {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "clamped to i32::MIN..=i32::MAX"
            )]
            let wx = (base_x + x as i64 - pad_i64).clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                as i32;
            for z in 0..side {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "clamped to i32::MIN..=i32::MAX"
                )]
                let wz = (base_z + z as i64 - pad_i64)
                    .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                    as i32;
                values.push(sample(wx, wz));
            }
        }
        Self { pad, side, values }
    }

    /// Border width on each side.
    #[must_use]
    pub const fn pad(&self) -> u8 {
        self.pad
    }

    /// Value at chunk-local `(x, z)`, clamped to the sampled range.
    #[must_use]
    pub fn get(&self, x: i32, z: i32) -> &T {
        &self.values[self.axis(x) * self.side + self.axis(z)]
    }

    /// The chunk's own 256 columns mapped through `f`, in `[x * 16 + z]` order.
    pub fn center<U>(&self, mut f: impl FnMut(&T) -> U) -> [U; 256] {
        #[expect(clippy::cast_possible_wrap, reason = "i is below 256")]
        std::array::from_fn(|i| f(self.get((i / 16) as i32, (i % 16) as i32)))
    }

    /// Largest absolute difference of `height` between the column at `(x, z)` and its four
    /// direct neighbours. Neighbours outside the sampled range count as the nearest sampled one.
    pub fn max_step(&self, x: i32, z: i32, mut height: impl FnMut(&T) -> i32) -> u32 {
        let here = height(self.get(x, z));
        [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .into_iter()
            .map(|(dx, dz)| {
                here.abs_diff(height(self.get(x.saturating_add(dx), z.saturating_add(dz))))
            })
            .max()
            .unwrap_or(0)
    }

    fn axis(&self, v: i32) -> usize {
        let shifted = i64::from(v) + i64::from(self.pad);
        #[expect(clippy::cast_possible_truncation, reason = "clamped to 0..side")]
        let index = shifted.clamp(0, self.side as i64 - 1) as usize;
        index
    }
}
