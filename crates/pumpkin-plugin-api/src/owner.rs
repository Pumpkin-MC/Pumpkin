//! Which plugin of the component a call runs for.
//!
//! A component runs the plugin it is loaded as and any its loaders load. Everything a plugin
//! registers belongs to it, and goes away once its `on_unload` returns. The owner is set while the
//! host calls into that plugin and while one of its handlers runs, and only while that future is
//! polled, so callbacks that interleave keep their own owners.

use std::cell::Cell;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

/// Identifies one plugin of the component.
pub type OwnerId = u32;

/// The plugin the component is loaded as.
pub const MAIN: OwnerId = 0;

thread_local! {
    static CURRENT: Cell<OwnerId> = const { Cell::new(MAIN) };
}

/// The plugin the running code belongs to.
#[must_use]
pub fn current() -> OwnerId {
    CURRENT.with(Cell::get)
}

/// Runs `call` as `owner`.
pub fn scope_sync<R>(owner: OwnerId, call: impl FnOnce() -> R) -> R {
    let previous = CURRENT.with(|current| current.replace(owner));
    let result = call();
    CURRENT.with(|current| current.set(previous));
    result
}

/// Polls `future` as `owner`.
pub fn scope<F: Future>(owner: OwnerId, future: F) -> Scoped<F> {
    Scoped {
        owner,
        future: Box::pin(future),
    }
}

/// A future polled as one plugin, see [`scope`].
pub struct Scoped<F> {
    owner: OwnerId,
    future: Pin<Box<F>>,
}

impl<F: Future> Future for Scoped<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let owner = self.owner;
        scope_sync(owner, || self.future.as_mut().poll(cx))
    }
}
