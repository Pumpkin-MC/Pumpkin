//! Registry entries such as sounds, particles and entity types.
//!
//! The API passes these as ids the server assigns at runtime. Each registry has an enum here
//! with the entries this SDK was built with, plus `Other` for any other key, such as one a
//! datapack adds. A value resolves to its id on first use and keeps it; a key the server does not
//! know logs a warning once, and the call that needed it does nothing.
//!
//! Every enum converts from a `&str` or `String` key, with or without the `minecraft:` namespace.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

mod generated;
pub use generated::*;

use crate::wit::pumpkin::plugin::registry;

/// An id the server assigned to a registry entry.
pub type RegistryId = registry::RegistryId;

const UNRESOLVED: u32 = u32::MAX;
const UNKNOWN: u32 = u32::MAX - 1;

/// The ids of one enum's variants, resolved on first use.
#[doc(hidden)]
pub struct IdCache {
    ids: OnceLock<Box<[AtomicU32]>>,
    indices: OnceLock<HashMap<&'static str, usize>>,
}

impl IdCache {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            ids: OnceLock::new(),
            indices: OnceLock::new(),
        }
    }

    /// The id of the variant at `index` of `keys`.
    pub fn id(&self, registry: &str, keys: &[&str], index: usize) -> Option<RegistryId> {
        let ids = self
            .ids
            .get_or_init(|| keys.iter().map(|_| AtomicU32::new(UNRESOLVED)).collect());
        let slot = &ids[index];
        match slot.load(Ordering::Relaxed) {
            UNKNOWN => None,
            UNRESOLVED => {
                let id = registry::resolve(registry, keys[index]);
                if id.is_none() {
                    tracing::warn!("The server has no {} in {registry}", keys[index]);
                }
                slot.store(id.unwrap_or(UNKNOWN), Ordering::Relaxed);
                id
            }
            id => Some(id),
        }
    }

    /// The position of `key` in `keys`.
    pub fn index_of(&self, keys: &'static [&'static str], key: &str) -> Option<usize> {
        self.indices
            .get_or_init(|| keys.iter().enumerate().map(|(i, k)| (*k, i)).collect())
            .get(key)
            .copied()
    }
}

impl Default for IdCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Resolves a key no enum variant lists. Unknown keys warn once each.
#[doc(hidden)]
pub fn resolve_other(registry: &str, key: &str) -> Option<RegistryId> {
    static WARNED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let id = registry::resolve(registry, key);
    if id.is_none() {
        let first = WARNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(HashSet::new)
            .insert(format!("{registry} {key}"));
        if first {
            tracing::warn!("The server has no {key} in {registry}");
        }
    }
    id
}

/// The key the server gave `id` in `registry`.
#[doc(hidden)]
#[must_use]
pub fn key_of(registry: &str, id: RegistryId) -> Option<String> {
    registry::key_of(registry, id)
}

#[doc(hidden)]
#[must_use]
pub fn qualify(key: &str) -> String {
    crate::keys::qualify(key)
}

/// Declares a registry enum. The generated module invokes it once per registry.
macro_rules! registry_enum {
    (
        $(#[$meta:meta])*
        $name:ident = $registry:literal {
            $($index:literal $variant:ident = $key:literal,)*
        }
    ) => {
        $(#[$meta])*
        #[non_exhaustive]
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum $name {
            $(#[doc = concat!("`", $key, "`")] $variant,)*
            /// A key this SDK does not list, such as one a datapack adds. Namespaced.
            Other(::std::string::String),
        }

        impl $name {
            /// The registry the entries come from.
            pub const REGISTRY: &'static str = $registry;

            fn keys() -> &'static [&'static str] {
                static KEYS: &[&str] = &[$($key),*];
                KEYS
            }

            fn cache() -> &'static $crate::registries::IdCache {
                static CACHE: $crate::registries::IdCache = $crate::registries::IdCache::new();
                &CACHE
            }

            /// The namespaced registry key.
            #[must_use]
            pub fn key(&self) -> &str {
                match self {
                    $(Self::$variant => $key,)*
                    Self::Other(key) => key,
                }
            }

            /// The id the server gave this entry, or `None` with a warning, once, when the server
            /// has no such entry.
            #[must_use]
            pub fn id(&self) -> Option<$crate::registries::RegistryId> {
                let index = match self {
                    $(Self::$variant => $index,)*
                    Self::Other(key) => return $crate::registries::resolve_other($registry, key),
                };
                Self::cache().id($registry, Self::keys(), index)
            }

            /// The entry the server gave `id`, or `None` when it gave it to none.
            #[must_use]
            pub fn from_id(id: $crate::registries::RegistryId) -> Option<Self> {
                $crate::registries::key_of($registry, id).map(Self::from)
            }
        }

        impl ::core::convert::From<&str> for $name {
            fn from(key: &str) -> Self {
                let key = $crate::registries::qualify(key);
                match Self::cache().index_of(Self::keys(), &key) {
                    $(Some($index) => Self::$variant,)*
                    _ => Self::Other(key),
                }
            }
        }

        impl ::core::convert::From<::std::string::String> for $name {
            fn from(key: ::std::string::String) -> Self {
                Self::from(key.as_str())
            }
        }

        impl ::core::convert::From<&::std::string::String> for $name {
            fn from(key: &::std::string::String) -> Self {
                Self::from(key.as_str())
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str(self.key())
            }
        }
    };
}
use registry_enum;
