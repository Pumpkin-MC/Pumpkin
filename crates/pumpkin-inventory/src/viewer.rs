use std::fmt;
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicU16, Ordering},
};

type ViewerChangeCallback = Arc<dyn Fn() + Send + Sync>;

pub struct ViewerCountTracker {
    pub position: pumpkin_util::math::position::BlockPos,
    pub old: AtomicU16,
    pub current: AtomicU16,
    on_change: RwLock<Option<ViewerChangeCallback>>,
}

impl fmt::Debug for ViewerCountTracker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ViewerCountTracker")
            .field("position", &self.position)
            .field("old", &self.old.load(Ordering::Relaxed))
            .field("current", &self.current.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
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
            on_change: RwLock::new(None),
        }
    }

    pub fn set_on_change(&self, callback: ViewerChangeCallback) {
        *self
            .on_change
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(callback);
        if self.has_pending_change() {
            self.notify_change();
        }
    }

    #[must_use]
    pub fn has_pending_change(&self) -> bool {
        self.current.load(Ordering::SeqCst) != self.old.load(Ordering::SeqCst)
    }

    fn notify_change(&self) {
        let callback = self
            .on_change
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    pub fn open_container(&self) -> bool {
        let opened = self.current.fetch_add(1, Ordering::SeqCst) == 0;
        self.notify_change();
        opened
    }

    pub fn close_container(&self) -> bool {
        let closed = self.current.fetch_sub(1, Ordering::SeqCst) == 1;
        self.notify_change();
        closed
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
