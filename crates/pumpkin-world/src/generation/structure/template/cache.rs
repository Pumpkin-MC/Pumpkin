//! Template caching for embedded structure templates.
//!
//! This module provides a lazy-loading cache for structure templates that are
//! embedded in the binary at compile time using `include_bytes!`.

use std::{
    borrow::Cow,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use dashmap::DashMap;
use rustc_hash::FxHashMap;

use super::{StructureTemplate, structure_template::TemplateError};

/// Vanilla's implicit namespace.
const DEFAULT_NAMESPACE: &str = "minecraft";

/// Maximum parsed templates per generation in the 2-generation swap cache (up to 2x live).
/// Evicted templates are cheaply re-parsed on demand from embedded or dynamic raw NBT bytes.
const MAX_HOT_TEMPLATES: usize = 64;

/// Canonicalizes a resource id to fully-qualified `namespace:path` form.
///
/// A bare `foo` becomes `minecraft:foo`, matching vanilla resolution.
fn canonicalize(name: &str) -> Cow<'_, str> {
    if name.contains(':') {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(format!("{DEFAULT_NAMESPACE}:{name}"))
    }
}

#[derive(Default)]
struct BoundedTemplateCache {
    hot: FxHashMap<Box<str>, Arc<StructureTemplate>>,
    warm: FxHashMap<Box<str>, Arc<StructureTemplate>>,
}

impl BoundedTemplateCache {
    fn get(&self, key: &str) -> Option<Arc<StructureTemplate>> {
        self.hot
            .get(key)
            .or_else(|| self.warm.get(key))
            .map(Arc::clone)
    }

    fn insert(&mut self, key: Box<str>, template: Arc<StructureTemplate>) {
        if self.hot.len() >= MAX_HOT_TEMPLATES && !self.hot.contains_key(key.as_ref()) {
            self.warm = std::mem::take(&mut self.hot);
        }
        self.warm.remove(key.as_ref());
        self.hot.insert(key, template);
    }

    fn remove(&mut self, key: &str) {
        self.hot.remove(key);
        self.warm.remove(key);
    }

    fn clear(&mut self) {
        self.hot.clear();
        self.warm.clear();
        self.hot.shrink_to_fit();
        self.warm.shrink_to_fit();
    }

    fn len(&self) -> usize {
        self.hot.len() + self.warm.len()
    }

    fn is_empty(&self) -> bool {
        self.hot.is_empty() && self.warm.is_empty()
    }
}

/// A cache for loaded structure templates.
///
/// Templates are loaded lazily on first access and stored in a bounded two-generation
/// cache so parsed templates do not accumulate unboundedly across explored worlds.
/// Keys are fully-qualified resource ids, so `foo` and `minecraft:foo`
/// share a single entry.
/// The cache is thread-safe and can be accessed from multiple threads.
pub struct TemplateCache {
    cache: RwLock<BoundedTemplateCache>,
    dynamic_templates: DashMap<String, Arc<[u8]>>,
    dynamic_epoch: AtomicU64,
}

impl Default for TemplateCache {
    fn default() -> Self {
        Self::new()
    }
}

impl TemplateCache {
    /// Creates a new empty template cache.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cache: RwLock::new(BoundedTemplateCache::default()),
            dynamic_templates: DashMap::new(),
            dynamic_epoch: AtomicU64::new(0),
        }
    }

    /// Registers raw template NBT bytes from a dynamic datapack.
    pub fn register_template(&self, name: &str, bytes: Arc<[u8]>) {
        let key = canonicalize(name);
        self.dynamic_templates
            .insert(key.clone().into_owned(), bytes);
        self.cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key.as_ref());
        self.dynamic_epoch.fetch_add(1, Ordering::Release);
    }

    /// Removes a dynamically registered or cached template by name.
    pub fn remove_dynamic(&self, name: &str) {
        let key = canonicalize(name);
        self.dynamic_templates.remove(key.as_ref());
        self.cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key.as_ref());
        self.dynamic_epoch.fetch_add(1, Ordering::Release);
    }

    /// Returns whether a dynamic template is currently registered for `name`.
    #[must_use]
    pub fn has_dynamic(&self, name: &str) -> bool {
        let key = canonicalize(name);
        self.dynamic_templates.contains_key(key.as_ref())
    }

    /// Monotonic counter incremented whenever dynamic templates are registered, removed, or cleared.
    #[must_use]
    pub fn dynamic_epoch(&self) -> u64 {
        self.dynamic_epoch.load(Ordering::Acquire)
    }

    /// Clears all dynamically registered templates (e.g. during datapack reload).
    pub fn clear_dynamic(&self) {
        self.dynamic_templates.clear();
        self.cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.dynamic_epoch.fetch_add(1, Ordering::Release);
    }

    /// Gets a template by `name`, loading it from embedded resources if not cached.
    ///
    /// `name` may be bare (`foo`) or namespaced (`minecraft:foo`, `pumpkin:foo`).
    ///
    /// Returns the loaded template wrapped in an `Arc`, or `None` if the template
    /// doesn't exist or failed to load.
    pub fn get(&self, name: &str) -> Option<Arc<StructureTemplate>> {
        match self.get_or_error(name) {
            Ok(template) => Some(template),
            Err(TemplateError::MissingField("template file not found")) => None,
            Err(e) => {
                tracing::error!("Failed to load template '{}': {}", name, e);
                None
            }
        }
    }

    /// Gets a template by name, returning an error if loading fails.
    ///
    /// # Errors
    ///
    /// Returns an error if the template doesn't exist or fails to parse.
    pub fn get_or_error(&self, name: &str) -> Result<Arc<StructureTemplate>, TemplateError> {
        let key = canonicalize(name);

        // Check cache first
        let cached = self
            .cache
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key.as_ref());
        if let Some(template) = cached {
            return Ok(template);
        }

        let mut template = if let Some(bytes) = self.dynamic_templates.get(key.as_ref()) {
            StructureTemplate::from_nbt_bytes(&bytes)?
        } else if let Some(static_template) =
            pumpkin_data::structure_template::get_structure_template(key.as_ref())
        {
            StructureTemplate::from_static(static_template)?
        } else {
            return Err(TemplateError::MissingField("template file not found"));
        };
        template.name = Some(key.clone().into_owned());

        let arc = Arc::new(template);
        self.cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.as_ref().into(), Arc::clone(&arc));
        Ok(arc)
    }

    /// Preloads a list of templates into the cache.
    ///
    /// This can be useful during server startup to avoid loading delays
    /// during gameplay.
    pub fn preload(&self, names: &[&str]) {
        for name in names {
            if let Err(e) = self.get_or_error(name) {
                tracing::warn!("Failed to preload template '{}': {}", name, e);
            }
        }
    }

    /// Returns the number of cached templates.
    #[must_use]
    pub fn len(&self) -> usize {
        self.cache
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Returns whether the cache is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cache
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    /// Clears all cached templates.
    pub fn clear(&self) {
        self.cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

/// Global template cache instance.
///
/// This provides a singleton cache that can be used throughout the codebase
/// without needing to pass around a cache reference.
static GLOBAL_CACHE: std::sync::LazyLock<TemplateCache> =
    std::sync::LazyLock::new(TemplateCache::new);

/// Gets the global template cache.
#[must_use]
pub fn global_cache() -> &'static TemplateCache {
    &GLOBAL_CACHE
}

/// Gets a template by `name` from the global cache.
///
/// Returns the loaded template wrapped in an `Arc`, or `None` if not found.
#[must_use]
pub fn get_template(name: &str) -> Option<Arc<StructureTemplate>> {
    global_cache().get(name)
}

/// Returns a list of all available template names that can be loaded.
///
/// These are derived from the embedded structure files at compile time.
/// Names are fully qualified (e.g. `minecraft:village/plains/houses/...`).
/// Useful for tab-completion in commands.
#[must_use]
pub const fn all_template_names() -> &'static [&'static str] {
    pumpkin_data::structure_template::all_template_names()
}

/// Returns a list of all available structure names for `/place structure` tab-completion.
#[must_use]
pub const fn all_structure_names() -> &'static [&'static str] {
    pumpkin_data::structures::StructureKeys::all_names()
}

/// Returns a list of all available pool names for `/place jigsaw` tab-completion.
#[must_use]
pub const fn all_pool_names() -> &'static [&'static str] {
    pumpkin_data::template_pool::StaticTemplatePool::all_names()
}

#[must_use]
pub const fn all_embedded_datapack_names() -> &'static [&'static str] {
    pumpkin_data::structure_template::all_embedded_datapack_names()
}
