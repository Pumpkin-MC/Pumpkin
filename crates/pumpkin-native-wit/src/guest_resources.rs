//! Resources a native guest defines and exports.
//!
//! As in the canonical ABI, an owned resource crosses as a 32-bit handle and a borrow as the
//! guest's rep. A native guest's rep is a pointer, kept here under its handle.

use std::sync::Mutex;

use crate::concurrent::active_plugin_id;

/// A guest's `[dtor]` export for one of its resource types.
pub type GuestDtor = unsafe extern "C" fn(rep: *mut u8);

/// An owned handle to a resource a native guest exports.
///
/// The native counterpart of `wasmtime::component::ResourceAny`. Dropping it does nothing: the
/// plugin's `drop_guest_resource` releases it, which runs the guest's destructor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GuestResource(u32);

impl GuestResource {
    #[doc(hidden)]
    #[must_use]
    pub const fn from_handle(handle: u32) -> Self {
        Self(handle)
    }

    /// The handle the guest knows this resource by.
    #[must_use]
    pub const fn handle(self) -> u32 {
        self.0
    }
}

struct Entry {
    rep: usize,
    plugin: u8,
    /// The resource type, as `module#name`.
    resource: &'static str,
}

/// Slot `n` holds handle `n + 1`, so handle 0 never names a resource.
static TABLE: Mutex<Vec<Option<Entry>>> = Mutex::new(Vec::new());

/// Each loaded plugin's destructors, by resource type.
static DTORS: Mutex<Vec<(u8, &'static str, GuestDtor)>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Records the destructor `plugin` exports for `resource`, given as `module#name`.
#[doc(hidden)]
pub fn register_guest_dtor(plugin: u8, resource: &'static str, dtor: GuestDtor) {
    let mut dtors = lock(&DTORS);
    dtors.retain(|(p, r, _)| (*p, *r) != (plugin, resource));
    dtors.push((plugin, resource, dtor));
}

/// Forgets everything `plugin` left in the table, for a plugin whose library is unloading.
#[doc(hidden)]
pub fn forget_guest_resources(plugin: u8) {
    lock(&DTORS).retain(|(p, ..)| *p != plugin);
    for slot in lock(&TABLE).iter_mut() {
        if slot.as_ref().is_some_and(|entry| entry.plugin == plugin) {
            *slot = None;
        }
    }
}

/// Answers the guest's `[resource-new]` for `resource`: stores `rep` and returns its handle.
#[doc(hidden)]
#[expect(
    clippy::panic,
    reason = "a guest making a resource outside a call into it, or making 2^32 of them, is an unrecoverable ABI violation"
)]
pub fn guest_resource_new(rep: *mut u8, resource: &'static str) -> u32 {
    let Some(plugin) = active_plugin_id() else {
        panic!("native WIT plugin created a `{resource}` outside a call into it");
    };
    let entry = Entry {
        rep: rep.expose_provenance(),
        plugin,
        resource,
    };
    let mut table = lock(&TABLE);
    let index = if let Some(free) = table.iter().position(Option::is_none) {
        table[free] = Some(entry);
        free
    } else {
        table.push(Some(entry));
        table.len() - 1
    };
    u32::try_from(index + 1)
        .unwrap_or_else(|_| panic!("native WIT plugins hold too many `{resource}` resources"))
}

/// Answers the guest's `[resource-rep]`.
#[doc(hidden)]
#[expect(
    clippy::panic,
    reason = "a guest naming a handle it doesn't have is an unrecoverable ABI violation"
)]
pub extern "C" fn intrinsic_guest_resource_rep(handle: i32) -> *mut u8 {
    let table = lock(&TABLE);
    let entry = (handle as u32)
        .checked_sub(1)
        .and_then(|index| table.get(index as usize))
        .and_then(Option::as_ref);
    let Some(entry) = entry else {
        panic!("native WIT plugin asked for the rep of unknown resource handle {handle}");
    };
    std::ptr::with_exposed_provenance_mut(entry.rep)
}

/// Answers the guest's `[resource-drop]`, which runs the resource's destructor.
#[doc(hidden)]
pub extern "C" fn intrinsic_guest_resource_drop(handle: i32) {
    let _ = guest_resource_drop(handle as u32);
}

/// Releases `handle` and runs its destructor in the guest. Returns `false` for an unknown handle.
/// The caller must have the plugin's export scope installed, since the destructor is guest code.
#[doc(hidden)]
#[must_use]
pub fn guest_resource_drop(handle: u32) -> bool {
    let entry = handle
        .checked_sub(1)
        .and_then(|index| lock(&TABLE).get_mut(index as usize).and_then(Option::take));
    let Some(entry) = entry else {
        return false;
    };
    let dtor = lock(&DTORS)
        .iter()
        .find(|(p, r, _)| (*p, *r) == (entry.plugin, entry.resource))
        .map(|(.., dtor)| *dtor);
    if let Some(dtor) = dtor {
        // SAFETY: `dtor` is the guest's `[dtor]` export for this resource type and `rep` the
        // pointer its `[resource-new]` stored, released exactly once since the entry is taken.
        unsafe { dtor(std::ptr::with_exposed_provenance_mut(entry.rep)) };
    }
    true
}
