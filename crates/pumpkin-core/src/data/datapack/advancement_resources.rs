mod tags;

use pumpkin_data::advancement_definition::{
    AdvancementDefinitions, VANILLA_DEFINITION_REGISTRY_ENTRIES, VANILLA_DEFINITION_RESOURCES,
};
use pumpkin_util::identifier::Identifier;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct Resource {
    pack: String,
    content: ResourceContent,
}

#[derive(Clone)]
enum ResourceContent {
    Embedded(&'static str),
    Text(Arc<str>),
    File(PathBuf),
    Zip {
        archive: Arc<Mutex<zip::ZipArchive<fs::File>>>,
        index: usize,
    },
}

const MAX_ADVANCEMENT_JSON_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ADVANCEMENT_SNAPSHOT_BYTES: usize = 128 * 1024 * 1024;

impl ResourceContent {
    fn read(&self) -> Result<String, String> {
        fn read(reader: impl Read) -> Result<String, String> {
            let mut text = String::new();
            reader
                .take(MAX_ADVANCEMENT_JSON_BYTES + 1)
                .read_to_string(&mut text)
                .map_err(|error| error.to_string())?;
            if text.len() as u64 > MAX_ADVANCEMENT_JSON_BYTES {
                return Err("Advancement JSON is too large".to_owned());
            }
            Ok(text)
        }
        match self {
            Self::Embedded(json) => Ok((*json).to_owned()),
            Self::Text(text) => Ok(text.to_string()),
            Self::File(path) => read(fs::File::open(path).map_err(|error| error.to_string())?),
            Self::Zip { archive, index } => {
                let mut archive = archive
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                read(
                    archive
                        .by_index(*index)
                        .map_err(|error| error.to_string())?,
                )
            }
        }
    }
}

type Resources = BTreeMap<Identifier, Vec<Resource>>;

pub fn prepare(
    world: &Path,
    enabled: &[String],
) -> Result<Arc<super::resource_snapshot::ResourceSnapshot>, String> {
    prepare_with_registries(world, enabled, None)
}

pub(super) fn prepare_for_runtime(
    world: &Path,
    enabled: &[String],
    registries: &super::dynamic_registry_manager::DynamicRegistryManager,
) -> Result<Arc<super::resource_snapshot::ResourceSnapshot>, String> {
    let frozen = registries
        .is_frozen()
        .then(|| {
            registries
                .get_synced_registries()
                .into_iter()
                .map(|registry| {
                    let entries = registry
                        .registry_entries
                        .iter()
                        .map(|entry| {
                            Identifier::parse(&entry.entry_id).map_err(|error| error.to_string())
                        })
                        .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
                    Ok((registry.registry_id, entries))
                })
                .collect::<Result<BTreeMap<_, _>, String>>()
        })
        .transpose()?;
    prepare_with_registries(world, enabled, frozen.as_ref())
}

fn prepare_with_registries(
    world: &Path,
    enabled: &[String],
    frozen: Option<&BTreeMap<String, std::collections::BTreeSet<Identifier>>>,
) -> Result<Arc<super::resource_snapshot::ResourceSnapshot>, String> {
    let resources = collect_resources(world, enabled)?;
    let mut context = super::definition_codec::DefinitionCodecContext::new()?;
    for (registry, id) in VANILLA_DEFINITION_REGISTRY_ENTRIES {
        if !matches!(
            *registry,
            "minecraft:advancement"
                | "minecraft:predicate"
                | "minecraft:loot_table"
                | "minecraft:recipe"
                | "minecraft:context_int_provider"
                | "minecraft:context_float_provider"
                | "minecraft:item_modifier"
                | "minecraft:slot_source"
                | "minecraft:tags"
        ) {
            context.insert(
                registry,
                Identifier::parse(id).map_err(|error| error.to_string())?,
            );
        }
    }
    for path in resources.keys() {
        if let Some((registry, id)) = resource_identity(path)? {
            context.insert(&registry, id);
        }
    }
    if let Some(frozen) = frozen {
        for (registry, entries) in frozen {
            context.replace_entries(registry.clone(), entries.clone());
        }
    }
    for id in pumpkin_data::test_function::all_test_function_names() {
        context.insert(
            "minecraft:function",
            Identifier::parse(id).map_err(|error| error.to_string())?,
        );
    }
    let ordered_tags = tags::prepare(&resources, &mut context)?;
    let definitions = decode_advancements(&resources, &context)?;
    compile_resources(&resources, &context, definitions, &ordered_tags)
}

fn collect_resources(world: &Path, enabled: &[String]) -> Result<Resources, String> {
    let mut resources = Resources::new();
    for pack in enabled {
        if pack == "vanilla" {
            for (registry, id, json) in VANILLA_DEFINITION_RESOURCES {
                let id = Identifier::parse(id).map_err(|error| error.to_string())?;
                let path = Identifier::new(
                    id.namespace().to_owned(),
                    format!(
                        "{}/{}.json",
                        registry.trim_start_matches("minecraft:"),
                        id.path()
                    ),
                )
                .map_err(|error| error.to_string())?;
                resources.entry(path).or_default().push(Resource {
                    pack: pack.clone(),
                    content: ResourceContent::Embedded(json),
                });
            }
        } else {
            let path = if let Some(name) = pack.strip_prefix("file/") {
                if !Path::new(name)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
                {
                    return Err(format!("Invalid datapack name {pack}"));
                }
                world.join("datapacks").join(name)
            } else if let Some(path) = super::feature_packs()
                .into_iter()
                .find(|p| p.id == *pack)
                .and_then(|p| p.path)
            {
                path
            } else {
                continue;
            };
            if !path.exists() {
                tracing::warn!("Missing data pack {pack}");
                continue;
            }
            let contents = read_metadata(&path)
                .map_err(|error| error.to_string())
                .and_then(|metadata| {
                    serde_json::from_str::<Value>(metadata.trim_start_matches('\u{feff}'))
                        .map_err(|error| format!("pack.mcmeta: {error}"))?;
                    Ok(metadata)
                })
                .and_then(|metadata| read_pack(&path).map(|files| (metadata, files)));
            let (metadata, files) = match contents {
                Ok(contents) => contents,
                Err(error) if path.is_file() => {
                    tracing::warn!("Skipping unreadable data pack {pack}: {error}");
                    continue;
                }
                Err(error) => return Err(format!("{pack}: {error}")),
            };
            apply_pack(pack, &metadata, &files, &mut resources)?;
        }
    }
    freeze_resources(&mut resources)?;
    Ok(resources)
}

fn freeze_resources(resources: &mut Resources) -> Result<(), String> {
    let mut frozen_bytes = 0;
    for (path, stack) in resources.iter_mut() {
        if path.path().starts_with("tags/") {
            stack.retain_mut(
                |resource| match read_resource(path, resource, &mut frozen_bytes) {
                    Ok(text) => {
                        resource.content = ResourceContent::Text(text.into());
                        true
                    }
                    Err(error) => {
                        tracing::error!("Couldn't read tag {path} from {}: {error}", resource.pack);
                        false
                    }
                },
            );
            continue;
        }
        if !path.path().starts_with("tags/") {
            let Some((registry, _)) = resource_identity(path)? else {
                continue;
            };
            if !matches!(
                registry.as_str(),
                "minecraft:advancement"
                    | "minecraft:function"
                    | "minecraft:recipe"
                    | "minecraft:predicate"
                    | "minecraft:loot_table"
                    | "minecraft:item_modifier"
                    | "minecraft:slot_source"
                    | "minecraft:context_int_provider"
                    | "minecraft:context_float_provider"
            ) && !super::dynamic_registry_loader::DYNAMIC_REGISTRIES
                .iter()
                .any(|(kind, _)| *kind == registry)
            {
                continue;
            }
        }
        let count = if path.path().starts_with("tags/") {
            stack.len()
        } else {
            1
        };
        for resource in stack.iter_mut().rev().take(count) {
            let text = read_resource(path, resource, &mut frozen_bytes)?;
            resource.content = ResourceContent::Text(text.into());
        }
    }
    Ok(())
}

fn decode_advancements(
    resources: &Resources,
    context: &super::definition_codec::DefinitionCodecContext,
) -> Result<AdvancementDefinitions, String> {
    let mut total_bytes = 0usize;
    let mut definitions = BTreeMap::new();
    let mut decoded = std::collections::BTreeSet::new();
    for (path, stack) in resources {
        let Some(id) = path
            .path()
            .strip_prefix("advancement/")
            .and_then(|path| path.strip_suffix(".json"))
        else {
            continue;
        };
        let id = Identifier::new(path.namespace().to_owned(), id.to_owned())
            .map_err(|error| error.to_string())?;
        let resource = stack.last().ok_or("Empty resource stack")?;
        let json = read_resource(path, resource, &mut total_bytes)?;
        let definition = context
            .decode_advancement(id.clone(), &json)
            .map_err(|error| format!("{}: {error}", resource.pack))?;
        definitions.insert(id, Arc::new(definition));
    }
    loop {
        let references = context.take_references();
        if references.is_empty() {
            break;
        }
        for (registry, id) in references {
            if !decoded.insert((registry.clone(), id.clone())) {
                continue;
            }
            let path = Identifier::new(
                id.namespace().to_owned(),
                format!(
                    "{}/{}.json",
                    registry.trim_start_matches("minecraft:"),
                    id.path()
                ),
            )
            .map_err(|error| error.to_string())?;
            let resource = resources
                .get(&path)
                .and_then(|stack| stack.last())
                .ok_or_else(|| format!("Missing {registry} resource {id}"))?;
            let json = read_resource(&path, resource, &mut total_bytes)?;
            let mut value = serde_json::from_str(&json)
                .map_err(|error| format!("{id} from {}: {error}", resource.pack))?;
            context
                .definition(&registry, &mut value)
                .map_err(|error| format!("{id} from {}: {error}", resource.pack))?;
        }
    }
    let unsupported: Vec<_> = definitions
        .values()
        .flat_map(|definition| {
            definition
                .criteria
                .iter()
                .filter(|(_, criterion)| !criterion.conditions().is_supported())
                .map(|(name, criterion)| {
                    format!(
                        "{} criteria.{name}.conditions: {}",
                        definition.id,
                        criterion.conditions().unsupported_paths().join(", ")
                    )
                })
        })
        .collect();
    if let Some(first) = unsupported.first() {
        tracing::warn!(
            "{} advancement criteria have unsupported conditions; first: {first}",
            unsupported.len()
        );
    }
    Ok(AdvancementDefinitions::new(definitions))
}

fn compile_resources(
    resources: &Resources,
    context: &super::definition_codec::DefinitionCodecContext,
    definitions: AdvancementDefinitions,
    ordered_tags: &BTreeMap<(String, Identifier), Vec<Identifier>>,
) -> Result<Arc<super::resource_snapshot::ResourceSnapshot>, String> {
    let mut snapshot = super::resource_snapshot::ResourceSnapshot::from(definitions);
    let json = decode_resource_bodies(resources, context, &mut snapshot)?;
    snapshot.predicates = Arc::new(
        json.iter()
            .filter(|((registry, _), _)| registry == "minecraft:predicate")
            .map(|((_, id), value)| {
                pumpkin_data::advancement_condition::ContextPredicate::compile(value)
                    .map(|predicate| (id.to_string(), predicate))
                    .ok_or_else(|| format!("{id}: predicate cannot be represented at runtime"))
            })
            .collect::<Result<_, _>>()?,
    );
    for (id, predicate) in snapshot.predicates.iter() {
        if !predicate.validate_references(&|id| {
            snapshot
                .predicates
                .get(&id.to_string())
                .map(std::borrow::Cow::Borrowed)
        }) {
            return Err(format!("{id}: missing or recursive predicate reference"));
        }
    }
    let mut loot_tables = std::collections::HashMap::new();
    for ((registry, id), value) in &json {
        if registry == "minecraft:loot_table" {
            let table = pumpkin_util::loot_table::parser::parse_loot_table_with_references(
                &value.to_string(),
            )
            .ok_or_else(|| format!("{id}: loot table cannot be represented at runtime"))?;
            loot_tables.insert(id.to_string(), Arc::new(table));
        }
    }
    snapshot.loot_tables = Arc::new(loot_tables);
    snapshot.context_int_providers = Arc::new(
        json.iter()
            .filter(|((registry, _), _)| registry == "minecraft:context_int_provider")
            .map(|((_, id), value)| {
                (
                    id.to_string(),
                    super::context_provider_loader::json_value_to_nbt(value),
                )
            })
            .collect(),
    );
    snapshot.context_float_providers = Arc::new(
        json.iter()
            .filter(|((registry, _), _)| registry == "minecraft:context_float_provider")
            .map(|((_, id), value)| {
                (
                    id.to_string(),
                    super::context_provider_loader::json_value_to_nbt(value),
                )
            })
            .collect(),
    );
    snapshot.json = Arc::new(json);
    snapshot.tags = Arc::new(context.tags().clone());
    snapshot.registry_entries = Arc::new(context.entries().clone());
    snapshot.function_tags = Arc::new(
        ordered_tags
            .iter()
            .filter(|((registry, _), _)| registry == "minecraft:function")
            .map(|((_, id), entries)| {
                (
                    id.to_string(),
                    entries.iter().map(ToString::to_string).collect(),
                )
            })
            .collect(),
    );
    if !snapshot.unresolved.is_empty() {
        tracing::error!("Couldn't load advancements: {:?}", snapshot.unresolved);
    }
    Ok(Arc::new(snapshot))
}

fn decode_resource_bodies(
    resources: &Resources,
    context: &super::definition_codec::DefinitionCodecContext,
    snapshot: &mut super::resource_snapshot::ResourceSnapshot,
) -> Result<BTreeMap<(String, Identifier), Value>, String> {
    let mut json = BTreeMap::new();
    let mut functions = std::collections::HashMap::new();
    super::function_loader::load_test_functions(&mut functions);
    let mut recipes = Vec::new();
    let mut total_bytes = 0;
    for (path, stack) in resources {
        let Some((registry, id)) = resource_identity(path)? else {
            continue;
        };
        let reloadable = matches!(
            registry.as_str(),
            "minecraft:function"
                | "minecraft:recipe"
                | "minecraft:predicate"
                | "minecraft:loot_table"
                | "minecraft:item_modifier"
                | "minecraft:slot_source"
                | "minecraft:context_int_provider"
                | "minecraft:context_float_provider"
        );
        if !reloadable
            && !super::dynamic_registry_loader::DYNAMIC_REGISTRIES
                .iter()
                .any(|(kind, _)| *kind == registry)
        {
            continue;
        }
        let resource = stack.last().ok_or("Empty resource stack")?;
        let text = read_resource(path, resource, &mut total_bytes)?;
        if registry == "minecraft:function" {
            match super::function_loader::parse_function_content(&text) {
                Ok(commands) => {
                    functions.insert(id.to_string(), commands);
                }
                Err(error) => {
                    functions.remove(&id.to_string());
                    tracing::warn!("Skipping function {id} from {}: {error}", resource.pack);
                }
            }
            snapshot
                .pack_counts
                .entry(resource.pack.clone())
                .or_default()
                .1 += 1;
            continue;
        }
        let mut value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("{id} from {}: {error}", resource.pack))?;
        if reloadable {
            context
                .definition(&registry, &mut value)
                .map_err(|error| format!("{id} from {}: {error}", resource.pack))?;
        }
        if registry == "minecraft:recipe" {
            let recipe =
                super::recipe_loader::parse_recipe(id.namespace(), id.path(), &value.to_string())
                    .ok_or_else(|| {
                    format!(
                        "{id} from {}: recipe cannot be represented at runtime",
                        resource.pack
                    )
                })?;
            recipes.push(recipe);
            snapshot
                .pack_counts
                .entry(resource.pack.clone())
                .or_default()
                .0 += 1;
        }
        json.insert((registry, id), value);
    }
    snapshot.functions = Arc::new(super::share_function_bodies(functions));
    snapshot.recipes = recipes.into();
    Ok(json)
}

#[expect(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "Vanilla only discovers lowercase .json resource extensions"
)]
fn read_pack(path: &Path) -> Result<BTreeMap<String, ResourceContent>, String> {
    fn walk(
        base: &Path,
        dir: &Path,
        result: &mut BTreeMap<String, ResourceContent>,
    ) -> Result<(), String> {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_dir() {
                walk(base, &path, result)?;
            } else if kind.is_file() {
                let relative = path.strip_prefix(base).map_err(|e| e.to_string())?;
                let Some(name) = relative.to_str() else {
                    continue;
                };
                if name == "pack.mcmeta"
                    || (name.ends_with(".json") || name.ends_with(".mcfunction"))
                {
                    result.insert(
                        name.replace(std::path::MAIN_SEPARATOR, "/"),
                        ResourceContent::File(path),
                    );
                }
            }
        }
        Ok(())
    }
    let mut result = BTreeMap::new();
    if path.is_dir() {
        walk(path, path, &mut result)?;
    } else {
        let file = fs::File::open(path).map_err(|e| e.to_string())?;
        let archive = Arc::new(Mutex::new(
            zip::ZipArchive::new(file).map_err(|e| e.to_string())?,
        ));
        let mut guard = archive
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for index in 0..guard.len() {
            let file = match guard.by_index(index) {
                Ok(file) => file,
                Err(error) => {
                    tracing::warn!("Skipping ZIP entry {index} in {}: {error}", path.display());
                    continue;
                }
            };
            if file.is_dir() {
                continue;
            }
            let name = match file.name() {
                Ok(name) => name.into_owned(),
                Err(error) => {
                    tracing::warn!("Skipping ZIP entry {index} in {}: {error}", path.display());
                    continue;
                }
            };
            if name == "pack.mcmeta" || (name.ends_with(".json") || name.ends_with(".mcfunction")) {
                result.insert(
                    name,
                    ResourceContent::Zip {
                        archive: archive.clone(),
                        index,
                    },
                );
            }
        }
    }
    Ok(result)
}

pub(super) fn read_metadata(path: &Path) -> std::io::Result<String> {
    if path.is_dir() {
        let file = fs::File::open(path.join("pack.mcmeta"))?;
        let mut text = String::new();
        file.take(super::MAX_PACK_MCMETA_BYTES + 1)
            .read_to_string(&mut text)?;
        if text.len() as u64 > super::MAX_PACK_MCMETA_BYTES {
            return Err(std::io::Error::other("pack.mcmeta is too large"));
        }
        super::strip_json_bom(&mut text);
        return Ok(text);
    }
    let file = fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(std::io::Error::other)?;
    let mut metadata = archive
        .by_name("pack.mcmeta")
        .map_err(std::io::Error::other)?;
    if metadata.size() > super::MAX_PACK_MCMETA_BYTES {
        return Err(std::io::Error::other("pack.mcmeta is too large"));
    }
    let mut text = String::new();
    metadata.read_to_string(&mut text)?;
    super::strip_json_bom(&mut text);
    Ok(text)
}

fn apply_pack(
    pack: &str,
    metadata: &str,
    files: &BTreeMap<String, ResourceContent>,
    resources: &mut Resources,
) -> Result<(), String> {
    let metadata: Value = serde_json::from_str(metadata.trim_start_matches('\u{feff}'))
        .map_err(|error| format!("{pack}: pack.mcmeta: {error}"))?;
    if let Some(filters) = metadata.pointer("/filter/block").and_then(Value::as_array) {
        let mut patterns = Vec::with_capacity(filters.len());
        for filter in filters {
            let compile = |key| -> Result<Option<Regex>, String> {
                filter
                    .get(key)
                    .map(|value| {
                        let pattern = value
                            .as_str()
                            .ok_or_else(|| format!("{pack}: filter.{key}: expected a string"))?;
                        Regex::new(&format!("^(?:{pattern})$"))
                            .map_err(|e| format!("{pack}: filter.{key}: {e}"))
                    })
                    .transpose()
            };
            patterns.push((compile("namespace")?, compile("path")?));
        }
        // MultiPackResourceManager selects filtered namespaces before testing paths.
        resources.retain(|id, _| {
            let namespace_matches = patterns.iter().any(|(namespace, _)| {
                namespace
                    .as_ref()
                    .is_none_or(|pattern| pattern.is_match(id.namespace()))
            });
            let path_matches = patterns.iter().any(|(_, path)| {
                path.as_ref()
                    .is_none_or(|pattern| pattern.is_match(id.path()))
            });
            !(namespace_matches && path_matches)
        });
    }
    let prefixes = resource_prefixes(&metadata)?;
    let mut winning = BTreeMap::new();
    for prefix in prefixes {
        for (name, content) in files {
            let Some(name) = name.strip_prefix(&prefix) else {
                continue;
            };
            let Some((namespace, path)) = name.split_once('/') else {
                continue;
            };
            let function = path.starts_with("function/") || path.starts_with("functions/");
            if !path.ends_with(if function { ".mcfunction" } else { ".json" }) {
                continue;
            }
            let path = path
                .strip_prefix("functions/")
                .map_or_else(|| path.to_owned(), |name| format!("function/{name}"));
            let id = match Identifier::new(namespace.to_owned(), path) {
                Ok(id) => id,
                Err(error) => {
                    tracing::warn!("Invalid resource path {name} in {pack}: {error}");
                    continue;
                }
            };
            winning.insert(
                id,
                Resource {
                    pack: pack.to_owned(),
                    content: content.clone(),
                },
            );
        }
    }
    for (id, resource) in winning {
        resources.entry(id).or_default().push(resource);
    }
    Ok(())
}

pub(super) fn resource_prefixes(metadata: &Value) -> Result<Vec<String>, String> {
    let mut prefixes = vec!["data/".to_owned()];
    if let Some(overlays) = metadata
        .pointer("/overlays/entries")
        .and_then(Value::as_array)
    {
        for overlay in overlays {
            if overlay_applies(overlay)? {
                let directory = overlay
                    .get("directory")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "overlay.directory: expected a string".to_owned())?;
                if directory.is_empty()
                    || matches!(directory, "." | "..")
                    || !directory
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
                {
                    return Err(format!("invalid overlay directory {directory}"));
                }
                prefixes.push(format!("{directory}/data/"));
            }
        }
    }
    Ok(prefixes)
}

fn overlay_applies(value: &Value) -> Result<bool, String> {
    fn format(value: &Value, top: bool) -> Result<(i64, i64), String> {
        if let Some(major) = value.as_i64() {
            return Ok((major, if top { i64::MAX } else { 0 }));
        }
        let list = value
            .as_array()
            .ok_or("Expected a pack format integer or array")?;
        if list.is_empty() || list.len() > 256 {
            return Err("Expected 1 to 256 pack format numbers".to_owned());
        }
        let major = list[0].as_i64().ok_or("Invalid major pack format")?;
        let minor = list
            .get(1)
            .map_or(Ok(if top { i64::from(i32::MAX) } else { 0 }), |n| {
                n.as_i64().ok_or("Invalid minor pack format")
            })?;
        for number in list {
            if number
                .as_i64()
                .is_none_or(|number| !(0..=i64::from(i32::MAX)).contains(&number))
            {
                return Err("Pack format numbers must be nonnegative integers".to_owned());
            }
        }
        Ok((major, minor))
    }
    let version = (
        i64::from(pumpkin_data::game_version::DATA_PACK_FORMAT_MAJOR),
        i64::from(pumpkin_data::game_version::DATA_PACK_FORMAT_MINOR),
    );
    if let (Some(min), Some(max)) = (value.get("min_format"), value.get("max_format")) {
        return Ok(format(min, false)? <= version && version <= format(max, true)?);
    }
    if let Some(formats) = value.get("formats") {
        let (min, max) = if let Some(number) = formats.as_i64() {
            ((number, 0), (number, i64::MAX))
        } else if let Some(range) = formats.as_array() {
            if range.len() != 2 {
                return Err("Invalid overlay format range".to_owned());
            }
            (format(&range[0], false)?, format(&range[1], true)?)
        } else {
            (
                format(&formats["min_inclusive"], false)?,
                format(&formats["max_inclusive"], true)?,
            )
        };
        return Ok(min <= version && version <= max);
    }
    Err("Overlay is missing its format range".to_owned())
}

#[cfg(test)]
mod tests;

fn resource_identity(path: &Identifier) -> Result<Option<(String, Identifier)>, String> {
    let Some(path_part) = path
        .path()
        .strip_suffix(".json")
        .or_else(|| path.path().strip_suffix(".mcfunction"))
    else {
        return Ok(None);
    };
    let Some((kind, name)) = path_part.split_once('/') else {
        return Ok(None);
    };
    let (registry, name) = if kind == "worldgen" {
        let Some((kind, name)) = name.split_once('/') else {
            return Ok(None);
        };
        (format!("minecraft:worldgen/{kind}"), name)
    } else {
        if matches!(kind, "tags" | "datapacks") {
            return Ok(None);
        }
        let registry = super::dynamic_registry_loader::DYNAMIC_REGISTRIES
            .iter()
            .find(|(_, directories)| directories.contains(&kind))
            .map_or_else(
                || format!("minecraft:{kind}"),
                |(registry, _)| (*registry).to_owned(),
            );
        (registry, name)
    };
    Ok(Some((
        registry,
        Identifier::new(path.namespace().to_owned(), name.to_owned())
            .map_err(|error| error.to_string())?,
    )))
}

fn read_resource(
    path: &Identifier,
    resource: &Resource,
    total: &mut usize,
) -> Result<String, String> {
    let json = resource
        .content
        .read()
        .map_err(|error| format!("{path} from {}: {error}", resource.pack))?;
    if !matches!(resource.content, ResourceContent::Text(_)) {
        *total = total.saturating_add(json.len());
    }
    if *total > MAX_ADVANCEMENT_SNAPSHOT_BYTES {
        return Err("Advancement snapshot is too large".to_owned());
    }
    Ok(json.trim_start_matches('\u{feff}').to_owned())
}

#[cfg(test)]
mod vanilla_codec_tests {
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "Decodes and checks the full vanilla advancement set"
    )]
    fn official_advancements_decode_with_registry_context() -> Result<(), String> {
        let world = tempfile::tempdir().map_err(|error| error.to_string())?;
        let definitions = super::prepare(world.path(), &["vanilla".to_owned()])?;
        for (id, definition) in &definitions.definitions {
            for (name, criterion) in &definition.criteria {
                assert!(
                    criterion.conditions().is_supported(),
                    "{id}/{name} failed to compile: {:?}",
                    criterion.conditions().unsupported_paths()
                );
            }
        }
        if definitions.definitions.len()
            != pumpkin_data::advancement_definition::VANILLA_ADVANCEMENTS.len()
        {
            return Err("Vanilla advancement count changed during decoding".to_owned());
        }
        for path in [
            "husbandry/bred_all_animals",
            "husbandry/complete_catalogue",
            "husbandry/whole_pack",
            "adventure/heart_transplanter",
            "adventure/read_power_of_chiseled_bookshelf",
            "husbandry/place_dried_ghast_in_water",
            "husbandry/plant_any_sniffer_seed",
            "husbandry/plant_seed",
            "husbandry/kill_axolotl_target",
            "nether/all_effects",
            "nether/all_potions",
            "adventure/lighten_up",
            "adventure/bullseye",
            "adventure/minecraft_trials_edition",
            "end/find_end_city",
            "nether/find_bastion",
            "nether/find_fortress",
            "story/follow_ender_eye",
            "adventure/brush_armadillo",
            "husbandry/feed_snifflet",
            "husbandry/leash_all_frog_variants",
            "husbandry/repair_wolf_armor",
            "husbandry/uh_oh",
            "nether/distract_piglin",
            "adventure/fall_from_world_height",
            "adventure/who_needs_rockets",
            "adventure/arbalistic",
            "adventure/two_birds_one_arrow",
            "adventure/whos_the_pillager_now",
            "adventure/lightning_rod_with_villager_no_fire",
            "adventure/very_very_frightening",
            "adventure/overoverkill",
            "adventure/shoot_arrow",
            "adventure/throw_trident",
            "story/deflect_arrow",
            "adventure/spyglass_at_dragon",
            "adventure/spyglass_at_ghast",
            "adventure/spyglass_at_parrot",
            "end/levitate",
            "nether/fast_travel",
            "nether/ride_strider_in_overworld_lava",
            "adventure/craft_decorated_pot_using_only_sherds",
            "adventure/crafters_crafting_crafters",
            "adventure/summon_iron_golem",
            "nether/summon_wither",
            "end/respawn_dragon",
            "adventure/spear_many_mobs",
            "nether/ride_strider",
            "husbandry/silk_touch_nest",
            "husbandry/allay_deliver_item_to_player",
            "husbandry/remove_wolf_armor",
            "husbandry/fishy_business",
            "adventure/play_jukebox_in_meadows",
            "adventure/revaulting",
            "adventure/under_lock_and_key",
            "adventure/use_lodestone",
            "husbandry/allay_deliver_cake_to_note_block",
            "husbandry/make_a_sign_glow",
            "husbandry/safely_harvest_honey",
            "husbandry/wax_off",
            "husbandry/wax_on",
            "nether/charge_respawn_anchor",
        ] {
            let id = pumpkin_util::identifier::Identifier::vanilla_static(path);
            for (name, criterion) in &definitions.definitions[&id].criteria {
                assert!(
                    criterion.conditions().is_supported(),
                    "{id}/{name} failed to compile: {:?}",
                    criterion.conditions().unsupported_paths()
                );
            }
        }
        let id = pumpkin_util::identifier::Identifier::vanilla_static("adventure/blowback");
        let conditions = definitions.definitions[&id].criteria["blowback"].conditions();
        let pumpkin_data::advancement_condition::CriterionConditions::KilledByEntity {
            entity,
            killing_blow,
        } = conditions.as_ref()
        else {
            return Err(format!(
                "Blowback conditions were not compiled: {conditions:?}"
            ));
        };
        assert!(entity.is_some());
        let blow = killing_blow.as_ref().ok_or("missing killing blow")?;
        assert_eq!(blow.tags.len(), 1);
        assert!(blow.tags[0].1);
        assert!(blow.tags[0].0.contains(&"minecraft:wind_charge".to_owned()));
        assert!(matches!(
            &blow.direct_entity,
            Some(pumpkin_data::advancement_condition::ContextEntity(parts))
                if parts.iter().any(|part| matches!(part,
                pumpkin_data::advancement_condition::EntityPart::Types(types)
                    if types.patterns == ["minecraft:breeze_wind_charge"]))
        ));
        Ok(())
    }
}
