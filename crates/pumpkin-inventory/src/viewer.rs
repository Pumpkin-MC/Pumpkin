use std::sync::atomic::{AtomicU16, Ordering};

#[derive(Debug)]
pub struct ViewerCountTracker {
    pub position: pumpkin_util::math::position::BlockPos,
    pub old: AtomicU16,
    pub current: AtomicU16,
}

impl Default for ViewerCountTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewerCountTracker {
    #[must_use]
    pub const fn new() -> Self {
        Self::at(pumpkin_util::math::position::BlockPos::ZERO)
    }

    #[must_use]
    pub const fn at(position: pumpkin_util::math::position::BlockPos) -> Self {
        Self {
            position,
            old: AtomicU16::new(0),
            current: AtomicU16::new(0),
        }
    }

    pub fn open_container(&self) -> bool {
        self.current.fetch_add(1, Ordering::Relaxed) == 0
    }

    pub fn close_container(&self) -> bool {
        self.current.fetch_sub(1, Ordering::Relaxed) == 1
    }

    pub fn change(&self, opening: bool, notify: &mut dyn FnMut(&Self)) {
        let transition = if opening {
            self.open_container()
        } else {
            self.close_container()
        };
        if transition {
            notify(self);
        }
    }

    /// Returns the current number of players viewing this container
    pub fn get_viewer_count(&self) -> u16 {
        self.current.load(Ordering::Relaxed)
    }
}
