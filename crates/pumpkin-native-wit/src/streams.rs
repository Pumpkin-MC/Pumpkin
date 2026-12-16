//! Streams a native guest writes and the host reads.
//!
//! A write completes before it returns: the items go straight to the reader's sink, or wait in
//! the stream until the host attaches one. So the guest never blocks on a stream and never needs
//! the waitable intrinsics. Reading a stream the host writes is not supported.

use std::any::Any;
use std::marker::PhantomData;
use std::sync::Mutex;

use crate::concurrent::active_plugin_id;

/// Canonical ABI copy results, as `stream.write` and friends return them.
const COMPLETED: u32 = 0;
const DROPPED: u32 = 1;
const CANCELLED: u32 = 2;

struct Pipe<T> {
    buffered: Vec<T>,
    sink: Option<Box<dyn FnMut(T) + Send>>,
}

struct Entry {
    plugin: u8,
    writable: bool,
    readable: bool,
    /// The host attached a sink, so the stream needs only the writable end.
    piped: bool,
    /// A `Pipe<T>` for the stream's payload type, made by the first write or `pipe`.
    pipe: Option<Box<dyn Any + Send>>,
}

/// Slot `n` holds the stream whose readable end is handle `2n + 2` and writable end `2n + 3`.
static TABLE: Mutex<Vec<Option<Entry>>> = Mutex::new(Vec::new());

fn lock() -> std::sync::MutexGuard<'static, Vec<Option<Entry>>> {
    TABLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

const fn slot(handle: u32) -> Option<usize> {
    match (handle / 2).checked_sub(1) {
        Some(slot) => Some(slot as usize),
        None => None,
    }
}

fn entry(table: &mut [Option<Entry>], handle: u32) -> Option<&mut Entry> {
    slot(handle)
        .and_then(|slot| table.get_mut(slot))
        .and_then(Option::as_mut)
}

fn pipe<T: Send + 'static>(entry: &mut Entry) -> &mut Pipe<T> {
    #[expect(
        clippy::expect_used,
        reason = "a stream's payload type is fixed by the function that made it"
    )]
    entry
        .pipe
        .get_or_insert_with(|| {
            Box::new(Pipe::<T> {
                buffered: Vec::new(),
                sink: None,
            })
        })
        .downcast_mut::<Pipe<T>>()
        .expect("stream used with two payload types")
}

/// Frees the slot once neither end is open.
fn release_if_closed(table: &mut [Option<Entry>], handle: u32) {
    if let Some(slot) = slot(handle)
        && table
            .get(slot)
            .and_then(Option::as_ref)
            .is_some_and(|entry| !entry.writable && (!entry.readable || entry.piped))
    {
        table[slot] = None;
    }
}

/// Answers the guest's `stream.new`: the writable handle in the high half, the readable in the low.
#[doc(hidden)]
#[expect(
    clippy::panic,
    reason = "a guest making a stream outside a call into it, or making 2^31 of them, is an unrecoverable ABI violation"
)]
pub extern "C" fn intrinsic_stream_new() -> u64 {
    let Some(plugin) = active_plugin_id() else {
        panic!("native WIT plugin created a stream outside a call into it");
    };
    let entry = Entry {
        plugin,
        writable: true,
        readable: true,
        piped: false,
        pipe: None,
    };
    let mut table = lock();
    let slot = if let Some(free) = table.iter().position(Option::is_none) {
        table[free] = Some(entry);
        free
    } else {
        table.push(Some(entry));
        table.len() - 1
    };
    let readable = u32::try_from(slot * 2 + 2)
        .unwrap_or_else(|_| panic!("native WIT plugins hold too many streams"));
    (u64::from(readable + 1) << 32) | u64::from(readable)
}

/// Answers the guest's `stream.write` with the items it lifted: hands them to the reader's sink,
/// or keeps them until the host attaches one.
#[doc(hidden)]
#[must_use]
pub fn stream_write<T: Send + 'static>(handle: u32, items: Vec<T>) -> u32 {
    let mut table = lock();
    let Some(entry) = entry(&mut table, handle) else {
        return DROPPED;
    };
    if !entry.readable {
        return DROPPED;
    }
    let count = u32::try_from(items.len()).unwrap_or(u32::MAX >> 4);
    let pipe = pipe::<T>(entry);
    match &mut pipe.sink {
        Some(sink) => items.into_iter().for_each(sink),
        None => pipe.buffered.extend(items),
    }
    (count << 4) | COMPLETED
}

/// Answers the guest's `stream.read`, which native plugins don't support.
#[doc(hidden)]
pub const extern "C" fn intrinsic_stream_read(_handle: u32, _ptr: *mut u8, _amount: usize) -> u32 {
    DROPPED
}

/// Answers `stream.cancel-read` and `stream.cancel-write`. Nothing is ever pending to cancel.
#[doc(hidden)]
#[must_use]
pub const extern "C" fn intrinsic_stream_cancel(_handle: u32) -> u32 {
    CANCELLED
}

/// Answers the guest's `stream.drop-writable`.
#[doc(hidden)]
pub extern "C" fn intrinsic_stream_drop_writable(handle: u32) {
    let mut table = lock();
    if let Some(entry) = entry(&mut table, handle) {
        entry.writable = false;
    }
    release_if_closed(&mut table, handle);
}

/// Answers the guest's `stream.drop-readable`.
#[doc(hidden)]
pub extern "C" fn intrinsic_stream_drop_readable(handle: u32) {
    let mut table = lock();
    if let Some(entry) = entry(&mut table, handle) {
        entry.readable = false;
    }
    release_if_closed(&mut table, handle);
}

/// Forgets every stream `plugin` made, for a plugin whose library is unloading.
#[doc(hidden)]
pub fn forget_streams(plugin: u8) {
    for slot in lock().iter_mut() {
        if slot.as_ref().is_some_and(|entry| entry.plugin == plugin) {
            *slot = None;
        }
    }
}

/// The readable end of a stream a native guest returned. The native counterpart of
/// `wasmtime::component::StreamReader`.
pub struct NativeStreamReader<T> {
    handle: u32,
    _payload: PhantomData<fn() -> T>,
}

impl<T: Send + 'static> NativeStreamReader<T> {
    #[doc(hidden)]
    #[must_use]
    pub const fn from_handle(handle: u32) -> Self {
        Self {
            handle,
            _payload: PhantomData,
        }
    }

    /// Calls `sink` with every item the guest has written and will write, each before the
    /// guest's write returns. The stream closes once the guest drops its writable end.
    pub fn pipe(self, sink: impl FnMut(T) + Send + 'static) {
        let handle = self.handle;
        std::mem::forget(self);
        let mut table = lock();
        let Some(entry) = entry(&mut table, handle) else {
            return;
        };
        let pipe = pipe::<T>(entry);
        let mut sink: Box<dyn FnMut(T) + Send> = Box::new(sink);
        std::mem::take(&mut pipe.buffered)
            .into_iter()
            .for_each(&mut sink);
        pipe.sink = Some(sink);
        entry.piped = true;
        release_if_closed(&mut table, handle);
    }
}

impl<T> Drop for NativeStreamReader<T> {
    fn drop(&mut self) {
        intrinsic_stream_drop_readable(self.handle);
    }
}
