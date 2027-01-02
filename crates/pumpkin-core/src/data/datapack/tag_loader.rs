//! Data pack tags, merged and resolved the way vanilla's `TagLoader` does.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::path::Path;

use pumpkin_data::Block;
use pumpkin_data::entity::EntityType;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::loaded_tags::ResolvedTag;
use pumpkin_data::poi_type::PoiType;
use pumpkin_data::potion::Potion;
use pumpkin_data::tag::{RegistryKey, get_latest_map};
use pumpkin_util::identifier::{Identifier, IdentifierError};
use serde::Deserialize;
use tracing::error;

use super::dynamic_registry_manager::DynamicRegistryManager;

/// One entry of a tag file (vanilla `TagEntry`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "TagFileEntry")]
struct TagEntry {
    /// The full id.
    id: String,
    tag: bool,
    required: bool,
}

impl TagEntry {
    /// From vanilla's `TagEntry.toString` form, as the built-in tags keep their entries.
    fn from_built_in(text: &str) -> Self {
        let (id, required) = text
            .strip_suffix('?')
            .map_or((text, true), |id| (id, false));
        let (id, tag) = split_tag(id);
        Self {
            id: id.to_owned(),
            tag,
            required,
        }
    }
}

/// `id` without `#`, and whether it had one.
fn split_tag(id: &str) -> (&str, bool) {
    id.strip_prefix('#').map_or((id, false), |id| (id, true))
}

impl fmt::Display for TagEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.tag {
            f.write_str("#")?;
        }
        f.write_str(&self.id)?;
        if !self.required {
            f.write_str("?")?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct TagFile {
    values: Vec<TagEntry>,
    #[serde(default)]
    replace: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TagFileEntry {
    Id(String),
    Full {
        id: String,
        #[serde(default = "required_by_default")]
        required: bool,
    },
}

const fn required_by_default() -> bool {
    true
}

impl TryFrom<TagFileEntry> for TagEntry {
    type Error = IdentifierError;

    fn try_from(entry: TagFileEntry) -> Result<Self, IdentifierError> {
        let (id, required) = match entry {
            TagFileEntry::Id(id) => (id, true),
            TagFileEntry::Full { id, required } => (id, required),
        };
        let (id, tag) = split_tag(&id);
        Ok(Self {
            id: Identifier::parse(id)?.to_string(),
            tag,
            required,
        })
    }
}

struct EntryWithSource {
    entry: TagEntry,
    source: String,
}

impl fmt::Display for EntryWithSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (from {})", self.entry, self.source)
    }
}

/// A tag file of a pack.
#[derive(Default)]
struct PackTagFile {
    tag: String,
    replace: bool,
    entries: Vec<EntryWithSource>,
}

/// The tag files of the loaded packs, per registry, in load order.
#[derive(Default)]
pub struct PackTags {
    files: HashMap<RegistryKey, Vec<PackTagFile>>,
    /// Function tags (vanilla `ServerFunctionLibrary`); `functions` is the pre-1.21 directory.
    functions: Vec<PackTagFile>,
    /// Tag files of registries without built-in tags, by directory.
    other: HashMap<String, Vec<PackTagFile>>,
}

impl PackTags {
    /// Reads the tag files under a pack namespace's `tags` directory. Returns how many it read.
    pub fn load_dir(&mut self, namespace: &str, tags_dir: &Path, source: &str) -> usize {
        let mut loaded = 0;
        // TODO: tags of registries without built-in tags (`mob_effect`, `jukebox_song`, ...) are
        // not read; vanilla sends the tags of every networked and static registry.
        for registry in RegistryKey::ALL {
            let dir = tags_dir.join(registry.identifier_string());
            if dir.is_dir() {
                let files = self.files.entry(*registry).or_default();
                loaded += read_tag_dir(files, namespace, &dir, &dir, source);
            }
        }
        for sub in ["function", "functions"] {
            let dir = tags_dir.join(sub);
            if dir.is_dir() {
                loaded += read_tag_dir(&mut self.functions, namespace, &dir, &dir, source);
            }
        }
        self.load_other_dirs(namespace, tags_dir, "", source);
        loaded
    }

    /// Reads the directories under `tags_dir` that [`Self::load_dir`] has no registry for.
    fn load_other_dirs(&mut self, namespace: &str, tags_dir: &Path, prefix: &str, source: &str) {
        let Ok(entries) = fs::read_dir(tags_dir.join(prefix)) else {
            return;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let registry = format!("{prefix}{}", entry.file_name().to_string_lossy());
            match registry.as_str() {
                "worldgen" => self.load_other_dirs(namespace, tags_dir, "worldgen/", source),
                "function" | "functions" => {}
                _ if RegistryKey::from_string(&registry).is_some() => {}
                _ => {
                    let files = self.other.entry(registry).or_default();
                    read_tag_dir(files, namespace, &dir, &dir, source);
                }
            }
        }
    }

    /// The names of the pack tags that [`Self::resolve`] leaves out, by registry.
    #[must_use]
    pub fn unresolved_names(&self) -> HashMap<String, HashSet<String>> {
        self.files
            .iter()
            .filter(|(registry, _)| !has_element_ids(**registry))
            .map(|(registry, files)| (registry.identifier_string(), files))
            .chain(self.other.iter().map(|(dir, files)| (dir.as_str(), files)))
            .map(|(registry, files)| {
                let names = files.iter().map(|file| file.tag.clone()).collect();
                (registry.to_owned(), names)
            })
            .collect()
    }

    /// Resolves the function tags against the functions that `exists`, to full function ids.
    #[must_use]
    pub fn resolve_functions(
        &mut self,
        exists: impl Fn(&str) -> bool,
    ) -> HashMap<String, Vec<String>> {
        let builders = merge(HashMap::new(), std::mem::take(&mut self.functions));
        build(&builders, |id| exists(id).then_some(()))
            .into_iter()
            .map(|(tag, members)| (tag, members.into_iter().map(|(id, ())| id).collect()))
            .collect()
    }

    /// Resolves the tags of every registry some pack has tag files for, starting from the
    /// built-in ones. Registries that are left out keep their built-in tags.
    #[must_use]
    pub fn resolve(
        self,
        registries: &DynamicRegistryManager,
    ) -> HashMap<RegistryKey, BTreeMap<String, ResolvedTag>> {
        let mut resolved = HashMap::new();
        for (registry, files) in self.files {
            if !has_element_ids(registry) {
                continue;
            }
            let builders = merge(built_in_builders(registry), files);
            let tags = build(&builders, |id| element_id(registry, id, registries))
                .into_iter()
                .map(|(tag, members)| (tag, resolved_tag(members)))
                .collect();
            resolved.insert(registry, tags);
        }
        resolved
    }
}

/// Reads the tag files under `dir`, in path order. Returns how many it read.
fn read_tag_dir(
    files: &mut Vec<PackTagFile>,
    namespace: &str,
    base_dir: &Path,
    dir: &Path,
    source: &str,
) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    let mut loaded = 0;
    for path in paths {
        if path.is_dir() {
            loaded += read_tag_dir(files, namespace, base_dir, &path, source);
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        // Joined by component: a `\` in a Unix file name is no separator.
        let Some(name) = path.strip_prefix(base_dir).ok().and_then(|rel| {
            let rel = rel.with_extension("");
            let parts: Option<Vec<&str>> = rel.iter().map(OsStr::to_str).collect();
            parts.map(|parts| parts.join("/"))
        }) else {
            continue;
        };
        let tag = match Identifier::new(namespace.to_owned(), name) {
            Ok(tag) => tag.to_string(),
            Err(e) => {
                error!("Ignoring {} in data pack {source}: {e}", path.display());
                continue;
            }
        };
        let json = super::read_json_file(&path)
            .map_err(|e| e.to_string())
            .and_then(|content| {
                serde_json::from_str::<serde_json::Value>(&content).map_err(|e| e.to_string())
            });
        let file = json.and_then(|json| {
            TagFile::deserialize(json).map_err(|e| {
                // Vanilla has the tag by now, only without this file's entries.
                files.push(PackTagFile {
                    tag: tag.clone(),
                    ..PackTagFile::default()
                });
                e.to_string()
            })
        });
        match file {
            Ok(file) => {
                let entries = file
                    .values
                    .into_iter()
                    .map(|entry| EntryWithSource {
                        entry,
                        source: source.to_owned(),
                    })
                    .collect();
                files.push(PackTagFile {
                    tag,
                    replace: file.replace,
                    entries,
                });
                loaded += 1;
            }
            Err(e) => error!(
                "Couldn't read tag list {tag} from {} in data pack {source}: {e}",
                path.display()
            ),
        }
    }
    loaded
}

/// The built-in tags of `registry`, as builders with their file's entries.
fn built_in_builders(registry: RegistryKey) -> HashMap<String, Vec<EntryWithSource>> {
    get_latest_map(registry)
        .values()
        .map(|tag| {
            let entries = tag
                .built_in_entries()
                .iter()
                .map(|entry| EntryWithSource {
                    entry: TagEntry::from_built_in(entry),
                    source: "vanilla".to_owned(),
                })
                .collect();
            (tag.name().to_owned(), entries)
        })
        .collect()
}

/// Adds the pack files to `builders` in load order; `replace` drops what came before.
fn merge(
    mut builders: HashMap<String, Vec<EntryWithSource>>,
    files: Vec<PackTagFile>,
) -> HashMap<String, Vec<EntryWithSource>> {
    for file in files {
        let entries = builders.entry(file.tag).or_default();
        if file.replace {
            entries.clear();
        }
        entries.extend(file.entries);
    }
    builders
}

/// A tag's members as the client and gameplay read them: vanilla names without `minecraft:`.
fn resolved_tag(members: Vec<(String, u16)>) -> ResolvedTag {
    let mut tag = ResolvedTag::default();
    for (id, element) in members {
        tag.values.push(
            id.strip_prefix("minecraft:")
                .map_or_else(|| id.clone(), str::to_owned),
        );
        tag.ids.push(element);
    }
    tag
}

/// Builds every tag after the tags it names (vanilla `TagLoader.build` with
/// `DependencySorter`). A tag missing a required entry is logged and left out, and so is every
/// tag that requires it.
/// Members are full ids with what `element` found for them, in entry order.
fn build<T: Copy>(
    builders: &HashMap<String, Vec<EntryWithSource>>,
    element: impl Fn(&str) -> Option<T>,
) -> BTreeMap<String, Vec<(String, T)>> {
    let mut names: Vec<&str> = builders.keys().map(String::as_str).collect();
    names.sort_unstable();
    let dependencies = acyclic_dependencies(&names, builders);
    let mut built = BTreeMap::new();
    for name in build_order(&names, &dependencies) {
        if let Some(entries) = builders.get(name) {
            build_tag(name, entries, &element, &mut built);
        }
    }
    built
}

/// Every tag after its `dependencies`. Not recursive, so no nesting overflows the stack.
fn build_order<'a>(
    names: &[&'a str],
    dependencies: &HashMap<&'a str, Vec<&'a str>>,
) -> Vec<&'a str> {
    let mut order = Vec::with_capacity(names.len());
    let mut visited = HashSet::new();
    let mut open = Vec::new();
    for &name in names {
        open.push((name, false));
        while let Some((name, dependencies_done)) = open.pop() {
            if dependencies_done {
                order.push(name);
            } else if visited.insert(name) {
                open.push((name, true));
                open.extend(
                    dependencies
                        .get(name)
                        .into_iter()
                        .flatten()
                        .map(|&dependency| (dependency, false)),
                );
            }
        }
    }
    order
}

/// The tags each tag is built after. A reference that closes a cycle is left out; required ones
/// go first, so an optional one never displaces them (vanilla
/// `DependencySorter.orderByDependencies`).
fn acyclic_dependencies<'a>(
    names: &[&'a str],
    builders: &'a HashMap<String, Vec<EntryWithSource>>,
) -> HashMap<&'a str, Vec<&'a str>> {
    let references = references(names, builders);
    if is_acyclic(names, &references) {
        return references;
    }
    let mut dependencies: HashMap<&str, Vec<&str>> = HashMap::new();
    for required in [true, false] {
        for &name in names {
            for e in &builders[name] {
                if e.entry.tag
                    && e.entry.required == required
                    && let Some((dependency, _)) = builders.get_key_value(&e.entry.id)
                    && !depends_on(&dependencies, dependency, name)
                {
                    dependencies.entry(name).or_default().push(dependency);
                }
            }
        }
    }
    dependencies
}

/// Every tag the entries of each tag name.
fn references<'a>(
    names: &[&'a str],
    builders: &'a HashMap<String, Vec<EntryWithSource>>,
) -> HashMap<&'a str, Vec<&'a str>> {
    let mut references: HashMap<&str, Vec<&str>> = HashMap::new();
    for &name in names {
        for e in &builders[name] {
            if e.entry.tag
                && let Some((reference, _)) = builders.get_key_value(&e.entry.id)
            {
                references.entry(name).or_default().push(reference);
            }
        }
    }
    references
}

/// Whether no reference closes a cycle, found in one pass instead of one walk per reference.
fn is_acyclic(names: &[&str], references: &HashMap<&str, Vec<&str>>) -> bool {
    let order = build_order(names, references);
    let positions: HashMap<&str, usize> = order.iter().zip(0..).map(|(&n, i)| (n, i)).collect();
    references.iter().all(|(name, references)| {
        references
            .iter()
            .all(|reference| positions[reference] < positions[name])
    })
}

/// Whether `from` is `on`, or is built after it through any number of tags.
fn depends_on(dependencies: &HashMap<&str, Vec<&str>>, from: &str, on: &str) -> bool {
    let mut seen = HashSet::new();
    let mut open = vec![from];
    while let Some(name) = open.pop() {
        if name == on {
            return true;
        }
        if seen.insert(name) {
            open.extend(dependencies.get(name).into_iter().flatten());
        }
    }
    false
}

fn build_tag<T: Copy>(
    name: &str,
    entries: &[EntryWithSource],
    element: &impl Fn(&str) -> Option<T>,
    built: &mut BTreeMap<String, Vec<(String, T)>>,
) {
    let mut tag: Vec<(String, T)> = Vec::new();
    let mut added = HashSet::new();
    let mut add = |id: &str, element: T| {
        if added.insert(id.to_owned()) {
            tag.push((id.to_owned(), element));
        }
    };
    let mut missing = Vec::new();
    for e in entries {
        let found = if e.entry.tag {
            built.get(&e.entry.id).map(|dependency| {
                for (id, element) in dependency {
                    add(id, *element);
                }
            })
        } else {
            element(&e.entry.id).map(|element| add(&e.entry.id, element))
        };
        if found.is_none() && e.entry.required {
            missing.push(e.to_string());
        }
    }
    if missing.is_empty() {
        built.insert(name.to_owned(), tag);
    } else {
        error!(
            "Couldn't load tag {name} as it is missing following references: {}",
            missing.join(", ")
        );
    }
}

/// Whether the server knows the ids of `registry`'s elements, which tags are sent and checked
/// by. Tags of the others stay built in.
// TODO: resolve these by element name; Pumpkin reads structure tags by name already.
const fn has_element_ids(registry: RegistryKey) -> bool {
    !matches!(
        registry,
        RegistryKey::VillagerTrade
            | RegistryKey::WorldgenConfiguredFeature
            | RegistryKey::WorldgenFlatLevelGeneratorPreset
            | RegistryKey::WorldgenStructure
            | RegistryKey::WorldgenWorldPreset
    )
}

/// The id of the element `id` (full) of `registry`.
fn element_id(registry: RegistryKey, id: &str, registries: &DynamicRegistryManager) -> Option<u16> {
    let vanilla = || id.strip_prefix("minecraft:");
    match registry {
        RegistryKey::Block => Block::from_name(vanilla()?).map(|block| block.id.as_u16()),
        RegistryKey::Item => Item::from_registry_key(vanilla()?).map(|item| item.id),
        RegistryKey::Fluid => Fluid::from_registry_key(vanilla()?).map(|fluid| fluid.id),
        RegistryKey::EntityType => EntityType::from_name(vanilla()?).map(|entity| entity.id),
        RegistryKey::GameEvent => GameEvent::from_name(vanilla()?).map(|event| event as u16),
        RegistryKey::Potion => Potion::from_name(vanilla()?).map(|potion| u16::from(potion.id)),
        RegistryKey::PointOfInterestType => {
            PoiType::from_name(vanilla()?).map(|poi| u16::from(poi.id()))
        }
        _ => {
            let registry_id = format!("minecraft:{}", registry.identifier_string());
            registries
                .get_raw_id(&registry_id, id)
                .and_then(|raw| u16::try_from(raw).ok())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::BlockId;

    fn entries(source: &str, entries: &[&str]) -> Vec<EntryWithSource> {
        entries
            .iter()
            .map(|e| EntryWithSource {
                entry: TagEntry::from_built_in(e),
                source: source.to_owned(),
            })
            .collect()
    }

    fn pack_file(dir: &Path, registry: &str, tag: &str, json: &str) {
        let path = dir.join(registry).join(format!("{tag}.json"));
        fs::create_dir_all(path.parent().expect("tag file has a parent")).expect("create dir");
        fs::write(path, json).expect("write tag file");
    }

    #[test]
    fn resolving_the_built_in_tags_gives_the_generated_members() {
        let registries = DynamicRegistryManager::default();
        for &registry in RegistryKey::ALL {
            if !has_element_ids(registry) {
                continue;
            }
            let builders: HashMap<String, Vec<EntryWithSource>> = get_latest_map(registry)
                .values()
                .map(|tag| {
                    let texts = tag.built_in_entries();
                    let texts: Vec<&str> = texts.iter().map(AsRef::as_ref).collect();
                    (tag.name().to_owned(), entries("vanilla", &texts))
                })
                .collect();
            let built = build(&builders, |id| element_id(registry, id, &registries));
            for tag in get_latest_map(registry).values() {
                let resolved: Option<Vec<u16>> = built
                    .get(tag.name())
                    .map(|members| members.iter().map(|&(_, id)| id).collect());
                assert_eq!(
                    resolved.as_deref(),
                    Some(tag.built_in_ids()),
                    "{} of {registry:?}",
                    tag.name()
                );
            }
        }
    }

    #[test]
    fn a_pack_extends_the_tags_that_include_the_tag_it_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        // `minecraft:undead` includes `#minecraft:skeletons`.
        pack_file(
            dir.path(),
            "entity_type",
            "skeletons",
            r#"{"values": ["minecraft:zombie"]}"#,
        );
        pack_file(
            dir.path(),
            "entity_type",
            "custom",
            r##"{"values": ["#minecraft:skeletons", {"id": "minecraft:pig", "required": false}, {"id": "other:missing", "required": false}]}"##,
        );
        let mut packs = PackTags::default();
        assert_eq!(packs.load_dir("minecraft", dir.path(), "test"), 2);
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let entity_tags = &tags[&RegistryKey::EntityType];
        let zombie = EntityType::ZOMBIE.id;
        assert!(entity_tags["minecraft:skeletons"].ids.contains(&zombie));
        assert!(entity_tags["minecraft:undead"].ids.contains(&zombie));
        let custom = &entity_tags["minecraft:custom"];
        assert!(custom.ids.contains(&zombie) && custom.ids.contains(&EntityType::PIG.id));
        assert!(custom.values.contains(&"pig".to_owned()));
        assert!(!tags.contains_key(&RegistryKey::Block));
    }

    #[test]
    fn a_replaced_tag_keeps_only_the_packs_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        pack_file(
            dir.path(),
            "block",
            "logs_that_burn",
            r#"{"replace": true, "values": ["minecraft:stone"]}"#,
        );
        let mut packs = PackTags::default();
        packs.load_dir("minecraft", dir.path(), "test");
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let block_tags = &tags[&RegistryKey::Block];
        let stone = BlockId::STONE.as_u16();
        assert_eq!(block_tags["minecraft:logs_that_burn"].ids, [stone]);
        let logs = &block_tags["minecraft:logs"].ids;
        assert!(logs.contains(&stone));
        assert!(!logs.contains(&BlockId::OAK_LOG.as_u16()));
    }

    #[test]
    fn an_invalid_id_leaves_out_the_whole_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (tag, invalid) in [
            ("logs_that_burn", r#""minecraft:InvalidBlock""#),
            ("custom", r##"{"id": "#Test:logs", "required": false}"##),
        ] {
            let json = format!(r#"{{"replace": true, "values": ["stone", {invalid}]}}"#);
            pack_file(dir.path(), "block", tag, &json);
        }
        pack_file(dir.path(), "block", "no_json", "{");
        pack_file(dir.path(), "block", "Invalid", r#"{"values": ["stone"]}"#);
        #[cfg(unix)]
        pack_file(
            dir.path(),
            "block",
            r"mineable\axe",
            r#"{"replace": true, "values": []}"#,
        );
        let mut packs = PackTags::default();
        assert_eq!(packs.load_dir("minecraft", dir.path(), "test"), 0);
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let block_tags = &tags[&RegistryKey::Block];
        let logs = get_latest_map(RegistryKey::Block)
            .values()
            .find(|tag| tag.name() == "minecraft:logs_that_burn")
            .expect("built-in tag");
        assert_eq!(
            block_tags["minecraft:logs_that_burn"].ids,
            logs.built_in_ids()
        );
        // Vanilla has the tag before it reads the entries.
        assert!(block_tags["minecraft:custom"].ids.is_empty());
        assert!(!block_tags.contains_key("minecraft:no_json"));
        assert!(!block_tags.contains_key("minecraft:Invalid"));
        assert!(!block_tags["minecraft:mineable/axe"].ids.is_empty());
    }

    #[test]
    fn an_empty_namespace_is_minecraft() {
        let dir = tempfile::tempdir().expect("tempdir");
        pack_file(
            dir.path(),
            "block",
            "custom",
            r##"{"values": [":stone", {"id": "#:logs"}]}"##,
        );
        let mut packs = PackTags::default();
        packs.load_dir("test", dir.path(), "test");
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let custom = &tags[&RegistryKey::Block]["test:custom"].ids;
        assert!(custom.contains(&BlockId::STONE.as_u16()));
        assert!(custom.contains(&BlockId::OAK_LOG.as_u16()));
    }

    #[test]
    fn a_missing_required_entry_drops_the_tag_and_the_tags_requiring_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        pack_file(
            dir.path(),
            "block",
            "logs_that_burn",
            r#"{"values": ["minecraft:no_such_block"]}"#,
        );
        pack_file(
            dir.path(),
            "block",
            "optional_user",
            r##"{"values": [{"id": "#minecraft:logs_that_burn", "required": false}, "minecraft:stone"]}"##,
        );
        let mut packs = PackTags::default();
        packs.load_dir("minecraft", dir.path(), "test");
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let block_tags = &tags[&RegistryKey::Block];
        assert!(!block_tags.contains_key("minecraft:logs_that_burn"));
        assert!(!block_tags.contains_key("minecraft:logs"));
        assert_eq!(
            block_tags["minecraft:optional_user"].ids,
            [BlockId::STONE.as_u16()]
        );
    }

    #[test]
    fn an_optional_reference_closing_a_cycle_drops_no_tag() {
        // Both name orders, so the result does not depend on which tag comes first.
        for (optional, middle, required) in [
            ("test:a", "test:b", "test:c"),
            ("test:c", "test:b", "test:a"),
        ] {
            let builders = HashMap::from([
                (
                    optional.to_owned(),
                    entries("test", &[&format!("#{required}?"), "test:one"]),
                ),
                (
                    middle.to_owned(),
                    entries("test", &[&format!("#{optional}"), "test:two"]),
                ),
                (
                    required.to_owned(),
                    entries("test", &[&format!("#{middle}"), "test:three"]),
                ),
                // Closes no cycle, so it still comes after the tag it names.
                (
                    "test:user".to_owned(),
                    entries("test", &[&format!("#{required}?")]),
                ),
            ]);
            let built = build(&builders, |_| Some(()));
            let members = |tag: &str| -> Vec<&str> {
                built[tag].iter().map(|(id, ())| id.as_str()).collect()
            };
            assert_eq!(members(optional), ["test:one"]);
            assert_eq!(members(middle), ["test:one", "test:two"]);
            assert_eq!(members(required), ["test:one", "test:two", "test:three"]);
            assert_eq!(members("test:user"), members(required));
        }
    }

    #[test]
    fn deeply_nested_tags_are_built() {
        let depth = 50_000;
        // Each tag names the next one, then the one before.
        for reversed in [false, true] {
            let name = |i: usize| format!("test:{:05}", if reversed { depth - i } else { i });
            let mut builders: HashMap<_, _> = (0..depth)
                .map(|i| (name(i), entries("test", &[&format!("#{}", name(i + 1))])))
                .collect();
            builders.insert(name(depth), entries("test", &["test:one"]));
            let built = build(&builders, |_| Some(()));
            assert_eq!(built.len(), depth + 1);
            assert_eq!(built[&name(0)], [("test:one".to_owned(), ())]);
        }
    }

    #[test]
    fn tags_naming_each_other_are_not_built() {
        let builders = HashMap::from([
            ("test:a".to_owned(), entries("test", &["#test:b"])),
            (
                "test:b".to_owned(),
                entries("test", &["#test:a", "minecraft:stone"]),
            ),
            (
                "test:c".to_owned(),
                entries("test", &["#test:a?", "minecraft:stone"]),
            ),
        ]);
        let built = build(&builders, |id| (id == "minecraft:stone").then_some(1));
        assert!(!built.contains_key("test:a") && !built.contains_key("test:b"));
        assert_eq!(built["test:c"], [("minecraft:stone".to_owned(), 1)]);
    }

    #[test]
    fn function_tags_resolve_nested_tags_and_drop_missing_functions() {
        let dir = tempfile::tempdir().expect("tempdir");
        pack_file(
            dir.path(),
            "function",
            "load",
            r##"{"values": ["test:a", "#test:inner", {"id": "test:gone", "required": false}]}"##,
        );
        pack_file(
            dir.path(),
            "function",
            "inner",
            r#"{"values": ["test:b", "test:a"]}"#,
        );
        pack_file(
            dir.path(),
            "function",
            "broken",
            r#"{"values": ["test:gone"]}"#,
        );
        let mut packs = PackTags::default();
        packs.load_dir("minecraft", dir.path(), "first");
        packs.load_dir("test", dir.path(), "first");
        // A later pack replaces `test:inner`.
        let later = tempfile::tempdir().expect("tempdir");
        pack_file(
            later.path(),
            "function",
            "inner",
            r#"{"replace": true, "values": ["test:c"]}"#,
        );
        packs.load_dir("test", later.path(), "second");
        let tags = packs.resolve_functions(|id| ["test:a", "test:b", "test:c"].contains(&id));
        assert_eq!(tags["minecraft:load"], ["test:a", "test:c"]);
        assert_eq!(tags["test:inner"], ["test:c"]);
        assert!(!tags.contains_key("test:broken"));
    }
}
