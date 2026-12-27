//! The tags in use: the built-in ones, or what the last data pack load resolved them to.
//!
//! The server resolves tags the way vanilla's `TagLoader` does and hands them over with
//! [`load`]. Until a data pack defines a tag, lookups read the generated tables and cost one
//! atomic load more.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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
    // TODO: boats, illagers and crops are class checks in vanilla too, but still read the
    // loaded tag.
    #[must_use]
    pub const fn built_in_ids(&self) -> &'static [u16] {
        self.ids
    }

    /// Its members' names as loaded.
    #[must_use]
    pub fn values(&self) -> Names {
        with_loaded(|loaded| self.members(loaded).map(|members| members.names()))
            .unwrap_or_default()
    }

    /// Its members as loaded.
    #[must_use]
    pub fn ids(&self) -> Ids {
        with_loaded(|loaded| self.members(loaded).map(|members| members.ids())).unwrap_or_default()
    }

    #[must_use]
    pub fn contains(&self, id: u16) -> bool {
        with_loaded(|loaded| {
            self.members(loaded)
                .is_some_and(|members| members.id_slice().contains(&id))
        })
    }

    /// Its members in `loaded`; none when the load dropped it.
    fn members<'a>(&self, loaded: Option<&'a Loaded>) -> Option<Members<'a>> {
        match loaded.and_then(|loaded| loaded.slots.get(usize::from(self.index))) {
            None | Some(Slot::BuiltIn) => Some(Members::BuiltIn(self.values, self.ids)),
            Some(Slot::Loaded(tag)) => Some(Members::Loaded(tag)),
            Some(Slot::Missing) => None,
        }
    }
}

/// A tag's member ids, kept past a reload while held.
#[derive(Clone, Debug)]
pub enum Ids {
    BuiltIn(&'static [u16]),
    Loaded(Arc<[u16]>),
}

impl Default for Ids {
    fn default() -> Self {
        Self::BuiltIn(&[])
    }
}

impl Deref for Ids {
    type Target = [u16];

    fn deref(&self) -> &[u16] {
        match self {
            Self::BuiltIn(ids) => ids,
            Self::Loaded(ids) => ids,
        }
    }
}

/// A tag's member names, kept past a reload while held.
#[derive(Clone, Debug)]
pub enum Names {
    BuiltIn(&'static [&'static str]),
    Loaded(Arc<[Box<str>]>),
}

impl Default for Names {
    fn default() -> Self {
        Self::BuiltIn(&[])
    }
}

impl Names {
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        let (built_in, loaded): (&[&str], &[Box<str>]) = match self {
            Self::BuiltIn(names) => (names, &[]),
            Self::Loaded(names) => (&[], names),
        };
        built_in
            .iter()
            .copied()
            .chain(loaded.iter().map(AsRef::as_ref))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::BuiltIn(names) => names.len(),
            Self::Loaded(names) => names.len(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[must_use]
    pub fn get(&self, index: usize) -> Option<&str> {
        match self {
            Self::BuiltIn(names) => names.get(index).copied(),
            Self::Loaded(names) => names.get(index).map(AsRef::as_ref),
        }
    }

    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.iter().any(|member| member == name)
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
    pub fn ids(&self) -> Ids {
        match self {
            Self::Tag(tag) => tag.ids(),
            Self::Direct(ids) => Ids::BuiltIn(ids),
        }
    }

    #[must_use]
    pub fn contains(&self, id: u16) -> bool {
        match self {
            Self::Tag(tag) => tag.contains(id),
            Self::Direct(ids) => ids.contains(&id),
        }
    }
}

/// A tag as a load resolved it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedTag {
    pub values: Vec<String>,
    pub ids: Vec<u16>,
}

/// A loaded tag, its lists shared with whoever still reads them.
struct LoadedTag {
    names: Arc<[Box<str>]>,
    ids: Arc<[u16]>,
}

impl From<ResolvedTag> for LoadedTag {
    fn from(tag: ResolvedTag) -> Self {
        Self {
            names: tag.values.into_iter().map(Into::into).collect(),
            ids: tag.ids.into(),
        }
    }
}

/// A tag's members, where a lookup found them.
enum Members<'a> {
    BuiltIn(&'static [&'static str], &'static [u16]),
    Loaded(&'a LoadedTag),
}

impl<'a> Members<'a> {
    fn names(&self) -> Names {
        match self {
            Self::BuiltIn(names, _) => Names::BuiltIn(names),
            Self::Loaded(tag) => Names::Loaded(Arc::clone(&tag.names)),
        }
    }

    fn ids(&self) -> Ids {
        match self {
            Self::BuiltIn(_, ids) => Ids::BuiltIn(ids),
            Self::Loaded(tag) => Ids::Loaded(Arc::clone(&tag.ids)),
        }
    }

    fn id_slice(&self) -> &'a [u16] {
        match self {
            Self::BuiltIn(_, ids) => ids,
            Self::Loaded(tag) => &tag.ids,
        }
    }
}

enum Slot {
    BuiltIn,
    Loaded(LoadedTag),
    /// The load dropped it: it is missing a required entry.
    Missing,
}

struct Loaded {
    /// By built-in tag index.
    slots: Box<[Slot]>,
    /// Tags that are not built in, by registry and full name.
    added: HashMap<RegistryKey, BTreeMap<String, LoadedTag>>,
}

/// A data pack load changed a tag: lookups stop at this while it is false.
static CHANGED: AtomicBool = AtomicBool::new(false);
static LOADED: ArcSwapOption<Loaded> = ArcSwapOption::const_empty();
static LOADS: AtomicU64 = AtomicU64::new(0);

/// How many loads there were. Read it before the tags to know later whether they still apply.
#[must_use]
pub fn load_count() -> u64 {
    LOADS.load(Ordering::Acquire)
}

/// Runs `read` on the last load; none while no data pack changed a tag.
fn with_loaded<R>(read: impl FnOnce(Option<&Loaded>) -> R) -> R {
    if !CHANGED.load(Ordering::Acquire) {
        return read(None);
    }
    read(LOADED.load().as_deref())
}

/// Puts the tags of a load in use. Each registry in `tags` gets exactly the tags given; a
/// built-in tag that is not among them is dropped. Registries not in `tags` keep their
/// built-in tags.
pub fn load(tags: HashMap<RegistryKey, BTreeMap<String, ResolvedTag>>) {
    replace(tags);
    // Counted last: whoever reads the new count also reads the new tags.
    LOADS.fetch_add(1, Ordering::Release);
}

fn replace(tags: HashMap<RegistryKey, BTreeMap<String, ResolvedTag>>) {
    if tags.is_empty() {
        CHANGED.store(false, Ordering::Release);
        LOADED.store(None);
        return;
    }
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
                Some(tag) => Slot::Loaded(tag.into()),
            };
        }
        let registry_added = resolved
            .into_iter()
            .map(|(name, tag)| (name, tag.into()))
            .collect();
        added.insert(registry, registry_added);
    }
    LOADED.store(Some(Arc::new(Loaded { slots, added })));
    CHANGED.store(true, Ordering::Release);
}

/// `tag` without `#`, with `minecraft:` when it names no namespace.
fn full_id(tag: &str) -> Cow<'_, str> {
    let tag = tag.strip_prefix('#').unwrap_or(tag);
    match tag.split_once(':') {
        Some(("", path)) => Cow::Owned(format!("minecraft:{path}")),
        Some(_) => Cow::Borrowed(tag),
        None => Cow::Owned(format!("minecraft:{tag}")),
    }
}

/// Runs `read` on the members of the tag `tag` names, with or without `#` or `minecraft:`.
fn find<R>(registry: RegistryKey, tag: &str, read: impl FnOnce(Members<'_>) -> R) -> Option<R> {
    let name = full_id(tag);
    with_loaded(|loaded| {
        let members = match get_latest_map(registry).get(&*name) {
            Some(built_in) => built_in.members(loaded)?,
            None => Members::Loaded(loaded?.added.get(&registry)?.get(&*name)?),
        };
        Some(read(members))
    })
}

/// The members' names of `tag` as loaded; none when there is no such tag.
#[must_use]
pub fn values(registry: RegistryKey, tag: &str) -> Option<Names> {
    find(registry, tag, |members| members.names())
}

/// The members of `tag` as loaded; none when there is no such tag.
#[must_use]
pub fn ids(registry: RegistryKey, tag: &str) -> Option<Ids> {
    find(registry, tag, |members| members.ids())
}

/// Whether `id` is in `tag` as loaded; none when there is no such tag.
#[must_use]
pub fn contains(registry: RegistryKey, tag: &str, id: u16) -> Option<bool> {
    find(registry, tag, |members| members.id_slice().contains(&id))
}

/// Whether data packs changed `tag` (its full name), by adding, editing or dropping it.
#[must_use]
pub fn is_changed(registry: RegistryKey, tag: &str) -> bool {
    with_loaded(|loaded| {
        loaded.is_some_and(|loaded| match get_latest_map(registry).get(tag) {
            Some(built_in) => !matches!(built_in.members(Some(loaded)), Some(Members::BuiltIn(..))),
            None => loaded
                .added
                .get(&registry)
                .is_some_and(|added| added.contains_key(tag)),
        })
    })
}

/// The tags of one load: a reload does not change them.
pub struct Snapshot(Option<Arc<Loaded>>);

/// The tags as loaded now.
#[must_use]
pub fn snapshot() -> Snapshot {
    Snapshot(
        CHANGED
            .load(Ordering::Acquire)
            .then(|| LOADED.load_full())
            .flatten(),
    )
}

impl Snapshot {
    /// Every tag of `registry`, by full name.
    #[must_use]
    pub fn all(&self, registry: RegistryKey) -> Vec<(&str, &[u16])> {
        let loaded = self.0.as_deref();
        let mut tags: Vec<(&str, &[u16])> = get_latest_map(registry)
            .values()
            .filter_map(|tag| Some((tag.name, tag.members(loaded)?.id_slice())))
            .collect();
        if let Some(added) = loaded.and_then(|loaded| loaded.added.get(&registry)) {
            tags.extend(added.iter().map(|(name, tag)| (name.as_str(), &*tag.ids)));
        }
        tags
    }

    /// The tags that go to a `version` client: vanilla leaves out registries without tags
    /// (`TagNetworkSerialization.serializeTagsToNetwork`).
    #[must_use]
    pub fn network_tags(
        &self,
        version: JavaMinecraftVersion,
    ) -> Vec<(RegistryKey, Vec<(&str, &[u16])>)> {
        RegistryKey::NETWORK_KEYS
            .iter()
            .filter(|key| key.is_valid_for_version(version))
            .map(|&key| (key, self.all(key)))
            .filter(|(_, tags)| !tags.is_empty())
            .collect()
    }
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

        let held = regular.ids();
        assert_eq!(*held, [*first]);
        assert!(!regular.contains(rest[0]));
        let set = HolderSet::Tag(regular);
        assert!(set.contains(*first) && !set.contains(rest[0]));
        assert!(screaming.ids().is_empty());
        assert!(ids(RegistryKey::Instrument, "#minecraft:screaming_goat_horns").is_none());
        assert_eq!(
            ids(RegistryKey::Instrument, "test:added").as_deref(),
            Some(rest)
        );
        for tag in ["regular_goat_horns", "#:regular_goat_horns"] {
            assert!(
                values(RegistryKey::Instrument, tag)
                    .is_some_and(|names| names.iter().eq(["changed"]))
            );
        }
        for (registry, tag, changed) in [
            (RegistryKey::Instrument, regular.name(), true),
            (RegistryKey::Instrument, screaming.name(), true),
            (RegistryKey::Instrument, "test:added", true),
            (RegistryKey::Instrument, "test:missing", false),
            (RegistryKey::Item, "minecraft:planks", false),
        ] {
            assert_eq!(is_changed(registry, tag), changed, "{tag}");
        }
        let before_reload = snapshot();
        let names: Vec<&str> = before_reload
            .all(RegistryKey::Instrument)
            .iter()
            .map(|(n, _)| *n)
            .collect();
        assert!(names.contains(&"test:added") && !names.contains(&screaming.name()));

        load(HashMap::new());
        assert_eq!(*regular.ids(), *built_in);
        assert!(ids(RegistryKey::Instrument, "test:added").is_none());
        // What was read before the reload stays as it was.
        assert_eq!(*held, [*first]);
        assert!(
            before_reload
                .all(RegistryKey::Instrument)
                .contains(&("test:added", rest))
        );
    }
}
