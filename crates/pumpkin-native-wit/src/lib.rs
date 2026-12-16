//! Native (`cdylib`) host runtime for WIT plugins.
//!
//! Pairs with [`pumpkin_native_wit_macro::bindgen`] to host native shared-library
//! guests built with `wit-bindgen` alongside WebAssembly components on the same
//! Wasmtime `Store` and `Host` trait implementations.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, OnceLock, Weak};

pub use libloading;
pub use pumpkin_native_wit_macro::bindgen;
pub use wasmtime;

pub mod concurrent;
mod guest_resources;
pub mod metadata;
mod streams;
pub use concurrent::{
    AccessorFuture, BoxedAccessorOp, ConcurrentBridge, ConcurrentBridgeGuard,
    ConcurrentImportGuard, ConcurrentStoreRunner, MAX_CONCURRENT_PLUGINS,
    concurrent_handle_is_borrow, concurrent_rep_to_borrow_handle, concurrent_rep_to_handle,
    enter_concurrent_import, enter_concurrent_import_for_plugin, install_concurrent_bridge,
    tagged_handle_plugin_id, tagged_handle_to_rep, with_concurrent_async, with_concurrent_sync,
};
pub use guest_resources::{
    GuestDtor, GuestResource, forget_guest_resources, guest_resource_drop, guest_resource_new,
    intrinsic_guest_resource_drop, intrinsic_guest_resource_rep, register_guest_dtor,
};
pub use metadata::{
    detect_native_wit_world_version, has_native_wit_world_symbol, validate_world_metadata,
};
pub use streams::{
    NativeStreamReader, forget_streams, intrinsic_stream_cancel, intrinsic_stream_drop_readable,
    intrinsic_stream_drop_writable, intrinsic_stream_new, intrinsic_stream_read, stream_write,
};

/// Exported by native WIT guest libraries to delegate to `wit_bindgen::rt::cabi_realloc`.
pub const CABI_REALLOC_SYMBOL: &[u8] = b"__pumpkin_native_wit_cabi_realloc\0";

/// Exported by native WIT guest libraries to delegate to `wit_bindgen::rt::register_import_resolver`.
pub const SET_IMPORT_RESOLVER_SYMBOL: &[u8] = b"__pumpkin_native_wit_set_import_resolver\0";

/// The guest's `cabi_realloc` entry point.
pub type CabiRealloc =
    unsafe extern "C" fn(old_ptr: *mut u8, old_len: usize, align: usize, new_len: usize) -> *mut u8;

/// Host callback supplied to the guest to resolve `(module, name)` UTF-8 import pairs.
pub type ImportResolverFn = unsafe extern "C" fn(
    ctx: *mut (),
    module_ptr: *const u8,
    module_len: usize,
    name_ptr: *const u8,
    name_len: usize,
) -> *mut ();

/// Guest entry point that installs a host [`ImportResolverFn`].
pub type SetImportResolverFn = unsafe extern "C" fn(resolver: ImportResolverFn, ctx: *mut ());

/// Guest entry point emitted by `wit-bindgen` returning `wit_component::metadata::encode` bytes.
pub type WorldMetadataFn = unsafe extern "C" fn(len: *mut usize) -> *const u8;

#[doc(hidden)]
#[expect(
    clippy::needless_pass_by_value,
    reason = "invoked directly with the boxed panic payload returned by std::panic::catch_unwind"
)]
pub fn ffi_panic_guard(payload: Box<dyn Any + Send>) -> ! {
    let msg = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "<non-string panic payload>".to_string());
    tracing::error!(panic = %msg, "fatal: native WIT plugin host call panicked");
    std::process::abort()
}

static LOADED_LIBRARIES: OnceLock<Mutex<HashMap<usize, Weak<libloading::Library>>>> =
    OnceLock::new();

/// Tracks loaded native dynamic library images by their static metadata address so duplicate or
/// Windows-retained images cannot run `init-plugin` twice in the same process.
#[doc(hidden)]
pub fn register_loaded_library(
    image_key: usize,
    lib: libloading::Library,
) -> wasmtime::Result<Arc<libloading::Library>> {
    let registry = LOADED_LIBRARIES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = registry
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.retain(|_, weak| weak.strong_count() > 0);
    if guard
        .get(&image_key)
        .is_some_and(|weak| weak.strong_count() > 0)
    {
        drop(lib);
        return Err(wasmtime::Error::msg(
            "native WIT plugin library is already loaded in this process",
        ));
    }
    let arc = Arc::new(lib);
    guard.insert(image_key, Arc::downgrade(&arc));
    Ok(arc)
}

thread_local! {
    static ALLOCATOR: Cell<Option<CabiRealloc>> = const { Cell::new(None) };
    static HOST_TRAP: RefCell<Option<wasmtime::Error>> = const { RefCell::new(None) };
    static ASYNC_CONTEXT_0: Cell<*mut u8> = const { Cell::new(std::ptr::null_mut()) };
    static TASK_RETURN_VALUE: RefCell<Option<Box<dyn Any>>> = const { RefCell::new(None) };
}

/// Saves and restores per-export thread-local trap and async state across reentrant calls.
#[doc(hidden)]
pub struct NativeExportGuard {
    prev_trap: Option<wasmtime::Error>,
    prev_ctx: *mut u8,
    prev_return: Option<Box<dyn Any>>,
    _not_send: PhantomData<*const ()>,
}

impl Drop for NativeExportGuard {
    fn drop(&mut self) {
        HOST_TRAP.with(|cell| *cell.borrow_mut() = self.prev_trap.take());
        ASYNC_CONTEXT_0.set(self.prev_ctx);
        TASK_RETURN_VALUE.with(|cell| *cell.borrow_mut() = self.prev_return.take());
    }
}

/// Enters a native WIT export scope with a clean trap and async context state.
#[doc(hidden)]
#[must_use]
pub fn begin_native_export() -> NativeExportGuard {
    let prev_trap = HOST_TRAP.with(|cell| cell.borrow_mut().take());
    let prev_ctx = ASYNC_CONTEXT_0.replace(std::ptr::null_mut());
    let prev_return = TASK_RETURN_VALUE.with(|cell| cell.borrow_mut().take());
    NativeExportGuard {
        prev_trap,
        prev_ctx,
        prev_return,
        _not_send: PhantomData,
    }
}

/// Records the first host import error for the active native WIT export without unwinding.
#[doc(hidden)]
pub fn record_host_trap(error: wasmtime::Error) {
    HOST_TRAP.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(error);
        }
    });
}

/// Returns whether a trappable host import has already failed during the current native export.
#[doc(hidden)]
#[must_use]
pub fn has_host_trap() -> bool {
    HOST_TRAP.with(|cell| cell.borrow().is_some())
}

/// Takes any recorded host import error from the active native export.
#[doc(hidden)]
#[must_use]
pub fn take_host_trap() -> Option<wasmtime::Error> {
    HOST_TRAP.with(|cell| cell.borrow_mut().take())
}

/// Stores the lifted `[task-return]` value produced by an async-lifted native guest export.
#[doc(hidden)]
pub fn set_task_return_value<T: 'static>(value: T) {
    TASK_RETURN_VALUE.with(|cell| {
        *cell.borrow_mut() = Some(Box::new(value));
    });
}

/// Retrieves the `[task-return]` value after an async-lifted native guest export exits.
#[doc(hidden)]
pub fn take_task_return_value<T: 'static>(export_name: &str) -> wasmtime::Result<T> {
    let boxed = TASK_RETURN_VALUE
        .with(|cell| cell.borrow_mut().take())
        .ok_or_else(|| {
            wasmtime::Error::msg(format!(
                "native WIT async export `{export_name}` exited without calling task.return"
            ))
        })?;
    boxed.downcast::<T>().map(|b| *b).map_err(|_| {
        wasmtime::Error::msg(format!(
            "native WIT async export `{export_name}` produced an unexpected task.return type"
        ))
    })
}

/// `wit-bindgen` canonical ABI `[context-get-0]` intrinsic for native async exports.
#[doc(hidden)]
#[must_use]
pub unsafe extern "C" fn intrinsic_context_get_0() -> *mut u8 {
    ASYNC_CONTEXT_0.get()
}

/// `wit-bindgen` canonical ABI `[context-set-0]` intrinsic for native async exports.
#[doc(hidden)]
pub unsafe extern "C" fn intrinsic_context_set_0(ptr: *mut u8) {
    ASYNC_CONTEXT_0.set(ptr);
}

/// `wit-bindgen` canonical ABI `[task-cancel]` intrinsic for native async exports.
#[doc(hidden)]
pub const extern "C" fn intrinsic_task_cancel() {}

/// `wit-bindgen` canonical ABI `[thread-yield]` intrinsic for native async exports.
#[doc(hidden)]
#[must_use]
pub const extern "C" fn intrinsic_thread_yield() -> bool {
    false
}

/// `wit-bindgen` canonical ABI `[backpressure-inc]` / `[backpressure-dec]` stub.
#[doc(hidden)]
pub const extern "C" fn intrinsic_backpressure() {}

/// `wit-bindgen` canonical ABI `[subtask-drop]` intrinsic stub.
#[doc(hidden)]
pub const extern "C" fn intrinsic_subtask_drop(_handle: u32) {}

/// `wit-bindgen` canonical ABI `[subtask-cancel]` intrinsic returning `STATUS_RETURNED`.
#[doc(hidden)]
#[must_use]
pub const extern "C" fn intrinsic_subtask_cancel(_handle: u32) -> u32 {
    2
}

/// Restores the thread-local guest allocator on drop.
#[doc(hidden)]
pub struct AllocatorGuard {
    prev: Option<CabiRealloc>,
    _not_send: PhantomData<*const ()>,
}

impl Drop for AllocatorGuard {
    fn drop(&mut self) {
        ALLOCATOR.set(self.prev);
    }
}

/// Installs the guest plugin's `cabi_realloc` on the current thread until the guard drops.
#[doc(hidden)]
#[must_use]
pub fn install_allocator(realloc: CabiRealloc) -> AllocatorGuard {
    AllocatorGuard {
        prev: ALLOCATOR.replace(Some(realloc)),
        _not_send: PhantomData,
    }
}

/// Allocates zeroed memory in the currently active native guest's allocator.
///
/// # Safety
/// Must be called while a valid guest [`CabiRealloc`] is installed on the current thread.
#[doc(hidden)]
#[must_use]
#[expect(
    clippy::expect_used,
    reason = "invoked only inside generated FFI lowering paths where a missing allocator or OOM is unrecoverable"
)]
pub unsafe fn abi_alloc(size: usize, align: usize) -> *mut u8 {
    if size == 0 {
        return std::ptr::without_provenance_mut(align);
    }
    let realloc = ALLOCATOR.get().expect(
        "a value was lowered for a native WIT plugin with no plugin allocator installed on this \
         thread; calls into a native plugin must happen through a generated `call_*` method",
    );
    // SAFETY: `realloc` was resolved from the loaded guest library's `cabi_realloc` export and
    // is called with the Canonical ABI fresh-allocation contract `(null, 0, align, size)`.
    let ptr = unsafe { realloc(std::ptr::null_mut(), 0, align, size) };
    assert!(
        !ptr.is_null(),
        "the native WIT plugin's cabi_realloc failed to allocate {size} bytes (align {align})"
    );
    // SAFETY: `realloc` returned a valid, writable buffer of `size` bytes.
    unsafe { std::ptr::write_bytes(ptr, 0, size) };
    ptr
}

/// Allocates memory in the active native guest's allocator and copies `bytes` into it.
///
/// # Safety
/// Must be called while a valid guest [`CabiRealloc`] is installed on the current thread.
#[doc(hidden)]
#[must_use]
pub unsafe fn abi_alloc_copy(bytes: &[u8], align: usize) -> *mut u8 {
    if bytes.is_empty() {
        return std::ptr::without_provenance_mut(align);
    }
    // SAFETY: Caller guarantees an active guest allocator is installed on this thread.
    let ptr = unsafe { abi_alloc(bytes.len(), align) };
    // SAFETY: `ptr` is freshly allocated for `bytes.len()` bytes and does not overlap `bytes`.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    ptr
}

/// Runs a synchronous native guest export without starving a multi-threaded Tokio worker.
#[doc(hidden)]
pub fn run_export<R>(f: impl FnOnce() -> R) -> R {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

/// Drives an async Wasmtime `Host` trait future from a synchronous native import callback.
#[doc(hidden)]
#[expect(
    clippy::panic,
    reason = "blocking a current-thread Tokio reactor would deadlock any async Host future"
)]
pub fn block_on<F: Future>(fut: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| handle.block_on(fut))
        }
        Ok(_) => panic!(
            "pumpkin-native-wit cannot run async Host callbacks on a current-thread Tokio \
             runtime; use the multi-threaded runtime flavor"
        ),
        Err(_) => fallback_runtime().block_on(fut),
    }
}

#[expect(
    clippy::expect_used,
    reason = "fallback Tokio runtime initialization failure is unrecoverable"
)]
fn fallback_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("failed to start fallback Tokio runtime for pumpkin-native-wit")
    })
}

#[cfg(test)]
mod tests {
    use super::{abi_alloc_copy, install_allocator};
    use std::alloc::{Layout, alloc, dealloc, realloc};

    unsafe extern "C" fn test_cabi_realloc(
        old_ptr: *mut u8,
        old_len: usize,
        align: usize,
        new_len: usize,
    ) -> *mut u8 {
        if old_len == 0 {
            if new_len == 0 {
                return std::ptr::without_provenance_mut(align);
            }
            // SAFETY: Test allocator mirrors `wit_bindgen::rt::cabi_realloc`.
            let layout = unsafe { Layout::from_size_align_unchecked(new_len, align) };
            // SAFETY: `new_len > 0` and `align` is a power of two.
            unsafe { alloc(layout) }
        } else {
            // SAFETY: Test allocator mirrors `wit_bindgen::rt::cabi_realloc`.
            let layout = unsafe { Layout::from_size_align_unchecked(old_len, align) };
            // SAFETY: `old_ptr` was allocated with `layout`.
            unsafe { realloc(old_ptr, layout, new_len) }
        }
    }

    #[test]
    fn abi_alloc_copy_uses_guest_allocator() {
        let _guard = install_allocator(test_cabi_realloc);
        let payload = b"hello native wit";
        // SAFETY: Test allocator is installed above.
        let ptr = unsafe { abi_alloc_copy(payload, 1) };
        // SAFETY: `ptr` points to `payload.len()` initialized bytes from `test_cabi_realloc`.
        let slice = unsafe { std::slice::from_raw_parts(ptr, payload.len()) };
        assert_eq!(slice, payload);
        // SAFETY: Allocated via `test_cabi_realloc` with `(payload.len(), 1)`.
        unsafe { dealloc(ptr, Layout::from_size_align_unchecked(payload.len(), 1)) };
    }
}
