//! The handler objects v0.3 plugins write to their `plugin.handlers` stream.
//!
//! The host owns them, calls them by the id the plugin registered them under, and drops them once
//! nothing can call them any more, which runs the plugin's destructor.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll};

use pumpkin_native_wit::GuestResource;
use wasmtime::StoreContextMut;
use wasmtime::component::{ResourceAny, Source, StreamConsumer, StreamResult};

use crate::PluginInstance;
use crate::bindings::exports::pumpkin::plugin::handlers::{
    Handler as WasmHandler, NewHandler as WasmNewHandler,
};
use crate::state::PluginHostState;

/// A native plugin's `new-handler`, whose objects cross as guest handles.
pub struct NativeNewHandler {
    pub id: u32,
    pub handler: NativeHandler,
}

/// A native plugin's `handler`.
pub enum NativeHandler {
    Event(GuestResource),
    Command(GuestResource),
    Suggestion(GuestResource),
    Task(GuestResource),
    AiGoal(GuestResource),
    ChunkGenerator(GuestResource),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandlerKind {
    Event,
    Command,
    Suggestion,
    Task,
    AiGoal,
    ChunkGenerator,
}

#[derive(Clone, Copy)]
pub enum HandlerObject {
    Wasm(ResourceAny),
    Native(GuestResource),
}

impl From<WasmHandler> for (HandlerKind, HandlerObject) {
    fn from(handler: WasmHandler) -> Self {
        let (kind, object) = match handler {
            WasmHandler::Event(object) => (HandlerKind::Event, object),
            WasmHandler::Command(object) => (HandlerKind::Command, object),
            WasmHandler::Suggestion(object) => (HandlerKind::Suggestion, object),
            WasmHandler::Task(object) => (HandlerKind::Task, object),
            WasmHandler::AiGoal(object) => (HandlerKind::AiGoal, object),
            WasmHandler::ChunkGenerator(object) => (HandlerKind::ChunkGenerator, object),
        };
        (kind, HandlerObject::Wasm(object))
    }
}

impl From<NativeHandler> for (HandlerKind, HandlerObject) {
    fn from(handler: NativeHandler) -> Self {
        let (kind, object) = match handler {
            NativeHandler::Event(object) => (HandlerKind::Event, object),
            NativeHandler::Command(object) => (HandlerKind::Command, object),
            NativeHandler::Suggestion(object) => (HandlerKind::Suggestion, object),
            NativeHandler::Task(object) => (HandlerKind::Task, object),
            NativeHandler::AiGoal(object) => (HandlerKind::AiGoal, object),
            NativeHandler::ChunkGenerator(object) => (HandlerKind::ChunkGenerator, object),
        };
        (kind, HandlerObject::Native(object))
    }
}

struct Entry {
    kind: HandlerKind,
    object: HandlerObject,
    /// The plugin whose stream it came from: `None` for the one the component is loaded as.
    owner: Option<PluginInstance>,
    in_flight: u32,
    released: bool,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<u32, Entry>,
    /// Objects released during a call into the plugin, dropped once that call returns.
    pending_drops: Vec<HandlerObject>,
}

/// Every handler object of one store, by id.
#[derive(Default)]
pub struct HandlerTable {
    inner: Mutex<Inner>,
}

impl HandlerTable {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps a handler `owner` wrote to its stream.
    pub fn insert(
        &self,
        owner: Option<PluginInstance>,
        id: u32,
        (kind, object): (HandlerKind, HandlerObject),
    ) {
        let mut inner = self.lock();
        let entry = Entry {
            kind,
            object,
            owner,
            in_flight: 0,
            released: false,
        };
        if let Some(old) = inner.entries.insert(id, entry) {
            tracing::warn!(
                id,
                "Plugin wrote two handlers with the same id; keeping the new one"
            );
            if old.in_flight == 0 {
                inner.pending_drops.push(old.object);
            }
        }
    }

    /// Whether `id` names a handler of `kind` that hasn't been released.
    #[must_use]
    pub fn contains(&self, id: u32, kind: HandlerKind) -> bool {
        self.lock()
            .entries
            .get(&id)
            .is_some_and(|entry| entry.kind == kind && !entry.released)
    }

    /// Starts a call on `id`'s object, if it is a handler of `kind` that hasn't been released.
    /// Every `Some` must be paired with [`Self::end`].
    #[must_use]
    pub fn begin(&self, id: u32, kind: HandlerKind) -> Option<HandlerObject> {
        let mut inner = self.lock();
        let entry = inner.entries.get_mut(&id)?;
        if entry.kind != kind || entry.released {
            return None;
        }
        entry.in_flight += 1;
        Some(entry.object)
    }

    /// Ends a call begun with [`Self::begin`]. Returns the object if it was released meanwhile
    /// and this was its last call, for the caller to drop.
    #[must_use]
    pub fn end(&self, id: u32) -> Option<HandlerObject> {
        let mut inner = self.lock();
        let entry = inner.entries.get_mut(&id)?;
        entry.in_flight = entry.in_flight.saturating_sub(1);
        if entry.released && entry.in_flight == 0 {
            return inner.entries.remove(&id).map(|entry| entry.object);
        }
        None
    }

    /// Stops dispatching to `id`. Its object is dropped after the call into the plugin that
    /// released it returns, or after its last running call ends.
    pub fn release(&self, id: u32) {
        let mut inner = self.lock();
        let Some(entry) = inner.entries.get_mut(&id) else {
            return;
        };
        entry.released = true;
        if entry.in_flight == 0
            && let Some(entry) = inner.entries.remove(&id)
        {
            inner.pending_drops.push(entry.object);
        }
    }

    /// Releases every handler `owner` wrote, as [`Self::release`] does.
    pub fn release_owner(&self, owner: Option<PluginInstance>) {
        let inner = self.lock();
        let ids: Vec<u32> = inner
            .entries
            .iter()
            .filter(|(_, entry)| entry.owner == owner)
            .map(|(id, _)| *id)
            .collect();
        drop(inner);
        for id in ids {
            self.release(id);
        }
    }

    /// The objects released and waiting to be dropped.
    #[must_use]
    pub fn take_pending_drops(&self) -> Vec<HandlerObject> {
        std::mem::take(&mut self.lock().pending_drops)
    }
}

/// Moves every handler a Wasm plugin writes into the store's table.
pub struct WasmHandlerConsumer {
    pub owner: Option<PluginInstance>,
}

impl StreamConsumer<PluginHostState> for WasmHandlerConsumer {
    type Item = WasmNewHandler;

    fn poll_consume(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        mut store: StoreContextMut<PluginHostState>,
        mut source: Source<'_, WasmNewHandler>,
        _finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let mut items = Vec::with_capacity(source.remaining(&mut store)?);
        source.read(&mut store, &mut items)?;
        let table = std::sync::Arc::clone(&store.data().handlers);
        for item in items {
            table.insert(self.owner, item.id, item.handler.into());
        }
        Poll::Ready(Ok(StreamResult::Completed))
    }
}
