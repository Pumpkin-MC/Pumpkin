//! The tags in use: the built-in ones, or what the last data pack load resolved them to.
//!
//! The server resolves tags the way vanilla's `TagLoader` does and hands them over with
//! [`load`]. Until a data pack defines a tag, lookups read the generated tables and cost one
//! atomic load more.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use arc_swap::ArcSwapOption;

use pumpkin_util::version::JavaMinecraftVersion;

use crate::tag::{BUILT_IN_TAG_COUNT, RegistryKey, get_latest_map};

/// A built-in tag. Its members are read as loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tag {
    name: &'static str,
    values: &'static [&'static str],
    ids: &'static [u16],
    entries: Option<&'static [&'static str]>,
    index: u16,
}

impl Tag {
    /// `entries` are the tag file's entries when they differ from `values`, in vanilla's
    /// `TagEntry.toString` form (`#` for a tag, `?` after an optional entry).
    #[must_use]
    pub const fn new(
        name: &'static str,
        values: &'static [&'static str],
        ids: &'static [u16],
        entries: Option<&'static [&'static str]>,
        index: u16,
    ) -> Self {
        Self {
            name,
            values,
            ids,
            entries,
            index,
        }
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The entries of its built-in tag file, with full ids.
    #[must_use]
    pub fn built_in_entries(&self) -> Vec<Cow<'static, str>> {
        match self.entries {
            Some(entries) => entries.iter().map(|&e| Cow::Borrowed(e)).collect(),
            None => self.values.iter().map(|&v| full_id(v)).collect(),
        }
    }

    /// Its built-in members, for what vanilla decides by class rather than by this tag.
    #[must_use]
    pub const fn built_in_ids(&self) -> &'static [u16] {
        self.ids
    }

    /// Its members' names as loaded.
    #[must_use]
    pub fn values(&self) -> &'static [&'static str] {
        self.loaded().map_or(&[], |(values, _)| values)
    }

    /// Its members as loaded.
    #[must_use]
    pub fn ids(&self) -> &'static [u16] {
        self.loaded().map_or(&[], |(_, ids)| ids)
    }

    #[must_use]
    pub fn contains(&self, id: u16) -> bool {
        self.ids().contains(&id)
    }

    /// Its members as loaded; none when the load dropped it.
    fn loaded(&self) -> Option<Members> {
        if !CHANGED.load(Ordering::Acquire) {
            return Some((self.values, self.ids));
        }
        let loaded = LOADED.load();
        let slot = loaded
            .as_deref()
            .and_then(|loaded| loaded.slots.get(usize::from(self.index)));
        match slot {
            None | Some(Slot::BuiltIn) => Some((self.values, self.ids)),
            Some(Slot::Loaded(members)) => Some(*members),
            Some(Slot::Missing) => None,
        }
    }
}

/// Vanilla's `HolderSet` in data: a tag, read as loaded on each test, or a fixed list of ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HolderSet {
    Tag(&'static Tag),
    Direct(&'static [u16]),
}

impl HolderSet {
    /// Its members, in order.
    #[must_use]
    pub fn ids(&self) -> &'static [u16] {
        match self {
            Self::Tag(tag) => tag.ids(),
            Self::Direct(ids) => ids,
        }
    }

    #[must_use]
    pub fn contains(&self, id: u16) -> bool {
        self.ids().contains(&id)
    }
}

/// A tag's members: their names and ids.
type Members = (&'static [&'static str], &'static [u16]);

/// A tag as a load resolved it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedTag {
    pub values: Vec<String>,
    pub ids: Vec<u16>,
}

enum Slot {
    BuiltIn,
    Loaded(Members),
    /// The load dropped it: it is missing a required entry.
    Missing,
}

struct Loaded {
    /// By built-in tag index.
    slots: Box<[Slot]>,
    /// Tags that are not built in, by registry and full name.
    added: HashMap<RegistryKey, BTreeMap<&'static str, Members>>,
}

/// A data pack load changed a tag: lookups stop at this while it is false.
static CHANGED: AtomicBool = AtomicBool::new(false);
static LOADED: ArcSwapOption<Loaded> = ArcSwapOption::const_empty();

/// Lists handed out as `'static`, each once: readers keep them past the load they came from,
/// so a reload that gives a tag the same members again reuses them.
#[derive(Default)]
struct Interned {
    ids: HashSet<&'static [u16]>,
    values: HashSet<&'static [&'static str]>,
    names: HashSet<&'static str>,
}

static INTERNED: Mutex<Option<Interned>> = Mutex::new(None);

impl Interned {
    fn ids(&mut self, ids: Vec<u16>) -> &'static [u16] {
        if let Some(&ids) = self.ids.get(ids.as_slice()) {
            return ids;
        }
        let ids: &'static [u16] = Box::leak(ids.into_boxed_slice());
        self.ids.insert(ids);
        ids
    }

    fn name(&mut self, name: String) -> &'static str {
        if let Some(&name) = self.names.get(name.as_str()) {
            return name;
        }
        let name: &'static str = Box::leak(name.into_boxed_str());
        self.names.insert(name);
        name
    }

    fn values(&mut self, values: Vec<String>) -> &'static [&'static str] {
        let values: Vec<&'static str> = values.into_iter().map(|v| self.name(v)).collect();
        if let Some(&values) = self.values.get(values.as_slice()) {
            return values;
        }
        let values: &'static [&'static str] = Box::leak(values.into_boxed_slice());
        self.values.insert(values);
        values
    }

    fn members(&mut self, tag: ResolvedTag) -> Members {
        (self.values(tag.values), self.ids(tag.ids))
    }
}

/// Puts the tags of a load in use. Each registry in `tags` gets exactly the tags given; a
/// built-in tag that is not among them is dropped. Registries not in `tags` keep their
/// built-in tags.
pub fn load(tags: HashMap<RegistryKey, BTreeMap<String, ResolvedTag>>) {
    if tags.is_empty() {
        CHANGED.store(false, Ordering::Release);
        LOADED.store(None);
        return;
    }
    let mut guard = INTERNED.lock().unwrap_or_else(PoisonError::into_inner);
    let interned = guard.get_or_insert_default();
    let mut slots: Box<[Slot]> = std::iter::repeat_with(|| Slot::BuiltIn)
        .take(BUILT_IN_TAG_COUNT)
        .collect();
    let mut added = HashMap::new();
    for (registry, mut resolved) in tags {
        for built_in in get_latest_map(registry).values() {
            let Some(slot) = slots.get_mut(usize::from(built_in.index)) else {
                continue;
            };
            *slot = match resolved.remove(built_in.name) {
                None => Slot::Missing,
                Some(tag) if tag.ids == built_in.ids && tag.values == built_in.values => {
                    Slot::BuiltIn
                }
                Some(tag) => Slot::Loaded(interned.members(tag)),
            };
        }
        let registry_added: BTreeMap<&'static str, Members> = resolved
            .into_iter()
            .map(|(name, tag)| (interned.name(name), interned.members(tag)))
            .collect();
        added.insert(registry, registry_added);
    }
    drop(guard);
    LOADED.store(Some(Arc::new(Loaded { slots, added })));
    CHANGED.store(true, Ordering::Release);
}

/// `tag` without `#`, with `minecraft:` when it names no namespace.
fn full_id(tag: &str) -> Cow<'_, str> {
    let tag = tag.strip_prefix('#').unwrap_or(tag);
    if tag.contains(':') {
        Cow::Borrowed(tag)
    } else {
        Cow::Owned(format!("minecraft:{tag}"))
    }
}

/// The members of the tag `tag` names, with or without `#` or `minecraft:`.
fn find(registry: RegistryKey, tag: &str) -> Option<Members> {
    let name = full_id(tag);
    if let Some(built_in) = get_latest_map(registry).get(&*name) {
        return built_in.loaded();
    }
    if !CHANGED.load(Ordering::Acquire) {
        return None;
    }
    let loaded = LOADED.load();
    loaded
        .as_deref()?
        .added
        .get(&registry)?
        .get(&*name)
        .copied()
}

/// The members' names of `tag` as loaded; none when there is no such tag.
#[must_use]
pub fn values(registry: RegistryKey, tag: &str) -> Option<&'static [&'static str]> {
    find(registry, tag).map(|(values, _)| values)
}

/// The members of `tag` as loaded; none when there is no such tag.
#[must_use]
pub fn ids(registry: RegistryKey, tag: &str) -> Option<&'static [u16]> {
    find(registry, tag).map(|(_, ids)| ids)
}

/// Whether `id` is in `tag` as loaded; none when there is no such tag.
#[must_use]
pub fn contains(registry: RegistryKey, tag: &str, id: u16) -> Option<bool> {
    ids(registry, tag).map(|ids| ids.contains(&id))
}

/// Every tag of `registry` as loaded, by full name.
#[must_use]
pub fn all(registry: RegistryKey) -> Vec<(&'static str, &'static [u16])> {
    let mut tags: Vec<(&'static str, &'static [u16])> = get_latest_map(registry)
        .values()
        .filter_map(|tag| tag.loaded().map(|(_, ids)| (tag.name, ids)))
        .collect();
    if CHANGED.load(Ordering::Acquire)
        && let Some(added) = LOADED
            .load()
            .as_deref()
            .and_then(|loaded| loaded.added.get(&registry))
    {
        tags.extend(added.iter().map(|(&name, &(_, ids))| (name, ids)));
    }
    tags
}

/// The registries whose tags go to a `version` client: vanilla leaves out those without tags
/// (`TagNetworkSerialization.serializeTagsToNetwork`).
#[must_use]
pub fn network_registries(version: JavaMinecraftVersion) -> Vec<RegistryKey> {
    RegistryKey::NETWORK_KEYS
        .iter()
        .copied()
        .filter(|key| key.is_valid_for_version(version) && !all(*key).is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tag::Instrument;

    #[test]
    fn a_load_changes_drops_and_adds_tags_until_the_next() {
        let regular = &Instrument::MINECRAFT_REGULAR_GOAT_HORNS;
        let screaming = &Instrument::MINECRAFT_SCREAMING_GOAT_HORNS;
        let built_in = regular.built_in_ids();
        let (first, rest) = built_in.split_first().expect("goat horns are built in");
        let changed = ResolvedTag {
            values: vec!["changed".to_owned()],
            ids: vec![*first],
        };
        let added = ResolvedTag {
            values: rest.iter().map(|_| "added".to_owned()).collect(),
            ids: rest.to_vec(),
        };
        load(HashMap::from([(
            RegistryKey::Instrument,
            BTreeMap::from([
                (regular.name().to_owned(), changed),
                ("test:added".to_owned(), added),
            ]),
        )]));

        assert_eq!(regular.ids(), [*first]);
        assert!(!regular.contains(rest[0]));
        let set = HolderSet::Tag(regular);
        assert!(set.contains(*first) && !set.contains(rest[0]));
        assert!(screaming.ids().is_empty());
        assert_eq!(
            ids(RegistryKey::Instrument, "#minecraft:screaming_goat_horns"),
            None
        );
        assert_eq!(ids(RegistryKey::Instrument, "test:added"), Some(rest));
        assert_eq!(
            values(RegistryKey::Instrument, "regular_goat_horns"),
            Some(&["changed"][..])
        );
        let names: Vec<&str> = all(RegistryKey::Instrument)
            .iter()
            .map(|(n, _)| *n)
            .collect();
        assert!(names.contains(&"test:added") && !names.contains(&screaming.name()));

        load(HashMap::new());
        assert_eq!(regular.ids(), built_in);
        assert_eq!(ids(RegistryKey::Instrument, "test:added"), None);
    }
}
