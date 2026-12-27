use std::cell::RefCell;
use std::ops::{Deref, DerefMut};

pub use pumpkin_util::noise::volume::DensityVolume;

const BUFFER_SIZE_INCREMENT: usize = 16;
const MAX_REUSE_SIZE_FACTOR: usize = 2;
const MAX_POOLED_BUFFERS: usize = 1024;

thread_local! {
    static DENSITY_BUFFER_POOL: RefCell<Vec<Box<[f32]>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn clear_density_buffers() {
    DENSITY_BUFFER_POOL.with(|pool| pool.borrow_mut().clear());
}

fn take_best(
    pool: &mut Vec<Box<[f32]>>,
    min_capacity: usize,
    max_capacity: usize,
) -> Option<Box<[f32]>> {
    let mut best_index = None;
    let mut best_capacity = max_capacity + 1;
    for i in (0..pool.len()).rev() {
        let capacity = pool[i].len();
        if capacity == min_capacity {
            return Some(pool.remove(i));
        }
        if capacity > min_capacity && capacity < best_capacity {
            best_index = Some(i);
            best_capacity = capacity;
        }
    }
    best_index.map(|i| pool.remove(i))
}

/// Volumes come in many heights. Without this the pool would keep buffers for each of them.
fn drop_outgrown(pool: &mut Vec<Box<[f32]>>, min_capacity: usize) {
    let outgrown = |capacity: usize| {
        capacity < min_capacity && capacity * MAX_REUSE_SIZE_FACTOR >= min_capacity
    };
    if let Some(i) = pool.iter().rposition(|buffer| outgrown(buffer.len())) {
        pool.remove(i);
    }
}

pub struct DensityBuffer {
    values: Box<[f32]>,
    len: usize,
}

impl DensityBuffer {
    #[must_use]
    pub fn acquire(volume: &DensityVolume) -> Self {
        Self::with_len(volume.size())
    }

    #[must_use]
    pub fn with_len(len: usize) -> Self {
        let min_capacity = len.next_multiple_of(BUFFER_SIZE_INCREMENT);
        let values = DENSITY_BUFFER_POOL
            .with(|pool| {
                let pool = &mut pool.borrow_mut();
                let best = take_best(pool, min_capacity, min_capacity * MAX_REUSE_SIZE_FACTOR);
                if best.is_none() {
                    drop_outgrown(pool, min_capacity);
                }
                best
            })
            .unwrap_or_else(|| vec![0.0; min_capacity].into_boxed_slice());
        Self { values, len }
    }

    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.values.len()
    }
}

impl Deref for DensityBuffer {
    type Target = [f32];

    #[inline]
    fn deref(&self) -> &[f32] {
        &self.values[..self.len]
    }
}

impl DerefMut for DensityBuffer {
    #[inline]
    fn deref_mut(&mut self) -> &mut [f32] {
        &mut self.values[..self.len]
    }
}

impl Drop for DensityBuffer {
    fn drop(&mut self) {
        let values = std::mem::take(&mut self.values);
        DENSITY_BUFFER_POOL.with(|pool| {
            let mut pool = pool.borrow_mut();
            if pool.len() < MAX_POOLED_BUFFERS {
                pool.push(values);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_does_not_grow_with_the_number_of_heights() {
        clear_density_buffers();
        for height in (8..=384).step_by(8) {
            let _buffers = [(); 3].map(|()| DensityBuffer::with_len(16 * 16 * height));
        }
        let pooled = DENSITY_BUFFER_POOL.with(|pool| pool.borrow().len());
        assert_eq!(pooled, 3);
        clear_density_buffers();
    }
}
