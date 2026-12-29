pub(crate) mod advancement_resources;
pub mod context_provider_loader;
pub mod damage_type_loader;
pub(crate) mod definition_codec;
mod dimension_type;
pub mod dynamic_registry_loader;
pub mod dynamic_registry_manager;
pub mod function_loader;
pub mod item_modifier_loader;
pub mod loot_table_loader;
pub mod predicate_loader;
pub mod recipe_loader;
pub mod resource_snapshot;
pub mod slot_source_loader;
pub mod structure_loader;
pub mod tag_loader;
pub mod test_loader;
pub mod trade_loader;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use pumpkin_world::world_info::{
    DEFAULT_ENABLED_DATA_PACK, Dimensions, GeneratorSettings, LevelData, WorldInfoError,
    feature_flags,
};
use std::sync::{Arc, RwLock};
use tracing::{info, warn};

use pumpkin_data::damage::DamageType;
use pumpkin_data::registry::RegistryEntryData;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_nbt::{NbtCompound, nbt_compress::read_gzip_compound_tag};
use pumpkin_util::loot_table::DynamicLootTable;

use crate::command::context::command_source::CommandSource;
use crate::server::Server;
use crate::server::recipe::RecipeManager;
use crate::world::loot::LootTableHandle;

use self::damage_type_loader::{DamageTypeDefinition, DamageTypeEntry, DamageTypeRegistry};
use self::test_loader::{
    TestInstance, TestInstanceRegistry, load_test_instances_from_dir, to_registry_entry,
};
use self::trade_loader::{DynamicVillagerTradeSet, TradeRegistry};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPackData {
    pub namespace: String,
    pub id: String,
    pub version: String,
}

#[derive(Clone, Debug)]
pub struct LoadedDatapack {
    pub id: String,
    pub name: String,
    pub description: String,
    pub pack_format: u32,
    pub root_path: PathBuf,
    pub recipe_count: usize,
    pub function_count: usize,
    pub known_packs: Vec<KnownPackData>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatapackInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub pack_format: u32,
    pub is_enabled: bool,
    pub recipe_count: usize,
    pub function_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatapackEnablePosition {
    First,
    Last,
    Before(String),
    After(String),
}

pub struct DatapackManager {
    loaded_packs: RwLock<Vec<LoadedDatapack>>,
    test_instances: RwLock<TestInstanceRegistry>,
    damage_types: RwLock<DamageTypeRegistry>,
    dynamic_registries: RwLock<HashMap<String, HashMap<String, RegistryEntryData>>>,
    pub dynamic_registry_manager: Arc<dynamic_registry_manager::DynamicRegistryManager>,
    trade_registry: RwLock<TradeRegistry>,
    pub(crate) advancement_definitions: Arc<arc_swap::ArcSwap<resource_snapshot::ResourceSnapshot>>,
}

fn share_function_bodies(
    functions: HashMap<String, Vec<String>>,
) -> HashMap<String, Arc<[String]>> {
    functions
        .into_iter()
        .map(|(name, lines)| (name, lines.into()))
        .collect()
}

/// Maximum nested functions per command chain. Far below vanilla's `maxCommandChainLength`
/// (65536): each level costs stack frames and a Rust stack overflow aborts the process.
pub const MAX_FUNCTION_CHAIN_DEPTH: usize = 256;

/// Maximum dispatched commands per chain (vanilla `maxCommandChainLength` default).
/// Depth alone cannot bound a fanning chain, which grows exponentially without nesting deep.
pub const MAX_FUNCTION_CHAIN_COMMANDS: usize = 65536;

thread_local! {
    static FUNCTION_CHAIN_SNAPSHOT: RefCell<Option<Arc<resource_snapshot::ResourceSnapshot>>> = const { RefCell::new(None) };
    /// How many functions the current thread is currently executing, nested.
    static FUNCTION_CHAIN_DEPTH: Cell<usize> = const { Cell::new(0) };
    /// How many command lines the current chain has dispatched so far.
    static FUNCTION_CHAIN_COMMANDS: Cell<usize> = const { Cell::new(0) };
    /// Depth limit tripped somewhere in the chain; tells every level to stop.
    static FUNCTION_CHAIN_HIT_DEPTH_LIMIT: Cell<bool> = const { Cell::new(false) };
    /// Command budget tripped somewhere in the chain; tells every level to stop.
    static FUNCTION_CHAIN_HIT_COMMAND_LIMIT: Cell<bool> = const { Cell::new(false) };
}

/// Why a function could not be executed.
#[derive(Debug, PartialEq, Eq)]
pub enum FunctionRunError {
    /// The function or function tag does not exist, or could not be read.
    Unknown(String),
    /// The command chain already nested [`MAX_FUNCTION_CHAIN_DEPTH`] functions.
    ChainLimitExceeded,
    /// The command chain dispatched [`MAX_FUNCTION_CHAIN_COMMANDS`] commands.
    CommandChainLimitExceeded,
}

impl fmt::Display for FunctionRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(reason) => f.write_str(reason),
            Self::ChainLimitExceeded => write!(
                f,
                "Maximum number of nested function calls reached ({MAX_FUNCTION_CHAIN_DEPTH})"
            ),
            Self::CommandChainLimitExceeded => write!(
                f,
                "Maximum number of commands in a function chain reached ({MAX_FUNCTION_CHAIN_COMMANDS})"
            ),
        }
    }
}

/// Counts nested function entries on this thread; the guard releases its level on drop.
struct FunctionChainGuard;

struct FunctionSnapshotGuard(Option<Arc<resource_snapshot::ResourceSnapshot>>);

impl Drop for FunctionSnapshotGuard {
    fn drop(&mut self) {
        FUNCTION_CHAIN_SNAPSHOT.with(|snapshot| snapshot.replace(self.0.take()));
    }
}

impl FunctionChainGuard {
    fn enter() -> Result<Self, FunctionRunError> {
        FUNCTION_CHAIN_DEPTH.with(|depth| {
            if depth.get() >= MAX_FUNCTION_CHAIN_DEPTH {
                FUNCTION_CHAIN_HIT_DEPTH_LIMIT.with(|hit| hit.set(true));
                return Err(FunctionRunError::ChainLimitExceeded);
            }
            depth.set(depth.get() + 1);
            Ok(Self)
        })
    }

    /// Records one dispatched line against the chain budget; false means stop the chain.
    fn count_command() -> bool {
        FUNCTION_CHAIN_COMMANDS.with(|commands| {
            let count = commands.get() + 1;
            commands.set(count);
            if count > MAX_FUNCTION_CHAIN_COMMANDS {
                FUNCTION_CHAIN_HIT_COMMAND_LIMIT.with(|hit| hit.set(true));
                return false;
            }
            true
        })
    }
}

impl Drop for FunctionChainGuard {
    fn drop(&mut self) {
        // Only ever dropped after a successful `enter`, so the depth cannot underflow.
        let outermost = FUNCTION_CHAIN_DEPTH.with(|depth| {
            let outer = depth.get() - 1;
            depth.set(outer);
            outer
        });
        if outermost == 0 {
            // Outermost chain ended; reset the budget and fail flags for the next chain.
            FUNCTION_CHAIN_COMMANDS.with(|commands| commands.set(0));
            FUNCTION_CHAIN_HIT_DEPTH_LIMIT.with(|hit| hit.set(false));
            FUNCTION_CHAIN_HIT_COMMAND_LIMIT.with(|hit| hit.set(false));
        }
    }
}

/// True while inside a nested function call; nested calls must not report their own result.
#[must_use]
pub fn is_nested_function_call() -> bool {
    FUNCTION_CHAIN_DEPTH.with(Cell::get) > 0
}

impl Default for DatapackManager {
    fn default() -> Self {
        Self::new()
    }
}

impl DatapackManager {
    #[must_use]
    pub fn new() -> Self {
        Self {
            loaded_packs: RwLock::new(Vec::new()),
            test_instances: RwLock::new(HashMap::new()),
            damage_types: RwLock::new(HashMap::new()),
            dynamic_registries: RwLock::new(HashMap::new()),
            dynamic_registry_manager: Arc::new(
                dynamic_registry_manager::DynamicRegistryManager::new(
                    pumpkin_data::packet::CURRENT_MC_VERSION,
                ),
            ),
            trade_registry: RwLock::new(TradeRegistry::new()),
            advancement_definitions: Arc::new(arc_swap::ArcSwap::from_pointee(
                resource_snapshot::ResourceSnapshot::default(),
            )),
        }
    }

    pub fn load_all(
        &self,
        world_path: &Path,
        enabled_packs: &[String],
        recipe_manager: &RecipeManager,
    ) -> Result<(), String> {
        self.load_all_with_dimensions(world_path, enabled_packs, recipe_manager, None)
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn load_all_with_dimensions(
        &self,
        world_path: &Path,
        enabled_packs: &[String],
        recipe_manager: &RecipeManager,
        mut dimension_definitions: Option<&mut HashMap<String, serde_json::Value>>,
    ) -> Result<(), String> {
        let prepared_frozen = self.dynamic_registry_manager.is_frozen();
        let advancements = advancement_resources::prepare_for_runtime(
            world_path,
            enabled_packs,
            &self.dynamic_registry_manager,
        )?;
        let datapacks_dir = world_path.join("datapacks");
        let mut worldgen = WorldgenPaths::default();
        let mut loaded_packs_vec = Vec::new();
        let mut all_test_instances: TestInstanceRegistry = HashMap::new();
        let mut all_damage_type_defs: HashMap<String, DamageTypeDefinition> = HashMap::new();

        // Embedded test instances are compile-time constants and always load,
        // so on-disk packs can override them by id.
        let embedded_count = test_loader::load_embedded_test_instances(&mut all_test_instances);
        if embedded_count > 0 {
            info!("Loaded {embedded_count} embedded test instance(s)");
        }
        let mut all_dynamic_registries: HashMap<String, HashMap<String, RegistryEntryData>> =
            HashMap::new();
        let environment_count = test_loader::load_test_environments(
            all_dynamic_registries
                .entry("minecraft:test_environment".to_string())
                .or_default(),
        );
        if environment_count > 0 {
            info!("Loaded {environment_count} environment(s)");
        }
        let mut all_trade_registry = TradeRegistry::new();
        let mut pack_tags = tag_loader::PackTags::default();
        let mut acc = PackContentAccumulators {
            test_instances: &mut all_test_instances,
            damage_types: &mut all_damage_type_defs,
            dynamic_registries: &mut all_dynamic_registries,
            dimension_definitions: dimension_definitions.as_deref_mut(),
            trade_registry: &mut all_trade_registry,
            worldgen: &mut worldgen,
            tags: &mut pack_tags,
        };

        load_enabled_packs(
            &datapacks_dir,
            enabled_packs,
            &mut acc,
            &mut loaded_packs_vec,
        );

        for pack in &mut loaded_packs_vec {
            if let Some((recipes, functions)) = advancements.pack_counts.get(&pack.id) {
                pack.recipe_count = *recipes;
                pack.function_count = *functions;
            }
        }
        info!(
            "Loaded {} advancement(s), {} recipe(s), {} function(s), {} loot table(s)",
            advancements.definitions.len(),
            advancements.recipes.len(),
            advancements.functions.len(),
            advancements.loot_tables.len()
        );

        all_dynamic_registries.retain(|registry, _| {
            !dynamic_registry_loader::DYNAMIC_REGISTRIES
                .iter()
                .any(|(kind, _)| *kind == registry)
        });
        test_loader::load_test_environments(
            all_dynamic_registries
                .entry("minecraft:test_environment".to_owned())
                .or_default(),
        );
        if let Some(dimensions) = dimension_definitions.as_deref_mut() {
            dimensions.clear();
        }
        for ((registry, id), value) in advancements.json.iter() {
            if !dynamic_registry_loader::DYNAMIC_REGISTRIES
                .iter()
                .any(|(kind, _)| *kind == registry)
            {
                continue;
            }
            all_dynamic_registries
                .entry(registry.clone())
                .or_default()
                .insert(
                    id.to_string(),
                    RegistryEntryData {
                        entry_id: id.to_string(),
                        data: Some(dynamic_registry_loader::json_to_registry_nbt_bytes(value)),
                    },
                );
            if registry == "minecraft:dimension"
                && let Some(dimensions) = dimension_definitions.as_deref_mut()
            {
                dimensions.insert(id.to_string(), value.clone());
            }
        }

        let damage_type_registry = build_damage_type_registry(all_damage_type_defs);

        // Vanilla only reloads loot, predicates, modifiers, advancements and recipes. Biomes,
        // damage types and the other synced registries keep their startup contents, so the raw
        // IDs clients, chunks and plugins hold stay valid.
        for (id, entry) in &damage_type_registry {
            all_dynamic_registries
                .entry("minecraft:damage_type".to_string())
                .or_default()
                .insert(id.clone(), entry.to_registry_entry());
        }
        self.dynamic_registry_manager
            .apply_custom_registries(all_dynamic_registries, prepared_frozen, |registries| {
                register_command_damage_types(&damage_type_registry);
                *self
                    .damage_types
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = damage_type_registry;
                *self
                    .dynamic_registries
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = registries;
            })
            .map_err(|error| format!("Failed to load dynamic registries: {error:?}"))?;
        structure_loader::clear_dynamic_worldgen_data();
        for (namespace, path) in worldgen.structures {
            let _ = structure_loader::load_structures_from_dir(&namespace, &path);
        }
        for (namespace, path) in worldgen.pools {
            let _ = structure_loader::load_template_pools_from_dir(&namespace, &path);
        }
        for (namespace, path) in worldgen.processors {
            let _ = structure_loader::load_processor_lists_from_dir(&namespace, &path);
        }
        pumpkin_data::loaded_tags::load(pack_tags.resolve(&self.dynamic_registry_manager));

        *self
            .loaded_packs
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = loaded_packs_vec;
        *self
            .test_instances
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = all_test_instances;

        *self
            .trade_registry
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = all_trade_registry;
        recipe_manager.bind_resources(self.advancement_definitions.clone());
        self.advancement_definitions.store(advancements);
        Ok(())
    }

    #[must_use]
    pub fn get_predicate(&self, id: &str) -> Option<serde_json::Value> {
        self.advancement_definitions
            .load()
            .json("minecraft:predicate", id)
            .cloned()
    }

    #[must_use]
    pub fn get_predicate_ids(&self) -> Vec<String> {
        self.advancement_definitions
            .load()
            .ids("minecraft:predicate")
    }

    #[must_use]
    pub fn get_item_modifier(&self, id: &str) -> Option<serde_json::Value> {
        self.advancement_definitions
            .load()
            .json("minecraft:item_modifier", id)
            .cloned()
    }

    #[must_use]
    pub fn get_item_modifier_ids(&self) -> Vec<String> {
        self.advancement_definitions
            .load()
            .ids("minecraft:item_modifier")
    }

    #[must_use]
    pub fn get_slot_source(&self, id: &str) -> Option<serde_json::Value> {
        self.advancement_definitions
            .load()
            .json("minecraft:slot_source", id)
            .cloned()
    }

    #[must_use]
    pub fn get_slot_source_ids(&self) -> Vec<String> {
        self.advancement_definitions
            .load()
            .ids("minecraft:slot_source")
    }

    #[must_use]
    pub fn get_tag_values(&self, category: &str, tag_id: &str) -> Option<Vec<String>> {
        self.advancement_definitions
            .load()
            .tag(category, tag_id)
            .map(|values| values.iter().map(ToString::to_string).collect())
    }

    #[must_use]
    pub fn get_tags_for_category(&self, category: &str) -> HashMap<String, Vec<String>> {
        let snapshot = self.advancement_definitions.load();
        let category = category.strip_prefix("minecraft:").unwrap_or(category);
        snapshot
            .tags
            .iter()
            .filter(|((registry, _), _)| {
                registry.strip_prefix("minecraft:").unwrap_or(registry) == category
            })
            .map(|((_, id), entries)| {
                (
                    id.to_string(),
                    entries.iter().map(ToString::to_string).collect(),
                )
            })
            .collect()
    }

    pub fn get_advancement(
        &self,
        id: &str,
    ) -> Option<Arc<pumpkin_data::advancement_definition::AdvancementDefinition>> {
        let id = pumpkin_util::identifier::Identifier::parse(id).ok()?;
        self.advancement_definitions
            .load()
            .definitions
            .get(&id)
            .cloned()
    }

    pub fn get_advancement_ids(&self) -> Vec<String> {
        self.advancement_definitions
            .load()
            .definitions
            .keys()
            .map(ToString::to_string)
            .collect()
    }

    pub fn get_loaded_packs(&self) -> Vec<LoadedDatapack> {
        self.loaded_packs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn get_functions(&self) -> HashMap<String, Vec<String>> {
        self.advancement_definitions
            .load()
            .functions
            .iter()
            .map(|(id, lines)| (id.clone(), lines.to_vec()))
            .collect()
    }

    pub fn get_test_instance(&self, name: &str) -> Option<TestInstance> {
        self.test_instances
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .cloned()
    }

    pub fn get_test_instance_names(&self) -> Vec<String> {
        let test_instances = self
            .test_instances
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut names: Vec<_> = test_instances.keys().cloned().collect();
        names.sort_unstable();
        names
    }

    #[must_use]
    pub fn get_context_int_provider(&self, id: &str) -> Option<NbtTag> {
        let id = pumpkin_util::identifier::Identifier::parse(id).ok()?;
        self.advancement_definitions
            .load()
            .context_int_providers
            .get(&id.to_string())
            .cloned()
    }

    #[must_use]
    pub fn get_context_float_provider(&self, id: &str) -> Option<NbtTag> {
        let id = pumpkin_util::identifier::Identifier::parse(id).ok()?;
        self.advancement_definitions
            .load()
            .context_float_providers
            .get(&id.to_string())
            .cloned()
    }

    #[must_use]
    pub fn get_context_int_provider_names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .advancement_definitions
            .load()
            .context_int_providers
            .keys()
            .cloned()
            .collect();
        names.sort_unstable();
        names
    }

    #[must_use]
    pub fn get_context_float_provider_names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .advancement_definitions
            .load()
            .context_float_providers
            .keys()
            .cloned()
            .collect();
        names.sort_unstable();
        names
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "Preserves the existing public ownership contract"
    )]
    pub fn insert_context_int_provider(&self, id: String, tag: NbtTag) {
        let Ok(id) = pumpkin_util::identifier::Identifier::parse(&id) else {
            return;
        };
        self.advancement_definitions.rcu(|old| {
            let mut next = (**old).clone();
            Arc::make_mut(&mut next.context_int_providers).insert(id.to_string(), tag.clone());
            next.insert_runtime_entry("minecraft:context_int_provider", id.clone());
            next
        });
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "Preserves the existing public ownership contract"
    )]
    pub fn insert_context_float_provider(&self, id: String, tag: NbtTag) {
        let Ok(id) = pumpkin_util::identifier::Identifier::parse(&id) else {
            return;
        };
        self.advancement_definitions.rcu(|old| {
            let mut next = (**old).clone();
            Arc::make_mut(&mut next.context_float_providers).insert(id.to_string(), tag.clone());
            next.insert_runtime_entry("minecraft:context_float_provider", id.clone());
            next
        });
    }

    #[must_use]
    pub fn get_loot_table(&self, key: &str) -> Option<LootTableHandle> {
        let snapshot = self.advancement_definitions.load();
        let id = pumpkin_util::identifier::Identifier::parse(key).ok()?;
        snapshot
            .loot_tables
            .get(&id.to_string())
            .cloned()
            .map(|table| LootTableHandle::Snapshot {
                table,
                tables: snapshot.loot_tables.clone(),
                predicates: snapshot.predicates.clone(),
            })
    }

    #[must_use]
    pub fn get_loot_table_names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .advancement_definitions
            .load()
            .loot_tables
            .keys()
            .cloned()
            .collect();
        names.sort_unstable();
        names
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "Preserves the existing public ownership contract"
    )]
    pub fn insert_loot_table(&self, key: String, table: Arc<DynamicLootTable>) {
        let Ok(id) = pumpkin_util::identifier::Identifier::parse(&key) else {
            return;
        };
        self.advancement_definitions.rcu(|old| {
            let mut next = (**old).clone();
            Arc::make_mut(&mut next.loot_tables).insert(id.to_string(), table.clone());
            next.insert_runtime_entry("minecraft:loot_table", id.clone());
            next
        });
    }

    pub fn remove_loot_table(&self, key: &str) {
        let Ok(id) = pumpkin_util::identifier::Identifier::parse(key) else {
            return;
        };
        self.advancement_definitions.rcu(|old| {
            let mut next = (**old).clone();
            Arc::make_mut(&mut next.loot_tables).remove(&id.to_string());
            next.remove_runtime_entry("minecraft:loot_table", &id);
            next
        });
    }

    #[must_use]
    pub fn get_damage_type(&self, id: &str) -> Option<DamageType> {
        let guard = self
            .damage_types
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let full_id = if id.contains(':') {
            id.to_string()
        } else {
            format!("minecraft:{id}")
        };
        guard
            .get(&full_id)
            .or_else(|| guard.get(id))
            .map(|e| e.damage_type)
    }

    #[must_use]
    pub fn get_damage_type_names(&self) -> Vec<String> {
        let guard = self
            .damage_types
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut names: Vec<_> = guard.keys().cloned().collect();
        names.sort_unstable();
        names
    }

    #[must_use]
    pub fn get_damage_type_registry_map(&self) -> HashMap<String, DamageTypeEntry> {
        self.damage_types
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn get_all_damage_type_registry_entries(&self) -> Vec<RegistryEntryData> {
        let guard = self
            .damage_types
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut entries: Vec<RegistryEntryData> = guard
            .values()
            .map(DamageTypeEntry::to_registry_entry)
            .collect();
        entries.sort_by(|a, b| a.entry_id.cmp(&b.entry_id));
        entries
    }

    #[must_use]
    pub fn merge_damage_type_entries(
        &self,
        vanilla_entries: &[RegistryEntryData],
    ) -> Vec<RegistryEntryData> {
        let guard = self
            .damage_types
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        merge_damage_type_entries(vanilla_entries, &guard)
    }

    #[must_use]
    pub fn merge_registry_entries(
        &self,
        registry_id: &str,
        vanilla_entries: &[RegistryEntryData],
    ) -> Vec<RegistryEntryData> {
        let guard = self
            .dynamic_registries
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let custom = guard
            .get(registry_id)
            .or_else(|| guard.get(&format!("minecraft:{registry_id}")))
            .or_else(|| {
                registry_id
                    .strip_prefix("minecraft:")
                    .and_then(|r| guard.get(r))
            });
        custom.map_or_else(
            || vanilla_entries.iter().map(clone_registry_entry).collect(),
            |custom| {
                dynamic_registry_loader::merge_dynamic_registry_entries(vanilla_entries, custom)
            },
        )
    }

    #[must_use]
    pub fn get_custom_registry_entry(
        &self,
        registry_id: &str,
        entry_id: &str,
    ) -> Option<RegistryEntryData> {
        let guard = self
            .dynamic_registries
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let custom_map = guard
            .get(registry_id)
            .or_else(|| guard.get(&format!("minecraft:{registry_id}")))
            .or_else(|| {
                registry_id
                    .strip_prefix("minecraft:")
                    .and_then(|r| guard.get(r))
            })?;
        custom_map.get(entry_id).map(clone_registry_entry)
    }

    #[must_use]
    pub fn get_custom_registry_entries(&self, registry_id: &str) -> Vec<RegistryEntryData> {
        let guard = self
            .dynamic_registries
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let custom_map = guard
            .get(registry_id)
            .or_else(|| guard.get(&format!("minecraft:{registry_id}")))
            .or_else(|| {
                registry_id
                    .strip_prefix("minecraft:")
                    .and_then(|r| guard.get(r))
            });
        custom_map.map_or_else(Vec::new, |entries| {
            let mut list: Vec<_> = entries.values().map(clone_registry_entry).collect();
            list.sort_by(|a, b| a.entry_id.cmp(&b.entry_id));
            list
        })
    }

    /// Applies datapack generator overrides to the dimensions opened at startup.
    pub(crate) fn resolve_dimensions(
        mut dimensions: Dimensions,
        mut dimension_definitions: HashMap<String, serde_json::Value>,
        enabled: &[pumpkin_data::dimension::Dimension],
    ) -> Result<Dimensions, WorldInfoError> {
        for dimension in enabled {
            let id = dimension.minecraft_name;
            let Some(definition) = dimension_definitions.remove(id) else {
                continue;
            };
            if definition
                .pointer("/generator/type")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|generator_type| generator_type != "minecraft:flat")
            {
                continue;
            }
            let invalid = |message| {
                WorldInfoError::DeserializationError(format!(
                    "Datapack dimension '{id}': {message}"
                ))
            };
            let resolved: pumpkin_world::world_info::Dimension =
                serde_json::from_value(definition).map_err(|error| invalid(error.to_string()))?;

            if resolved.dimension_type != id {
                return Err(invalid(format!(
                    "expected dimension type '{id}', found '{}'",
                    resolved.dimension_type
                )));
            }
            if resolved
                .generator
                .settings
                .as_ref()
                .and_then(GeneratorSettings::as_flat_settings)
                .is_none()
            {
                return Err(invalid("expected valid minecraft:flat settings".to_owned()));
            }
            dimensions.insert(id.to_owned(), resolved);
        }
        Ok(dimensions)
    }

    #[must_use]
    pub fn get_dynamic_registry_ids(&self) -> Vec<String> {
        let guard = self
            .dynamic_registries
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ids: Vec<_> = guard.keys().cloned().collect();
        ids.sort();
        ids
    }

    #[must_use]
    pub fn get_dynamic_registry_raw_id(&self, registry_id: &str, entry_id: &str) -> Option<u32> {
        self.dynamic_registry_manager
            .get_raw_id(registry_id, entry_id)
    }

    #[must_use]
    pub fn get_dynamic_registry_entry_id(&self, registry_id: &str, raw_id: u32) -> Option<String> {
        self.dynamic_registry_manager
            .get_entry_id(registry_id, raw_id)
    }

    #[must_use]
    pub fn get_dynamic_registry_entry_data(
        &self,
        registry_id: &str,
        entry_id: &str,
    ) -> Option<Box<[u8]>> {
        self.dynamic_registry_manager
            .get_entry_data(registry_id, entry_id)
    }

    #[must_use]
    pub fn get_dynamic_registry_entries(&self, registry_id: &str) -> Vec<RegistryEntryData> {
        self.dynamic_registry_manager
            .get_registry_entries(registry_id)
    }

    pub fn register_dynamic_registry_entry(
        &self,
        registry_id: &str,
        entry_id: String,
        data: Box<[u8]>,
        max_raw_id: u32,
    ) -> Result<u32, dynamic_registry_manager::RegisterEntryError> {
        self.dynamic_registry_manager
            .register_entry(registry_id, entry_id, data, max_raw_id)
    }

    #[must_use]
    pub fn has_dynamic_registry_entry(&self, registry_id: &str, entry_id: &str) -> bool {
        self.dynamic_registry_manager
            .contains_entry(registry_id, entry_id)
    }

    #[must_use]
    pub fn get_all_synced_registries(&self) -> Vec<pumpkin_data::registry::Registry> {
        let mut registries = self
            .dynamic_registry_manager
            .get_synced_registries_for_client();
        if let Some(test_instances) = registries
            .iter_mut()
            .find(|registry| registry.registry_id == "minecraft:test_instance")
        {
            test_instances.registry_entries = self.get_test_instance_registry_entries();
        }
        registries
    }

    #[must_use]
    pub fn is_in_tag(&self, category: &str, tag_id: &str, entry_id: &str) -> bool {
        self.advancement_definitions
            .load()
            .tag(category, tag_id)
            .is_some_and(|values| {
                pumpkin_util::identifier::Identifier::parse(entry_id)
                    .is_ok_and(|id| values.contains(&id))
            })
    }

    #[must_use]
    pub fn get_tag_entries(&self, category: &str, tag_id: &str) -> Option<Vec<String>> {
        self.get_tag_values(category, tag_id)
    }

    #[must_use]
    pub fn get_villager_trade_set(
        &self,
        profession: &str,
        level: i32,
    ) -> Option<DynamicVillagerTradeSet> {
        let registry = self
            .trade_registry
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registry.get_villager_trade_set(profession, level)
    }

    #[must_use]
    pub fn get_wandering_trader_trade_set(&self, tier: &str) -> Option<DynamicVillagerTradeSet> {
        let registry = self
            .trade_registry
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registry.get_wandering_trader_trade_set(tier)
    }

    #[must_use]
    pub fn get_trade_set(&self, key: &str) -> Option<DynamicVillagerTradeSet> {
        let registry = self
            .trade_registry
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registry.resolve_trade_set(key)
    }

    /// Returns datapack test instances in the protocol's synced-registry entry format.
    /// The vanilla Test Instance Block renderer resolves required/padding/base rotation
    /// through this registry using the controller's `data.test` resource key.
    pub fn get_test_instance_registry_entries(&self) -> Vec<RegistryEntryData> {
        let test_instances = self
            .test_instances
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut entries: Vec<_> = test_instances
            .iter()
            .map(|(id, instance)| to_registry_entry(id.clone(), instance))
            .collect();
        entries.sort_unstable_by(|left, right| left.entry_id.cmp(&right.entry_id));
        entries
    }

    /// Returns the list of known packs for client configuration / pack synchronization,
    /// matching vanilla's `server.getResourceManager().listPacks().flatMap(p -> p.location().knownPackInfo().stream())`.
    pub fn get_known_packs<'a>(
        &self,
        server: &Server,
        server_version: &'a str,
        loaded_packs: &'a [LoadedDatapack],
    ) -> Vec<pumpkin_protocol::KnownPack<'a>> {
        use pumpkin_protocol::KnownPack;

        let mut known_packs = Vec::new();

        // 1. Primary vanilla core pack
        known_packs.push(KnownPack {
            namespace: "minecraft",
            id: "core",
            version: server_version,
        });

        // 2. Built-in feature packs that are enabled, vanilla `KnownPack.vanilla(id)`
        let enabled_packs = Self::get_enabled_packs(server);
        for pack_name in &enabled_packs {
            let Some(feature_pack) = loaded_packs
                .iter()
                .find(|pack| pack.id == *pack_name && !pack.id.starts_with("file/"))
            else {
                continue;
            };
            let pack = KnownPack {
                namespace: "minecraft",
                id: &feature_pack.id,
                version: server_version,
            };
            if !known_packs
                .iter()
                .any(|p| p.namespace == pack.namespace && p.id == pack.id)
            {
                known_packs.push(pack);
            }
        }

        // 3. Loaded packs with known_pack info from pack.mcmeta
        for pack in loaded_packs {
            for kp in &pack.known_packs {
                let p = KnownPack {
                    namespace: &kp.namespace,
                    id: &kp.id,
                    version: &kp.version,
                };
                if !known_packs.iter().any(|existing| {
                    existing.namespace == p.namespace
                        && existing.id == p.id
                        && existing.version == p.version
                }) {
                    known_packs.push(p);
                }
            }
        }

        known_packs
    }

    /// Vanilla `WorldDataConfiguration.enabledFeatures`: fixed when the world loads.
    #[must_use]
    pub fn get_enabled_features(server: &Server) -> Vec<&'static str> {
        server
            .level_info
            .load()
            .enabled_features
            .iter()
            .filter_map(|feature| feature_flags::ALL.iter().find(|flag| **flag == feature))
            .copied()
            .collect()
    }

    #[must_use]
    pub fn is_feature_enabled(server: &Server, feature: &str) -> bool {
        server.level_info.load().is_feature_enabled(feature)
    }

    /// The flags `pack` requests that this world doesn't have; vanilla won't enable it then.
    /// `None` when vanilla can't read the pack at all.
    #[must_use]
    pub fn missing_features(server: &Server, pack: &str) -> Option<Vec<&'static str>> {
        if Self::is_embedded_pack(pack) {
            return Some(Vec::new());
        }
        let available = available_packs(&server.basic_config.get_world_path(), false);
        let pack = available.iter().find(|available| available.id == pack)?;
        Some(missing_flags(
            &pack.requested_features,
            &server.level_info.load().enabled_features,
        ))
    }

    /// Vanilla `DataPackCommand.getPack`: a feature pack that requests flags can't be disabled.
    #[must_use]
    pub fn is_feature_pack(pack: &str) -> bool {
        feature_packs().iter().any(|feature_pack| {
            feature_pack.id == pack && !feature_pack.requested_features.is_empty()
        })
    }

    /// Vanilla `MinecraftServer.configurePackRepository`: the packs and features `level` runs
    /// with. A new world allows every feature, an existing one only the features it was saved
    /// with, which it also keeps.
    pub fn configure_world_packs(world_path: &Path, level: &mut LevelData, new_world: bool) {
        let available = available_packs(world_path, true);
        let legacy = !new_world && level.enabled_features_missing;
        if legacy {
            enable_legacy_pack_features(level, &available);
        }
        let saved: Vec<&'static str> = level
            .enabled_features
            .iter()
            .filter_map(|feature| {
                let flag = feature_flags::ALL.iter().find(|flag| **flag == feature);
                if flag.is_none() {
                    warn!("Unknown feature flag: {feature}");
                }
                flag.copied()
            })
            .collect();
        let allowed: Vec<&'static str> = if new_world {
            feature_flags::ALL.to_vec()
        } else {
            saved.clone()
        };
        let forced = if new_world { Vec::new() } else { saved };

        let features_of = |id: &str| {
            available
                .iter()
                .find(|pack| pack.id == id)
                .map(|pack| pack.requested_features.as_slice())
        };
        let mut selected: Vec<String> = Vec::new();
        for id in &level.data_packs.enabled {
            if selected.contains(id) {
                continue;
            }
            if features_of(id).is_some() {
                selected.push(id.clone());
            } else if let Some(pack) = legacy_feature_pack(id, &available).filter(|_| legacy) {
                // Takes the alias's place, so the pack keeps its load order.
                if !selected.contains(&pack.id) {
                    info!("Using feature pack {} for data pack {id}", pack.id);
                    selected.push(pack.id.clone());
                }
            } else if is_world_archive_pack(world_path, id) {
                warn!("Can't load data pack {id}, Pumpkin only loads folder packs");
                selected.push(id.clone());
            } else if !Self::is_embedded_pack(id) {
                warn!("Missing data pack {id}");
            }
        }
        for pack in &available {
            let id = &pack.id;
            if level.data_packs.disabled.contains(id) {
                continue;
            }
            let is_selected = selected.contains(id);
            let missing = missing_flags(&pack.requested_features, &allowed);
            if !is_selected && pack.source.should_add_automatically() {
                if missing.is_empty() {
                    info!("Found new data pack {id}, loading it automatically");
                    selected.push(id.clone());
                } else {
                    info!(
                        "Found new data pack {id}, but can't load it due to missing features {}",
                        missing.join(", ")
                    );
                }
            }
            if is_selected && !missing.is_empty() {
                warn!(
                    "Pack {id} requires features {} that are not enabled for this world, disabling pack.",
                    missing.join(", ")
                );
                selected.retain(|pack| pack != id);
            }
        }
        if selected.is_empty() {
            info!("No datapacks selected, forcing vanilla");
            selected.push(DEFAULT_ENABLED_DATA_PACK.to_owned());
        }

        enable_forced_feature_packs(&mut selected, &forced, &available);

        let mut features = vec![feature_flags::VANILLA];
        for feature in selected
            .iter()
            .filter_map(|id| features_of(id))
            .flatten()
            .chain(&forced)
        {
            if !features.contains(feature) {
                features.push(feature);
            }
        }
        level.data_packs.disabled = disabled_packs(
            world_path,
            &available,
            &selected,
            &level.data_packs.disabled,
        );
        level.data_packs.enabled = selected;
        level.enabled_features = features.into_iter().map(str::to_owned).collect();
    }

    /// Loads a Java Edition structure NBT from generated data or enabled datapacks.
    ///
    /// Structure identifiers are resource locations such as
    /// `minecraft:village/plains/houses/plains_small_house_1`. Both the current
    /// `structure` directory and the legacy `structures` directory are checked.
    pub async fn load_structure(
        &self,
        world_path: &Path,
        resource_location: &str,
    ) -> Result<NbtCompound, String> {
        let (namespace, path) = parse_structure_resource_location(resource_location)?;
        let generated_root = world_path.join("generated");
        let pack_roots = {
            let loaded_packs = self
                .loaded_packs
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loaded_packs
                .iter()
                .rev()
                .map(|pack| pack.root_path.clone())
                .collect::<Vec<_>>()
        };
        let namespace = namespace.to_string();
        let path = path.to_string();
        let resource_location = resource_location.to_string();

        tokio::task::spawn_blocking(move || {
            let candidate = generated_root
                .join(&namespace)
                .join("structure")
                .join(format!("{path}.nbt"));
            if candidate.is_file() {
                let display_path = candidate.display();
                let file = fs::File::open(&candidate).map_err(|error| {
                    format!("Failed to open structure '{display_path}': {error}")
                })?;
                return read_gzip_compound_tag(file).map_err(|error| {
                    format!("Failed to parse structure '{display_path}': {error}")
                });
            }
            // Runtime datapacks override embedded resources.
            for root in pack_roots {
                let prefixes = advancement_resources::read_metadata(&root).ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                    .and_then(|metadata| advancement_resources::resource_prefixes(&metadata).ok())
                    .unwrap_or_else(|| vec!["data/".to_owned()]);
                for prefix in prefixes.iter().rev() {
                    for structure_dir in ["structure", "structures"] {
                        let name = format!("{prefix}{namespace}/{structure_dir}/{path}.nbt");
                        if root.is_file() {
                            use std::io::Read as _;
                            let mut archive = zip::ZipArchive::new(fs::File::open(&root).map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
                            let Ok(entry) = archive.by_name(&name) else { continue };
                            let mut bytes = Vec::new();
                            entry.take(32 * 1024 * 1024 + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
                            if bytes.len() > 32 * 1024 * 1024 { return Err("Structure template exceeds size limit".to_owned()); }
                            return read_gzip_compound_tag(std::io::Cursor::new(bytes)).map_err(|error| format!("Failed to parse structure {resource_location}: {error}"));
                        }
                        let candidate = root.join(name);
                        if candidate.is_file() {
                            let file = fs::File::open(&candidate).map_err(|error| format!("Failed to open structure {}: {error}", candidate.display()))?;
                            return read_gzip_compound_tag(file).map_err(|error| format!("Failed to parse structure {}: {error}", candidate.display()));
                        }
                    }
                }
            }

            // Fall back to compile-time embedded structures.
            let structure_id = format!("{namespace}:{path}");
            if let Some(template) =
                pumpkin_world::generation::structure::template::get_template(&structure_id)
            {
                return Ok(template.save());
            }

            Err(format!(
                "Structure '{resource_location}' was not found in any enabled datapack or embedded resources"
            ))
        })
        .await
        .map_err(|error| format!("Structure loader task failed: {error}"))?
    }

    /// Saves a structure NBT under the world's generated data directory.
    pub async fn save_generated_structure(
        &self,
        world_path: &Path,
        resource_location: &str,
        structure: NbtCompound,
    ) -> Result<PathBuf, String> {
        let (namespace, path) = parse_structure_resource_location(resource_location)?;
        let file_path = world_path
            .join("generated")
            .join(namespace)
            .join("structure")
            .join(format!("{path}.nbt"));
        tokio::task::spawn_blocking(move || {
            let parent = file_path
                .parent()
                .ok_or_else(|| "Structure has no parent directory".to_string())?;
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            let bytes = pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(structure)
                .map_err(|error| error.to_string())?;
            fs::write(&file_path, bytes).map_err(|error| error.to_string())?;
            Ok(file_path)
        })
        .await
        .map_err(|error| error.to_string())?
    }

    pub fn get_function_names(&self) -> Vec<String> {
        let snapshot = self.advancement_definitions.load();
        snapshot
            .functions
            .keys()
            .cloned()
            .chain(snapshot.function_tags.keys().map(|id| format!("#{id}")))
            .collect()
    }

    /// Runs every line of a function or function tag; also the single place chains are bounded.
    pub fn execute_function(
        &self,
        server: &Arc<Server>,
        source: &CommandSource,
        name: &str,
    ) -> Result<usize, FunctionRunError> {
        let snapshot = FUNCTION_CHAIN_SNAPSHOT
            .with(|snapshot| snapshot.borrow().clone())
            .unwrap_or_else(|| self.advancement_definitions.load_full());
        Self::execute_function_in_snapshot(server, source, name, &snapshot)
    }

    pub(crate) fn execute_function_in_snapshot(
        server: &Arc<Server>,
        source: &CommandSource,
        name: &str,
        snapshot: &resource_snapshot::ResourceSnapshot,
    ) -> Result<usize, FunctionRunError> {
        let Ok(_guard) = FunctionChainGuard::enter() else {
            return Err(FunctionRunError::ChainLimitExceeded);
        };
        let _snapshot = FunctionSnapshotGuard(
            FUNCTION_CHAIN_SNAPSHOT
                .with(|current| current.replace(Some(Arc::new(snapshot.clone())))),
        );

        Self::visit_function_lines_in_snapshot(name, snapshot, |line| {
            server
                .command_dispatcher
                .load()
                .handle_command(source, line);
        })
    }

    #[cfg(test)]
    fn visit_function_lines(
        &self,
        name: &str,
        visit: impl FnMut(&str),
    ) -> Result<usize, FunctionRunError> {
        let snapshot = self.advancement_definitions.load_full();
        Self::visit_function_lines_in_snapshot(name, &snapshot, visit)
    }

    fn visit_function_lines_in_snapshot(
        name: &str,
        snapshot: &resource_snapshot::ResourceSnapshot,
        mut visit: impl FnMut(&str),
    ) -> Result<usize, FunctionRunError> {
        let is_tag = name.starts_with('#');
        let ids =
            if let Some(tag) = name.strip_prefix('#') {
                snapshot.function_tags.get(tag).cloned().ok_or_else(|| {
                    FunctionRunError::Unknown(format!("Unknown function tag: #{tag}"))
                })?
            } else {
                vec![name.to_owned()]
            };
        let mut functions = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(lines) = snapshot.functions.get(&id) {
                functions.push(lines.clone());
            } else if !is_tag {
                return Err(FunctionRunError::Unknown(format!("Unknown function: {id}")));
            }
        }

        let mut total_executed = 0;
        for lines in functions {
            if let Some(error) = Self::boundary_limit() {
                return Err(error);
            }
            for line in lines.iter() {
                if let Some(error) = Self::boundary_limit() {
                    return Err(error);
                }
                if !FunctionChainGuard::count_command() {
                    return Err(FunctionRunError::CommandChainLimitExceeded);
                }
                visit(line);
                total_executed += 1;
                if let Some(error) = Self::boundary_limit() {
                    return Err(error);
                }
            }
        }

        Ok(total_executed)
    }

    fn boundary_limit() -> Option<FunctionRunError> {
        if FUNCTION_CHAIN_HIT_COMMAND_LIMIT.with(Cell::get) {
            return Some(FunctionRunError::CommandChainLimitExceeded);
        }
        if FUNCTION_CHAIN_HIT_DEPTH_LIMIT.with(Cell::get) {
            return Some(FunctionRunError::ChainLimitExceeded);
        }
        None
    }

    #[must_use]
    pub fn is_embedded_pack(name: &str) -> bool {
        pumpkin_world::generation::structure::template::all_embedded_datapack_names()
            .contains(&name)
    }

    pub fn get_all_known_packs(server: &Server) -> Vec<String> {
        let mut packs: Vec<String> =
            pumpkin_world::generation::structure::template::all_embedded_datapack_names()
                .iter()
                .map(|name| (*name).to_owned())
                .collect();

        for pack in available_packs(&server.basic_config.get_world_path(), false) {
            if !packs.contains(&pack.id) {
                packs.push(pack.id);
            }
        }
        packs
    }

    pub fn get_enabled_packs(server: &Server) -> Vec<String> {
        // Compile-time embedded datapacks cannot be disabled at runtime, so
        // expose them as permanently enabled.
        let mut packs: Vec<String> =
            pumpkin_world::generation::structure::template::all_embedded_datapack_names()
                .iter()
                .map(|name| (*name).to_owned())
                .collect();

        for pack in &server.level_info.load().data_packs.enabled {
            if !packs.iter().any(|existing| existing == pack) {
                packs.push(pack.clone());
            }
        }

        packs
    }

    pub fn get_available_packs(server: &Server) -> Vec<String> {
        let enabled = Self::get_enabled_packs(server);
        let level_info = server.level_info.load();
        // Vanilla lists only packs this world's features allow.
        available_packs(&server.basic_config.get_world_path(), false)
            .into_iter()
            .filter(|pack| {
                !enabled.contains(&pack.id)
                    && missing_flags(&pack.requested_features, &level_info.enabled_features)
                        .is_empty()
            })
            .map(|pack| pack.id)
            .collect()
    }

    pub fn find_pack_name(server: &Server, input: &str) -> Option<String> {
        Self::resolve_pack_name(&Self::get_all_known_packs(server), input)
    }

    /// The pack `/datapack disable` targets. Vanilla drops a pack that became unreadable from the
    /// selection on reload, but Pumpkin keeps it in `DataPacks.Enabled`, so it stays removable.
    pub fn find_pack_to_disable(server: &Server, input: &str) -> Option<String> {
        Self::find_pack_name(server, input)
            .or_else(|| Self::resolve_pack_name(&Self::get_enabled_packs(server), input))
    }

    /// Resolves `input` to one of `known`, also matching a world pack's name without `file/`.
    fn resolve_pack_name(known: &[String], input: &str) -> Option<String> {
        if let Some(p) = known.iter().find(|p| *p == input) {
            return Some(p.clone());
        }
        let file_input = format!("file/{input}");
        if let Some(p) = known.iter().find(|p| **p == file_input) {
            return Some(p.clone());
        }
        if let Some(p) = known
            .iter()
            .find(|p| p.strip_prefix("file/") == Some(input))
        {
            return Some(p.clone());
        }
        None
    }

    pub fn get_pack_info(server: &Server, name_or_id: &str) -> Option<DatapackInfo> {
        let resolved_name = Self::find_pack_name(server, name_or_id)?;
        let enabled_packs = Self::get_enabled_packs(server);
        let loaded = server.datapack_manager.get_loaded_packs();
        Some(Self::pack_info(
            server,
            &resolved_name,
            &enabled_packs,
            &loaded,
        ))
    }

    /// Details of the known pack `resolved_name`.
    fn pack_info(
        server: &Server,
        resolved_name: &str,
        enabled_packs: &[String],
        loaded: &[LoadedDatapack],
    ) -> DatapackInfo {
        let is_enabled = enabled_packs.iter().any(|pack| pack == resolved_name);
        if let Some(pack) = loaded.iter().find(|p| p.id == resolved_name) {
            return DatapackInfo {
                id: pack.id.clone(),
                name: pack.name.clone(),
                description: pack.description.clone(),
                pack_format: pack.pack_format,
                is_enabled,
                recipe_count: pack.recipe_count,
                function_count: pack.function_count,
            };
        }

        let (id, name, description, pack_format) = if resolved_name == "vanilla" {
            (
                "vanilla".to_string(),
                "vanilla".to_string(),
                "The default data pack".to_string(),
                pumpkin_data::game_version::DATA_PACK_FORMAT_MAJOR as u32,
            )
        } else if Self::is_embedded_pack(resolved_name) {
            (
                resolved_name.to_owned(),
                resolved_name.to_owned(),
                format!("Embedded datapack: {resolved_name}"),
                pumpkin_data::game_version::DATA_PACK_FORMAT_MAJOR as u32,
            )
        } else if let Some(stripped) = resolved_name.strip_prefix("file/") {
            let pack_path = server
                .basic_config
                .get_world_path()
                .join("datapacks")
                .join(stripped);
            let (desc, format, _) = read_pack_mcmeta(&pack_path);
            (resolved_name.to_owned(), stripped.to_string(), desc, format)
        } else {
            (
                resolved_name.to_owned(),
                resolved_name.to_owned(),
                format!("Bundled datapack: {resolved_name}"),
                61,
            )
        };

        DatapackInfo {
            id,
            name,
            description,
            pack_format,
            is_enabled,
            recipe_count: 0,
            function_count: 0,
        }
    }

    /// Details of `packs`, already resolved ids, without rescanning the packs per entry.
    fn pack_infos(server: &Server, packs: &[String]) -> Vec<DatapackInfo> {
        let enabled_packs = Self::get_enabled_packs(server);
        let loaded = server.datapack_manager.get_loaded_packs();
        packs
            .iter()
            .map(|pack| Self::pack_info(server, pack, &enabled_packs, &loaded))
            .collect()
    }

    pub fn list_all_packs(server: &Server) -> Vec<DatapackInfo> {
        Self::pack_infos(server, &Self::get_all_known_packs(server))
    }

    pub fn list_enabled_packs(server: &Server) -> Vec<DatapackInfo> {
        Self::pack_infos(server, &Self::get_enabled_packs(server))
    }

    pub fn list_available_packs(server: &Server) -> Vec<DatapackInfo> {
        Self::pack_infos(server, &Self::get_available_packs(server))
    }

    pub fn is_pack_enabled(server: &Server, name: &str) -> bool {
        let Some(resolved) = Self::find_pack_name(server, name) else {
            return false;
        };
        Self::get_enabled_packs(server).contains(&resolved)
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "Preserve the owned position in the public datapack API"
    )]
    pub fn enable_pack(
        server: &Arc<Server>,
        name: &str,
        position: DatapackEnablePosition,
    ) -> Result<(), String> {
        let Some(resolved_name) = Self::find_pack_name(server, name) else {
            return Err(format!("Unknown datapack '{name}'"));
        };

        let Some(missing) = Self::missing_features(server, &resolved_name) else {
            return Err(format!("Unknown datapack '{resolved_name}'"));
        };
        if !missing.is_empty() {
            return Err(no_flags_error(&resolved_name, &missing));
        }
        let existing = match &position {
            DatapackEnablePosition::Before(name) | DatapackEnablePosition::After(name) => Some(
                Self::find_pack_name(server, name)
                    .ok_or_else(|| format!("Unknown existing datapack '{name}'"))?,
            ),
            _ => None,
        };
        server.update_datapacks(server, |packs| {
            if packs.enabled.contains(&resolved_name) {
                return Err(format!("Datapack '{resolved_name}' is already enabled"));
            }
            let index = match position {
                DatapackEnablePosition::First => 0,
                DatapackEnablePosition::Last => packs.enabled.len(),
                DatapackEnablePosition::Before(_) | DatapackEnablePosition::After(_) => {
                    let existing = existing.as_ref().ok_or("Missing existing datapack")?;
                    let index = packs
                        .enabled
                        .iter()
                        .position(|pack| pack == existing)
                        .ok_or_else(|| format!("Datapack '{existing}' is not enabled"))?;
                    index + usize::from(matches!(position, DatapackEnablePosition::After(_)))
                }
            };
            packs.disabled.retain(|pack| pack != &resolved_name);
            packs.enabled.insert(index, resolved_name);
            Ok(())
        })
    }

    pub fn disable_pack(server: &Arc<Server>, name: &str) -> Result<(), String> {
        let Some(target_pack) = Self::find_pack_to_disable(server, name) else {
            return Err(format!("Unknown datapack '{name}'"));
        };

        let enabled = Self::get_enabled_packs(server);
        if !enabled.contains(&target_pack) {
            return Err(format!("Datapack '{target_pack}' is not enabled"));
        }

        if Self::is_embedded_pack(&target_pack) {
            return Err(format!(
                "Cannot disable embedded datapack '{target_pack}' because it is compiled into the server"
            ));
        }
        if Self::is_feature_pack(&target_pack) {
            return Err(format!(
                "Pack '{target_pack}' cannot be disabled, since it is part of an enabled flag!"
            ));
        }
        // Vanilla `DataPackCommand.getPack` checks the flags when disabling too.
        if let Some(missing) = Self::missing_features(server, &target_pack)
            && !missing.is_empty()
        {
            return Err(no_flags_error(&target_pack, &missing));
        }

        server.update_datapacks(server, |packs| {
            if !packs.enabled.contains(&target_pack) {
                return Err(format!("Datapack '{target_pack}' is not enabled"));
            }
            packs.enabled.retain(|pack| pack != &target_pack);
            if !packs.disabled.contains(&target_pack) {
                packs.disabled.push(target_pack);
            }
            Ok(())
        })
    }

    pub fn reload(server: &Arc<Server>) -> Result<(), String> {
        server.reload_datapacks(server)
    }

    pub fn execute_function_from_console(
        server: &Arc<Server>,
        name: &str,
    ) -> Result<usize, String> {
        let source = crate::command::CommandSender::Console.into_source(server);
        server
            .datapack_manager
            .execute_function(server, &source, name)
            .map_err(|error| error.to_string())
    }
}

fn parse_structure_resource_location(resource_location: &str) -> Result<(&str, &str), String> {
    let (namespace, raw_path) = resource_location
        .split_once(':')
        .unwrap_or(("minecraft", resource_location));

    if namespace.is_empty()
        || namespace.bytes().all(|byte| byte == b'.')
        || !namespace.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-' | b'.')
        })
    {
        return Err(format!(
            "Invalid structure namespace in '{resource_location}'"
        ));
    }

    let path = raw_path.strip_suffix(".nbt").unwrap_or(raw_path);
    if path.is_empty()
        || path
            .split('/')
            .any(|segment| segment.is_empty() || segment.bytes().all(|byte| byte == b'.'))
        || !path.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'_' | b'-' | b'.' | b'/')
        })
    {
        return Err(format!("Invalid structure path in '{resource_location}'"));
    }

    Ok((namespace, path))
}

fn build_damage_type_registry(
    mut all_damage_type_defs: HashMap<String, DamageTypeDefinition>,
) -> DamageTypeRegistry {
    let mut damage_type_registry: DamageTypeRegistry = HashMap::new();
    let mut next_custom_id = 51u8;

    let mut sorted_ids: Vec<String> = all_damage_type_defs.keys().cloned().collect();
    sorted_ids.sort();

    for id in sorted_ids {
        let Some(def) = all_damage_type_defs.remove(&id) else {
            continue;
        };
        let path = id.split_once(':').map_or(id.as_str(), |(_, p)| p);
        let numeric_id = pumpkin_data::damage::DamageType::from_name(path)
            .or_else(|| pumpkin_data::damage::DamageType::from_name(&id))
            .map_or_else(
                || {
                    let nid = next_custom_id;
                    next_custom_id = next_custom_id.saturating_add(1);
                    nid
                },
                |vanilla_dt| vanilla_dt.id,
            );

        let dt = damage_type_loader::to_damage_type(numeric_id, &def);
        let nbt_data = damage_type_loader::to_registry_nbt_bytes(&def);

        damage_type_registry.insert(
            id.clone(),
            DamageTypeEntry {
                id,
                numeric_id,
                definition: def,
                damage_type: dt,
                nbt_data,
            },
        );
    }

    damage_type_registry
}

fn register_command_damage_types(registry: &DamageTypeRegistry) {
    let mut names: Vec<_> = registry.keys().cloned().collect();
    names.sort();
    let mut static_map: HashMap<String, &'static DamageType> = HashMap::new();
    for id in &names {
        let path = id.split_once(':').map_or(id.as_str(), |(_, p)| p);
        let damage_type = Box::leak(Box::new(registry[id].damage_type));
        static_map.insert(id.clone(), damage_type);
        static_map.insert(path.to_string(), damage_type);
    }

    pumpkin_command::argument_types::resource::register_dynamic_damage_types(
        Box::new(move |req_id: &str| static_map.get(req_id).copied()),
        names,
    );
}

#[derive(Default)]
struct WorldgenPaths {
    archives: Vec<tempfile::TempDir>,
    structures: Vec<(String, PathBuf)>,
    pools: Vec<(String, PathBuf)>,
    processors: Vec<(String, PathBuf)>,
}

struct PackContentAccumulators<'a> {
    worldgen: &'a mut WorldgenPaths,
    test_instances: &'a mut TestInstanceRegistry,
    damage_types: &'a mut HashMap<String, DamageTypeDefinition>,
    dynamic_registries: &'a mut HashMap<String, HashMap<String, RegistryEntryData>>,
    dimension_definitions: Option<&'a mut HashMap<String, serde_json::Value>>,
    trade_registry: &'a mut TradeRegistry,
    tags: &'a mut tag_loader::PackTags,
}

#[derive(Default, Clone, Copy)]
struct PackContentCounts {
    test_instances: usize,
    damage_types: usize,
    structures: usize,
    template_pools: usize,
    processor_lists: usize,
    dynamic_registries: usize,
    trade_sets: usize,
    trades: usize,
    trade_tags: usize,
}

/// The bundled copies of the vanilla jar's `data/minecraft/datapacks`, which hold the feature
/// packs, in lookup order.
fn bundled_datapacks_dirs() -> Vec<PathBuf> {
    let sub = "assets/datapack/data/minecraft/datapacks";
    let mut dirs = vec![
        PathBuf::from(sub),
        PathBuf::from(format!("../{sub}")),
        PathBuf::from(format!("../../{sub}")),
    ];
    if let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") {
        dirs.push(Path::new(&manifest_dir).join(format!("../../{sub}")));
    }
    if let Ok(exe_path) = std::env::current_exe()
        && let Some(exe_dir) = exe_path.parent()
    {
        dirs.extend(
            exe_dir
                .ancestors()
                .take(5)
                .map(|ancestor| ancestor.join(sub)),
        );
    }
    dirs.retain(|dir| dir.is_dir());
    dirs
}

/// The folder packs in a world's `datapacks` directory, by folder name.
fn world_pack_dirs(datapacks_dir: &Path) -> Vec<(String, PathBuf)> {
    if !datapacks_dir.is_dir() {
        return Vec::new();
    }
    let entries = match fs::read_dir(datapacks_dir) {
        Ok(entries) => entries,
        Err(error) => {
            warn!(
                "Failed to read datapacks directory '{}': {error}",
                datapacks_dir.display()
            );
            return Vec::new();
        }
    };
    entries
        .flatten()
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
        .filter(|(_, path)| path.is_dir() || path.extension().is_some_and(|ext| ext == "zip"))
        .collect()
}

/// Loads the enabled world and feature packs in `DataPacks.Enabled` order, so a later pack
/// overrides an earlier one like in vanilla `MultiPackResourceManager`.
fn load_enabled_packs(
    datapacks_dir: &Path,
    enabled_packs: &[String],
    acc: &mut PackContentAccumulators<'_>,
    loaded_packs_vec: &mut Vec<LoadedDatapack>,
) {
    let world_packs = world_pack_dirs(datapacks_dir);
    let feature_packs = feature_packs();
    for id in enabled_packs {
        // Vanilla ids: `minecart_improvements` is a feature pack, `file/minecart_improvements`
        // a world pack.
        let (name, pack_path, kind) = if let Some(name) = id.strip_prefix("file/") {
            let Some((_, path)) = world_packs.iter().find(|(dir, _)| dir == name) else {
                continue;
            };
            if read_pack_features(id, path).is_none() {
                continue;
            }
            (name, path.clone(), "datapack")
        } else if let Some(path) = feature_packs
            .iter()
            .find(|pack| pack.id == *id)
            .and_then(|pack| pack.path.clone())
        {
            (id.as_str(), path, "bundled datapack")
        } else {
            continue;
        };

        let (description, pack_format, known_packs) = read_pack_mcmeta(&pack_path);
        let counts = load_pack_contents(&pack_path, id, acc);
        info!(
            "Loaded {kind} '{name}': {} test instance(s), {} damage type(s), {} structure(s), {} template pool(s), {} processor list(s), {} dynamic registry entry/entries, {} trade set(s), {} trade(s)",
            counts.test_instances,
            counts.damage_types,
            counts.structures,
            counts.template_pools,
            counts.processor_lists,
            counts.dynamic_registries,
            counts.trade_sets,
            counts.trades,
        );
        loaded_packs_vec.push(LoadedDatapack {
            id: id.clone(),
            name: name.to_owned(),
            description,
            pack_format,
            root_path: pack_path,
            recipe_count: 0,
            function_count: 0,
            known_packs,
        });
    }
}

fn select_archive_resources(
    archive: &mut zip::ZipArchive<fs::File>,
    prefixes: &[String],
    path: &Path,
) -> std::collections::BTreeMap<PathBuf, (usize, usize)> {
    let mut selected = std::collections::BTreeMap::new();
    for index in 0..archive.len() {
        let entry = match archive.by_index(index) {
            Ok(entry) => entry,
            Err(error) => {
                warn!("Skipping ZIP entry {index} in {}: {error}", path.display());
                continue;
            }
        };
        let Some(name) = entry.enclosed_name().and_then(|name| {
            name.to_str()
                .map(|name| name.replace(std::path::MAIN_SEPARATOR, "/"))
        }) else {
            warn!("Skipping invalid ZIP entry {index} in {}", path.display());
            continue;
        };
        let Some((priority, relative)) =
            prefixes
                .iter()
                .enumerate()
                .rev()
                .find_map(|(priority, prefix)| {
                    name.strip_prefix(prefix)
                        .map(|name| (priority, PathBuf::from("data").join(name)))
                })
        else {
            continue;
        };
        let winner = selected.entry(relative).or_insert((priority, index));
        if priority >= winner.0 {
            *winner = (priority, index);
        }
    }
    selected
}

fn stage_archive_resources(path: &Path) -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
    use std::io::Read as _;

    const MAX_RESOURCE_BYTES: u64 = 32 * 1024 * 1024;
    const MAX_PACK_BYTES: u64 = 128 * 1024 * 1024;
    let directory = tempfile::tempdir()?;
    let mut archive = zip::ZipArchive::new(fs::File::open(path)?)?;
    let prefixes = advancement_resources::read_metadata(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .map(|metadata| advancement_resources::resource_prefixes(&metadata))
        .transpose()?
        .unwrap_or_else(|| vec!["data/".to_owned()]);
    let selected = select_archive_resources(&mut archive, &prefixes, path);
    let mut total = 0;
    for (relative, (_, index)) in selected {
        let mut entry = match archive.by_index(index) {
            Ok(entry) => entry,
            Err(error) => {
                warn!("Skipping ZIP entry {index} in {}: {error}", path.display());
                continue;
            }
        };
        if entry.is_dir()
            || !relative.starts_with("data")
            || !relative
                .extension()
                .is_some_and(|ext| ext == "json" || ext == "nbt")
        {
            continue;
        }
        let mut components = relative.components().skip(2);
        let (Some(kind), Some(_)) = (components.next(), components.next()) else {
            continue;
        };
        if matches!(
            kind.as_os_str().to_str(),
            Some(
                "advancement"
                    | "function"
                    | "functions"
                    | "recipe"
                    | "loot_table"
                    | "predicate"
                    | "item_modifier"
                    | "slot_source"
                    | "context_int_provider"
                    | "context_float_provider"
            )
        ) {
            continue;
        }
        if entry.size() > MAX_RESOURCE_BYTES || entry.size() > MAX_PACK_BYTES - total {
            warn!(
                "Skipping oversized ZIP resource {} in {}",
                relative.display(),
                path.display()
            );
            continue;
        }
        let mut bytes = Vec::new();
        if let Err(error) = entry
            .by_ref()
            .take(MAX_RESOURCE_BYTES + 1)
            .read_to_end(&mut bytes)
        {
            warn!(
                "Skipping unreadable ZIP resource {} in {}: {error}",
                relative.display(),
                path.display()
            );
            continue;
        }
        if bytes.len() as u64 > MAX_RESOURCE_BYTES || bytes.len() as u64 > MAX_PACK_BYTES - total {
            warn!(
                "Skipping oversized ZIP resource {} in {}",
                relative.display(),
                path.display()
            );
            continue;
        }
        total += bytes.len() as u64;
        let destination = directory.path().join(relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(destination, bytes)?;
    }
    Ok(directory)
}

/// Loads startup resources from directories or staged archive contents.
#[allow(clippy::too_many_lines)]
fn load_pack_contents(
    pack_path: &Path,
    source: &str,
    acc: &mut PackContentAccumulators<'_>,
) -> PackContentCounts {
    if pack_path.is_file() {
        return match stage_archive_resources(pack_path) {
            Ok(directory) => {
                let counts = load_pack_contents(directory.path(), source, acc);
                acc.worldgen.archives.push(directory);
                counts
            }
            Err(error) => {
                warn!(
                    "Skipping unreadable data pack {}: {error}",
                    pack_path.display()
                );
                PackContentCounts::default()
            }
        };
    }
    let prefixes = if pack_path.join("pack.mcmeta").exists() {
        match advancement_resources::read_metadata(pack_path)
            .map_err(|error| error.to_string())
            .and_then(|text| {
                serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
                    .map_err(|error| error.to_string())
            })
            .and_then(|metadata| advancement_resources::resource_prefixes(&metadata))
        {
            Ok(prefixes) => prefixes,
            Err(error) => {
                warn!(
                    "Skipping unreadable data pack {}: {error}",
                    pack_path.display()
                );
                return PackContentCounts::default();
            }
        }
    } else {
        vec!["data/".to_owned()]
    };
    let mut counts = PackContentCounts::default();

    for prefix in prefixes {
        let data_dir = pack_path.join(prefix);
        if data_dir.is_dir()
            && let Ok(ns_entries) = fs::read_dir(&data_dir)
        {
            for ns_entry in ns_entries.flatten() {
                let ns_path = ns_entry.path();
                if !ns_path.is_dir() {
                    continue;
                }
                let namespace = ns_entry.file_name().to_string_lossy().to_string();

                // Load game test instances
                let test_instance_dir = ns_path.join("test_instance");
                if test_instance_dir.is_dir() {
                    counts.test_instances += load_test_instances_from_dir(
                        &namespace,
                        &test_instance_dir,
                        acc.test_instances,
                    );
                }

                let tags_dir = ns_path.join("tags");
                if tags_dir.is_dir() {
                    acc.tags.load_dir(&namespace, &tags_dir, source);
                }
                // Load damage types
                for dt_sub in ["damage_type", "damage_types"] {
                    let dt_dir = ns_path.join(dt_sub);
                    if dt_dir.is_dir() {
                        counts.damage_types += damage_type_loader::load_damage_types_from_dir(
                            &namespace,
                            &dt_dir,
                            acc.damage_types,
                        );
                    }
                }

                // Load structure templates
                for st_sub in ["structure", "structures"] {
                    let st_dir = ns_path.join(st_sub);
                    if st_dir.is_dir() {
                        acc.worldgen.structures.push((namespace.clone(), st_dir));
                    }
                }

                // Load worldgen template pools and processor lists
                let worldgen_dir = ns_path.join("worldgen");
                if worldgen_dir.is_dir() {
                    let pool_dir = worldgen_dir.join("template_pool");
                    if pool_dir.is_dir() {
                        acc.worldgen.pools.push((namespace.clone(), pool_dir));
                    }
                    let proc_dir = worldgen_dir.join("processor_list");
                    if proc_dir.is_dir() {
                        acc.worldgen.processors.push((namespace.clone(), proc_dir));
                    }
                }

                // Load dynamic registry entries (wolf_variant, cat_variant, frog_variant, instrument,
                // trim_material, trim_pattern, banner_pattern, decorated_pot_pattern, chat_type, etc.)
                counts.dynamic_registries +=
                    dynamic_registry_loader::load_dynamic_registries_from_ns(
                        &namespace,
                        &ns_path,
                        acc.dynamic_registries,
                        acc.dimension_definitions.as_deref_mut(),
                    );

                // Load trade sets
                for ts_sub in ["trade_set", "trade_sets"] {
                    let ts_dir = ns_path.join(ts_sub);
                    if ts_dir.is_dir() {
                        counts.trade_sets += trade_loader::load_trade_sets_from_dir(
                            &namespace,
                            &ts_dir,
                            &mut acc.trade_registry.trade_sets,
                        );
                    }
                }

                // Load villager trades
                for vt_sub in ["villager_trade", "villager_trades"] {
                    let vt_dir = ns_path.join(vt_sub);
                    if vt_dir.is_dir() {
                        counts.trades += trade_loader::load_trades_from_dir(
                            &namespace,
                            &vt_dir,
                            &mut acc.trade_registry.trades,
                        );
                    }
                }

                // Load villager trade tags
                let tags_dir = ns_path.join("tags");
                if tags_dir.is_dir() {
                    for vt_tag_sub in ["villager_trade", "villager_trades"] {
                        let vt_tag_dir = tags_dir.join(vt_tag_sub);
                        if vt_tag_dir.is_dir() {
                            counts.trade_tags += trade_loader::load_trade_tags_from_dir(
                                &namespace,
                                &vt_tag_dir,
                                &mut acc.trade_registry.trade_tags,
                            );
                        }
                    }
                }
            }
        }
    }

    counts
}

#[must_use]
pub fn clone_registry_entry(entry: &RegistryEntryData) -> RegistryEntryData {
    RegistryEntryData {
        entry_id: entry.entry_id.clone(),
        data: entry.data.clone(),
    }
}

#[must_use]
pub fn merge_damage_type_entries<S: std::hash::BuildHasher>(
    vanilla_entries: &[RegistryEntryData],
    custom_entries: &HashMap<String, DamageTypeEntry, S>,
) -> Vec<RegistryEntryData> {
    if custom_entries.is_empty() {
        return vanilla_entries.iter().map(clone_registry_entry).collect();
    }

    let mut merged = Vec::with_capacity(vanilla_entries.len() + custom_entries.len());
    let mut overridden = std::collections::HashSet::new();

    for entry in vanilla_entries {
        let full_id = if entry.entry_id.contains(':') {
            entry.entry_id.clone()
        } else {
            format!("minecraft:{}", entry.entry_id)
        };

        if let Some(custom) = custom_entries
            .get(&full_id)
            .or_else(|| custom_entries.get(&entry.entry_id))
        {
            let mut reg_entry = custom.to_registry_entry();
            reg_entry.entry_id.clone_from(&entry.entry_id);
            merged.push(reg_entry);
            overridden.insert(full_id);
            overridden.insert(entry.entry_id.clone());
        } else {
            merged.push(clone_registry_entry(entry));
        }
    }

    let mut sorted_custom: Vec<&DamageTypeEntry> = custom_entries
        .values()
        .filter(|e| !overridden.contains(&e.id))
        .collect();
    sorted_custom.sort_by_key(|e| e.numeric_id);

    for custom in sorted_custom {
        merged.push(custom.to_registry_entry());
    }

    merged
}

fn read_json_file(path: impl AsRef<Path>) -> std::io::Result<String> {
    let mut json = fs::read_to_string(path)?;
    strip_json_bom(&mut json);
    Ok(json)
}

// Gson's `JsonReader` skips one leading byte order mark.
fn strip_json_bom(json: &mut String) {
    if json.starts_with('\u{feff}') {
        json.remove(0);
    }
}

/// Vanilla `PackSource` of the packs a world can select.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PackSource {
    BuiltIn,
    Feature,
    World,
}

impl PackSource {
    const fn should_add_automatically(self) -> bool {
        !matches!(self, Self::Feature)
    }
}

/// A vanilla `Pack` in `PackRepository.available`.
struct AvailablePack {
    id: String,
    source: PackSource,
    requested_features: Vec<&'static str>,
    /// Where the pack's files are, `None` for the built-in `vanilla` pack.
    path: Option<PathBuf>,
}

/// The flags of `requested` that `allowed` lacks, vanilla `FeatureFlags.printMissingFlags`.
fn missing_flags<S: AsRef<str>>(requested: &[&'static str], allowed: &[S]) -> Vec<&'static str> {
    requested
        .iter()
        .filter(|feature| !allowed.iter().any(|allowed| allowed.as_ref() == **feature))
        .copied()
        .collect()
}

/// Vanilla zip packs are named `file/<name>.zip`.
#[expect(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "vanilla `PackDetector` matches `.zip` case-sensitively"
)]
fn is_archive_pack(id: &str) -> bool {
    id.strip_prefix("file/")
        .is_some_and(|name| name.ends_with(".zip"))
}

fn is_world_archive_pack(world_path: &Path, id: &str) -> bool {
    is_archive_pack(id)
        && id
            .strip_prefix("file/")
            .is_some_and(|name| world_path.join("datapacks").join(name).is_file())
}

/// Vanilla `MinecraftServer.getSelectedPacks` with `disableInactive`: every available pack that
/// isn't selected, plus the zip packs `previous` disabled.
fn disabled_packs(
    world_path: &Path,
    available: &[AvailablePack],
    selected: &[String],
    previous: &[String],
) -> Vec<String> {
    let mut disabled: Vec<String> = available
        .iter()
        .map(|pack| &pack.id)
        .filter(|id| !selected.contains(id))
        .cloned()
        .collect();
    for id in previous {
        if !disabled.contains(id) && !selected.contains(id) && is_world_archive_pack(world_path, id)
        {
            disabled.push(id.clone());
        }
    }
    disabled
}

/// Older Pumpkin took flags from these pack names without saving `enabled_features`, so a
/// feature pack id, or its `file/` or `minecraft:` alias, in `DataPacks.Enabled` keeps its flags.
fn enable_legacy_pack_features(level: &mut LevelData, available: &[AvailablePack]) {
    for id in &level.data_packs.enabled {
        let name = legacy_pack_name(id);
        // Without the bundled pack, the name maps to its flag like it did in those versions, so
        // the saved flag brings the pack back once it's installed.
        let flags: Vec<&'static str> = legacy_feature_pack(id, available).map_or_else(
            || {
                feature_flags::ALL
                    .iter()
                    .copied()
                    .filter(|flag| flag.strip_prefix("minecraft:") == Some(name))
                    .collect()
            },
            |pack| pack.requested_features.clone(),
        );
        for flag in missing_flags(&flags, &level.enabled_features) {
            info!("Keeping feature {flag} that data pack {id} enabled in an older Pumpkin version");
            level.enabled_features.push(flag.to_owned());
        }
    }
}

/// The feature pack name in an older Pumpkin pack id.
fn legacy_pack_name(id: &str) -> &str {
    id.strip_prefix("file/")
        .or_else(|| id.strip_prefix("minecraft:"))
        .unwrap_or(id)
}

/// The feature pack an older Pumpkin pack id stood for.
fn legacy_feature_pack<'a>(id: &str, available: &'a [AvailablePack]) -> Option<&'a AvailablePack> {
    let name = legacy_pack_name(id);
    available
        .iter()
        .find(|pack| pack.source == PackSource::Feature && pack.id == name)
}

/// Vanilla `MinecraftServer.enableForcedFeaturePacks`: a saved flag no selected pack provides
/// selects the feature pack for it.
fn enable_forced_feature_packs(
    selected: &mut Vec<String>,
    forced: &[&'static str],
    available: &[AvailablePack],
) {
    let provided: Vec<&'static str> = available
        .iter()
        .filter(|pack| selected.contains(&pack.id))
        .flat_map(|pack| pack.requested_features.iter().copied())
        .collect();
    let mut missing = missing_flags(forced, &provided);
    for pack in available
        .iter()
        .filter(|pack| pack.source == PackSource::Feature)
    {
        if missing.is_empty() {
            break;
        }
        let flags = &pack.requested_features;
        if !flags.is_empty()
            && flags.iter().any(|flag| missing.contains(flag))
            && missing_flags(flags, forced).is_empty()
            && !selected.contains(&pack.id)
        {
            info!(
                "Found feature pack ('{}') for requested feature, forcing to enabled",
                pack.id
            );
            selected.push(pack.id.clone());
            missing.retain(|feature| !flags.contains(feature));
        }
    }
}

/// Vanilla `ServerPacksSource` feature packs: the bundled `data/minecraft/datapacks/*`. None
/// when the bundled assets are missing.
fn feature_packs() -> Vec<AvailablePack> {
    // The first copy of each pack wins, so an incomplete copy doesn't hide a later one.
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for dir in bundled_datapacks_dirs() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if path.join("pack.mcmeta").is_file() && !found.iter().any(|(known, _)| *known == id) {
                found.push((id, path));
            }
        }
    }
    let mut packs: Vec<AvailablePack> = found
        .into_iter()
        .filter_map(|(id, path)| {
            let requested_features = read_pack_features(&id, &path)?;
            Some(AvailablePack {
                id,
                source: PackSource::Feature,
                requested_features,
                path: Some(path),
            })
        })
        .collect();
    packs.sort_by(|a, b| a.id.cmp(&b.id));
    packs
}

/// Every pack a world can select, vanilla `PackRepository.available`, sorted by id like its
/// `TreeMap`. Unreadable ones are left out, with a warning when `warn_unreadable`.
fn available_packs(world_path: &Path, warn_unreadable: bool) -> Vec<AvailablePack> {
    let mut packs = vec![AvailablePack {
        id: DEFAULT_ENABLED_DATA_PACK.to_owned(),
        source: PackSource::BuiltIn,
        requested_features: Vec::new(),
        path: None,
    }];
    packs.extend(feature_packs());
    if let Ok(entries) = fs::read_dir(world_path.join("datapacks")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            // `PackDetector`: a folder is a pack only with a `pack.mcmeta`.
            if name.starts_with('.')
                || !(path.join("pack.mcmeta").is_file()
                    || path.is_file() && path.extension().is_some_and(|ext| ext == "zip"))
            {
                continue;
            }
            let id = format!("file/{name}");
            let requested_features = if warn_unreadable {
                read_pack_features(&id, &path)
            } else {
                mcmeta_features(&path).ok()
            };
            if let Some(requested_features) = requested_features {
                packs.push(AvailablePack {
                    id,
                    source: PackSource::World,
                    requested_features,
                    path: Some(path),
                });
            }
        }
    }
    packs.sort_by(|a, b| a.id.cmp(&b.id));
    packs
}

/// Vanilla `commands.datapack.enable.no_flags`, which it uses for disabling as well.
fn no_flags_error(pack: &str, missing: &[&str]) -> String {
    format!(
        "Pack '{pack}' cannot be enabled, since required flags are not enabled in this world: {}!",
        missing.join(", ")
    )
}

/// Why vanilla `Pack.readPackMetadata` refuses a pack.
enum PackMetaError {
    /// No `pack.mcmeta` or no `pack` section in it.
    Missing,
    /// Unreadable or malformed metadata.
    Invalid(String),
    UnknownFeatures(Vec<String>),
}

/// Vanilla `FeatureFlagsMetadataSection` of a `pack.mcmeta`, `None` when vanilla can't load the
/// pack.
fn read_pack_features(pack_id: &str, pack_path: &Path) -> Option<Vec<&'static str>> {
    match mcmeta_features(pack_path) {
        Ok(features) => Some(features),
        Err(PackMetaError::Missing) => {
            warn!("Missing metadata in pack {pack_id}");
            None
        }
        Err(PackMetaError::Invalid(error)) => {
            warn!("Failed to read pack {pack_id} metadata: {error}");
            None
        }
        Err(PackMetaError::UnknownFeatures(unknown)) => {
            warn!("Failed to read pack {pack_id} metadata: unknown feature ids {unknown:?}");
            None
        }
    }
}

/// Bounds reading a `pack.mcmeta`, far above any real one.
const MAX_PACK_MCMETA_BYTES: u64 = 1024 * 1024;

/// The flags a `pack.mcmeta` requests; no `features` section requests none.
fn mcmeta_features(pack_path: &Path) -> Result<Vec<&'static str>, PackMetaError> {
    let mut content = match advancement_resources::read_metadata(pack_path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(PackMetaError::Missing);
        }
        Err(error) => return Err(PackMetaError::Invalid(error.to_string())),
    };
    if content.len() as u64 > MAX_PACK_MCMETA_BYTES {
        return Err(PackMetaError::Invalid(format!(
            "pack.mcmeta is larger than {MAX_PACK_MCMETA_BYTES} bytes"
        )));
    }
    strip_json_bom(&mut content);
    let meta: serde_json::Value = serde_json::from_str(&content)
        .map_err(|error| PackMetaError::Invalid(error.to_string()))?;
    let meta = meta
        .as_object()
        .ok_or_else(|| PackMetaError::Invalid("pack.mcmeta is not a JSON object".to_owned()))?;
    let Some(pack) = meta.get("pack") else {
        return Err(PackMetaError::Missing);
    };
    // Vanilla `PackMetadataSection.FALLBACK_CODEC` needs only a `description` component, so a
    // bad format range alone doesn't reject the pack.
    // TODO: check the whole component, not just that it is a string, list or object.
    let has_description = pack
        .get("description")
        .is_some_and(|description| match description {
            serde_json::Value::String(_) | serde_json::Value::Object(_) => true,
            serde_json::Value::Array(parts) => !parts.is_empty(),
            _ => false,
        });
    if !has_description {
        return Err(PackMetaError::Invalid(
            "pack.description is missing or not a text component".to_owned(),
        ));
    }
    let Some(section) = meta.get("features") else {
        return Ok(Vec::new());
    };
    let requested = section
        .get("enabled")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| PackMetaError::Invalid("features.enabled is not a list".to_owned()))?;
    let mut features = Vec::new();
    let mut unknown = Vec::new();
    for id in requested {
        let id = id
            .as_str()
            .ok_or_else(|| PackMetaError::Invalid("feature id is not a string".to_owned()))?;
        let full = if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        };
        match feature_flags::ALL.iter().find(|flag| **flag == full) {
            Some(flag) => features.push(*flag),
            None => unknown.push(id.to_owned()),
        }
    }
    if unknown.is_empty() {
        Ok(features)
    } else {
        Err(PackMetaError::UnknownFeatures(unknown))
    }
}

fn read_pack_mcmeta(pack_path: &Path) -> (String, u32, Vec<KnownPackData>) {
    if let Ok(content) = advancement_resources::read_metadata(pack_path)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&content)
    {
        let pack = val.get("pack");
        let description = pack
            .and_then(|p| p.get("description"))
            .map(|d| {
                d.as_str()
                    .map_or_else(|| d.to_string(), ToString::to_string)
            })
            .unwrap_or_default();
        let pack_format = pack
            .and_then(|p| {
                p.get("pack_format")
                    .or_else(|| p.get("max_format"))
                    .or_else(|| p.get("min_format"))
            })
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(pumpkin_data::game_version::DATA_PACK_FORMAT_MAJOR as u64)
            as u32;

        let mut known_packs = Vec::new();
        let parse_item = |item: &serde_json::Value| -> Option<KnownPackData> {
            let ns = item.get("namespace").and_then(serde_json::Value::as_str)?;
            let id = item.get("id").and_then(serde_json::Value::as_str)?;
            let ver = item.get("version").and_then(serde_json::Value::as_str)?;
            Some(KnownPackData {
                namespace: ns.to_string(),
                id: id.to_string(),
                version: ver.to_string(),
            })
        };

        if let Some(packs_array) = val.get("known_packs").and_then(serde_json::Value::as_array) {
            for item in packs_array {
                if let Some(kp) = parse_item(item) {
                    known_packs.push(kp);
                }
            }
        } else if let Some(item) = val.get("known_pack") {
            if let Some(kp) = parse_item(item) {
                known_packs.push(kp);
            }
        } else if let Some(pack_obj) = pack {
            if let Some(packs_array) = pack_obj
                .get("known_packs")
                .and_then(serde_json::Value::as_array)
            {
                for item in packs_array {
                    if let Some(kp) = parse_item(item) {
                        known_packs.push(kp);
                    }
                }
            } else if let Some(item) = pack_obj.get("known_pack")
                && let Some(kp) = parse_item(item)
            {
                known_packs.push(kp);
            }
        }

        return (description, pack_format, known_packs);
    }
    (String::new(), 61, Vec::new())
}

#[cfg(test)]
mod tests {
    use super::{
        DatapackManager, FunctionChainGuard, FunctionRunError, MAX_FUNCTION_CHAIN_COMMANDS,
        MAX_FUNCTION_CHAIN_DEPTH, enable_legacy_pack_features,
    };
    use crate::test_support::TestServer;
    use std::sync::Arc;

    impl DatapackManager {
        fn insert_test_function(&self, id: String, lines: Arc<[String]>) {
            self.advancement_definitions.rcu(move |old| {
                let mut next = (**old).clone();
                Arc::make_mut(&mut next.functions).insert(id.clone(), lines.clone());
                next
            });
        }

        fn insert_test_function_tag(&self, id: String, entries: Vec<String>) {
            self.advancement_definitions.rcu(move |old| {
                let mut next = (**old).clone();
                Arc::make_mut(&mut next.function_tags).insert(id.clone(), entries.clone());
                next
            });
        }
    }

    #[test]
    fn function_chain_depth_is_bounded_instead_of_recursing_forever() {
        // Unbounded entry is refused instead of overflowing the stack.
        let mut guards = Vec::new();
        let error = loop {
            match FunctionChainGuard::enter() {
                Ok(guard) => guards.push(guard),
                Err(error) => break error,
            }
        };

        assert_eq!(error, FunctionRunError::ChainLimitExceeded);
        assert_eq!(guards.len(), MAX_FUNCTION_CHAIN_DEPTH);
    }

    #[test]
    fn function_chain_depth_is_released_after_a_bounded_chain() {
        // Bounded recursion still completes and releases the depth.
        fn recurse(remaining: usize) -> Result<(), FunctionRunError> {
            if remaining == 0 {
                return Ok(());
            }
            let _guard = FunctionChainGuard::enter()?;
            recurse(remaining - 1)
        }

        recurse(100).expect("bounded recursion must succeed");
        // The depth has to be released again, or later chains would inherit it.
        assert!(FunctionChainGuard::enter().is_ok());
    }

    #[test]
    fn function_chain_commands_are_budgeted_per_chain() {
        // An exhausted budget stops the chain; the next chain starts fresh.
        let manager = DatapackManager::new();
        manager.insert_test_function(
            "test:wide".to_string(),
            vec!["say hi".to_string(); MAX_FUNCTION_CHAIN_COMMANDS + 10].into(),
        );

        {
            let _guard = FunctionChainGuard::enter().expect("chain must start");
            let mut visited = 0;
            let error = manager
                .visit_function_lines("test:wide", |_| visited += 1)
                .expect_err("the budget must stop the chain with an error, not ok");
            assert_eq!(error, FunctionRunError::CommandChainLimitExceeded);
            assert_eq!(visited, MAX_FUNCTION_CHAIN_COMMANDS);
        };
        // Guard dropped above, so the budget was reset.
        {
            let _guard = FunctionChainGuard::enter().expect("next chain must start");
            let mut visited = 0;
            let error = manager
                .visit_function_lines("test:wide", |_| visited += 1)
                .expect_err("the budget must stop the chain with an error, not ok");
            assert_eq!(error, FunctionRunError::CommandChainLimitExceeded);
            assert_eq!(visited, MAX_FUNCTION_CHAIN_COMMANDS);
        };
    }

    #[test]
    fn structure_resource_locations_reject_dot_only_components() {
        for name in [
            "..:foo",
            ".:foo",
            "...:foo",
            "minecraft:../foo",
            "minecraft:foo/../bar",
            "minecraft:foo/.../bar",
        ] {
            assert!(
                super::parse_structure_resource_location(name).is_err(),
                "accepted {name}"
            );
        }
        assert_eq!(
            super::parse_structure_resource_location("namespace.with.dots:foo.bar/baz"),
            Ok(("namespace.with.dots", "foo.bar/baz"))
        );
    }

    #[test]
    fn function_dispatch_releases_the_functions_lock() {
        let manager = DatapackManager::new();
        manager.insert_test_function(
            "test:reentrant".to_string(),
            vec!["first command".to_string(), "second command".to_string()].into(),
        );

        let mut visited = Vec::new();
        let executed = manager
            .visit_function_lines("test:reentrant", |line| {
                manager.insert_test_function(
                    "test:reentrant".to_owned(),
                    vec!["replacement".to_owned()].into(),
                );
                visited.push(line.to_string());
            })
            .expect("execute function lines");

        assert_eq!(executed, 2);
        assert_eq!(visited, ["first command", "second command"]);
    }

    #[test]
    fn function_resolution_preserves_unknown_errors_and_skips_missing_tag_entries() {
        let manager = DatapackManager::new();
        manager.insert_test_function(
            "test:known".to_string(),
            vec!["known command".to_string()].into(),
        );
        manager.insert_test_function_tag(
            "test:mixed".to_string(),
            vec!["test:missing".to_string(), "test:known".to_string()],
        );

        let mut visited = Vec::new();
        let executed = manager
            .visit_function_lines("#test:mixed", |line| visited.push(line.to_string()))
            .expect("execute function tag");
        assert_eq!(executed, 1);
        assert_eq!(visited, ["known command"]);

        assert_eq!(
            manager
                .visit_function_lines("test:missing", |_| {})
                .expect_err("unknown function must fail"),
            FunctionRunError::Unknown("Unknown function: test:missing".to_string())
        );
        assert_eq!(
            manager
                .visit_function_lines("#test:missing", |_| {})
                .expect_err("unknown function tag must fail"),
            FunctionRunError::Unknown("Unknown function tag: #test:missing".to_string())
        );
    }

    fn disposable_server() -> TestServer {
        TestServer::start(async |dir| Ok(test_server(dir.path()).await)).expect("test server")
    }

    async fn test_server(world_dir: &std::path::Path) -> std::sync::Arc<crate::server::Server> {
        use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
        use pumpkin_util::world_seed::Seed;

        let basic_config = BasicConfiguration {
            seed: Seed(123),
            default_level_name: world_dir.to_string_lossy().into_owned(),
            allow_nether: false,
            allow_end: false,
            ..BasicConfiguration::default()
        };
        let advanced_config = {
            let mut advanced_config = AdvancedConfiguration::default();
            // Keep the test offline; the defaults would fetch keys and telemetry.
            advanced_config.networking.bedrock.online_mode = false;
            advanced_config.networking.bedrock.authentication.enabled = false;
            advanced_config
        };
        let vanilla_data = crate::data::VanillaData {
            banned_ip_list: std::sync::RwLock::new(crate::data::banned_ip::BannedIpList::default()),
            banned_player_list: std::sync::RwLock::new(
                crate::data::banned_player::BannedPlayerList::default(),
            ),
            operator_config: std::sync::RwLock::new(crate::data::op::OperatorConfig::default()),
            user_cache: std::sync::RwLock::new(crate::data::usercache::UserCache::default()),
            whitelist_config: std::sync::RwLock::new(
                crate::data::whitelist::WhitelistConfig::default(),
            ),
        };
        let telemetry_config = TelemetryConfig {
            enabled: false,
            ..TelemetryConfig::default()
        };
        crate::server::Server::new(
            basic_config,
            advanced_config,
            telemetry_config,
            vanilla_data,
            Vec::new(),
        )
        .await
        .expect("the test server must start")
    }

    #[test]
    fn noise_datapack_override_preserves_saved_overworld_generator() {
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::world_seed::Seed;
        use pumpkin_world::world_info::WorldGenSettings;
        use std::collections::HashMap;

        let saved = WorldGenSettings::new(Seed(0)).dimensions;
        let overworld = Dimension::OVERWORLD;
        let id = overworld.minecraft_name;
        let amplified = WorldGenSettings::from_preset_name("minecraft:amplified", Seed(0))
            .expect("amplified preset");
        let override_definition =
            serde_json::to_value(&amplified.dimensions[id]).expect("serialize noise definition");
        let resolved = DatapackManager::resolve_dimensions(
            saved.clone(),
            HashMap::from([(id.to_owned(), override_definition)]),
            &[overworld],
        )
        .expect("ignore unsupported noise override");

        assert_eq!(resolved, saved);
    }

    #[tokio::test]
    async fn named_predicates_use_active_resources_and_respect_filters() {
        use crate::world::loot::{LootContextParameters, evaluate_predicate};
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        let dir = tempfile::tempdir().unwrap();
        let server = test_server(dir.path()).await;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let params = LootContextParameters {
            world: Some(&world),
            tool: Some(ItemStack::new(1, &Item::SHEARS)),
            is_raining: Some(true),
            ..Default::default()
        };
        assert!(evaluate_predicate("minecraft:tool/can_shear", &params));
        let base = dir.path().join("datapacks/base_predicates");
        std::fs::create_dir_all(base.join("data/minecraft/predicate/tool")).unwrap();
        std::fs::write(
            base.join("pack.mcmeta"),
            r#"{"pack":{"description":"test","min_format":129,"max_format":129}}"#,
        )
        .unwrap();
        std::fs::write(
            base.join("data/minecraft/predicate/tool/can_shear.json"),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/datapack/data/minecraft/predicate/tool/can_shear.json"
            )),
        )
        .unwrap();
        let pack = dir.path().join("datapacks/predicates");
        std::fs::create_dir_all(pack.join("data/example/predicate")).unwrap();
        std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"test","min_format":129,"max_format":129},"filter":{"block":[{"namespace":"minecraft","path":"predicate/tool/can_shear.json"}]}}"#).unwrap();
        std::fs::write(
            pack.join("data/example/predicate/base.json"),
            r#"{"type":"weather_check","raining":true}"#,
        )
        .unwrap();
        std::fs::write(
            pack.join("data/example/predicate/nested.json"),
            r#"{"type":"all_of","terms":["example:base"]}"#,
        )
        .unwrap();
        server
            .datapack_manager
            .load_all(
                dir.path(),
                &[
                    "file/base_predicates".to_owned(),
                    "file/predicates".to_owned(),
                ],
                &server.recipe_manager,
            )
            .unwrap();
        assert!(!evaluate_predicate("minecraft:tool/can_shear", &params));
        assert!(evaluate_predicate("example:nested", &params));
        server.shutdown().await;
    }

    #[tokio::test]
    async fn overworld_uses_the_datapack_generator_until_the_pack_is_removed() {
        use pumpkin_data::{Block, chunk::Biome, dimension::Dimension};
        use pumpkin_util::math::vector2::Vector2;

        let dir = tempfile::tempdir().expect("tempdir");
        let pack = dir.path().join("datapacks/pumpkin-void");
        let dimension = pack.join("data/minecraft/dimension");
        std::fs::create_dir_all(&dimension).expect("create pack");
        std::fs::write(
            pack.join("pack.mcmeta"),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/tests/worldgen-datapacks/pumpkin-void/pack.mcmeta"
            )),
        )
        .expect("write pack metadata");
        std::fs::write(
            dimension.join("overworld.json"),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/tests/worldgen-datapacks/pumpkin-void/data/minecraft/dimension/overworld.json"
            )),
        )
        .expect("write Overworld definition");

        let server = test_server(dir.path()).await;
        let overworld = server.get_world_from_dimension(&Dimension::OVERWORLD);
        assert!(overworld.is_flat());
        overworld
            .level
            .get_or_fetch_chunk(Vector2::new(0, 0), |chunk| {
                assert!(
                    chunk
                        .section
                        .block_sections
                        .read()
                        .expect("read chunk blocks")
                        .iter()
                        .flat_map(|section| section.iter())
                        .all(|block| block == Block::AIR.default_state.id)
                );
                assert_eq!(
                    chunk
                        .section
                        .get_rough_biome_absolute_y(0, Dimension::OVERWORLD.min_y, 0),
                    Some(Biome::THE_VOID.id)
                );
            })
            .await;
        server.shutdown().await;

        std::fs::remove_dir_all(pack).expect("remove void pack");
        let restarted = test_server(dir.path()).await;
        assert!(
            !restarted
                .get_world_from_dimension(&Dimension::OVERWORLD)
                .is_flat()
        );
        restarted.shutdown().await;
    }

    #[tokio::test]
    async fn fans_out_through_dispatcher_and_hits_the_command_chain_limit() {
        let server = disposable_server();

        // Fan-out under the depth cap: each level spends its budget on leaf lines
        // before the recursive call, so the command budget trips first.
        let mut lines = vec!["say leaf".to_string(); 1024];
        lines.push("function test:fanout".to_string());
        server
            .datapack_manager
            .insert_test_function("test:fanout".to_string(), lines.into());

        let source = crate::command::CommandSender::Console.into_source(&server);
        let error = server
            .datapack_manager
            .execute_function(&server, &source, "test:fanout")
            .expect_err("a chain this wide must be stopped by the command budget");
        assert_eq!(error, FunctionRunError::CommandChainLimitExceeded);
    }

    #[tokio::test]
    async fn recurse_through_dispatcher_and_hit_the_depth_limit() {
        let server = disposable_server();

        server.datapack_manager.insert_test_function(
            "test:self".to_string(),
            vec!["function test:self".to_string()].into(),
        );

        let source = crate::command::CommandSender::Console.into_source(&server);
        let error = server
            .datapack_manager
            .execute_function(&server, &source, "test:self")
            .expect_err("self-recursion must be stopped by the depth limit");
        assert_eq!(error, FunctionRunError::ChainLimitExceeded);
    }

    #[test]
    fn read_pack_mcmeta_parses_known_packs() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let pack_path = temp_dir.path();

        // 1. Test root known_packs array
        let mcmeta_content = r#"{
            "pack": {
                "description": "Test Pack",
                "pack_format": 61
            },
            "known_packs": [
                {
                    "namespace": "example",
                    "id": "content",
                    "version": "1.0.0"
                }
            ]
        }"#;
        std::fs::write(pack_path.join("pack.mcmeta"), mcmeta_content).unwrap();

        let (desc, format, known_packs) = super::read_pack_mcmeta(pack_path);
        assert_eq!(desc, "Test Pack");
        assert_eq!(format, 61);
        assert_eq!(known_packs.len(), 1);
        assert_eq!(known_packs[0].namespace, "example");
        assert_eq!(known_packs[0].id, "content");
        assert_eq!(known_packs[0].version, "1.0.0");

        // 2. Test nested pack.known_packs
        let mcmeta_content_nested = r#"{
            "pack": {
                "description": "Nested Pack",
                "pack_format": 61,
                "known_packs": [
                    {
                        "namespace": "nested",
                        "id": "pack",
                        "version": "2.0.0"
                    }
                ]
            }
        }"#;
        std::fs::write(pack_path.join("pack.mcmeta"), mcmeta_content_nested).unwrap();

        let (_, _, known_packs) = super::read_pack_mcmeta(pack_path);
        assert_eq!(known_packs.len(), 1);
        assert_eq!(known_packs[0].namespace, "nested");
        assert_eq!(known_packs[0].id, "pack");
        assert_eq!(known_packs[0].version, "2.0.0");
    }

    #[test]
    fn world_packs_follow_the_saved_features() {
        let world = tempfile::tempdir().unwrap();
        let write_pack = |name: &str, features: &str| {
            let dir = world.path().join("datapacks").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("pack.mcmeta"),
                format!(
                    r#"{{"features":{{"enabled":[{features}]}},"pack":{{"description":"","min_format":121,"max_format":121}}}}"#
                ),
            )
            .unwrap();
        };
        write_pack("carts", r#""minecraft:minecart_improvements""#);
        write_pack("broken", r#""minecraft:no_such_flag""#);
        let level =
            || pumpkin_world::world_info::LevelData::default(pumpkin_util::world_seed::Seed(0));
        let pack = |name: &str| name.to_owned();

        // A new world allows every flag and picks up its own packs.
        let mut created = level();
        DatapackManager::configure_world_packs(world.path(), &mut created, true);
        assert!(created.data_packs.enabled.contains(&pack("file/carts")));
        assert_eq!(
            created.enabled_features,
            ["minecraft:vanilla", "minecraft:minecart_improvements"]
        );
        // An unreadable pack is neither enabled nor disabled.
        assert!(!created.data_packs.enabled.contains(&pack("file/broken")));
        assert!(!created.data_packs.disabled.contains(&pack("file/broken")));
        // Packs compiled into Pumpkin aren't saved.
        assert!(
            !created
                .data_packs
                .enabled
                .contains(&pack("pumpkin-unit-test"))
        );

        // A world saved without the flag disables a pack that needs it, and keeps a zip pack
        // Pumpkin can't read.
        std::fs::write(world.path().join("datapacks").join("old.zip"), b"").unwrap();
        let mut plain = level();
        plain.data_packs.enabled.push(pack("file/carts"));
        plain.data_packs.enabled.push(pack("file/old.zip"));
        DatapackManager::configure_world_packs(world.path(), &mut plain, false);
        assert!(plain.data_packs.disabled.contains(&pack("file/carts")));
        assert!(plain.data_packs.enabled.contains(&pack("file/old.zip")));
        assert_eq!(plain.enabled_features, ["minecraft:vanilla"]);

        // Older Pumpkin enabled a feature from the pack name alone, but only saves without
        // `enabled_features` get it back.
        let mut saved = level();
        saved
            .data_packs
            .enabled
            .push(pack("file/minecart_improvements"));
        saved.data_packs.disabled.push(pack("file/carts"));
        let mut migrated = saved.clone();
        DatapackManager::configure_world_packs(world.path(), &mut saved, false);
        assert_eq!(saved.enabled_features, ["minecraft:vanilla"]);
        migrated.enabled_features_missing = true;
        DatapackManager::configure_world_packs(world.path(), &mut migrated, false);
        assert!(
            migrated
                .data_packs
                .enabled
                .contains(&pack("minecart_improvements"))
        );
        assert_eq!(
            migrated.enabled_features,
            ["minecraft:vanilla", "minecraft:minecart_improvements"]
        );
        // The alias keeps its place, even when another pack provides the same flag.
        let mut aliased = level();
        aliased.enabled_features_missing = true;
        aliased
            .data_packs
            .enabled
            .extend([pack("file/minecart_improvements"), pack("file/carts")]);
        DatapackManager::configure_world_packs(world.path(), &mut aliased, false);
        assert_eq!(
            aliased.data_packs.enabled,
            ["vanilla", "minecart_improvements", "file/carts"]
        );

        // A saved flag no pack provides brings its feature pack back.
        let mut kept = level();
        kept.data_packs.disabled.push(pack("file/carts"));
        kept.enabled_features
            .push("minecraft:minecart_improvements".to_owned());
        DatapackManager::configure_world_packs(world.path(), &mut kept, false);
        assert!(
            kept.data_packs
                .enabled
                .contains(&pack("minecart_improvements"))
        );
        assert_eq!(
            kept.enabled_features,
            ["minecraft:vanilla", "minecraft:minecart_improvements"]
        );
    }

    /// An older save keeps its feature flag even when the bundled feature packs are missing.
    #[test]
    fn legacy_features_survive_missing_bundled_packs() {
        let mut level =
            pumpkin_world::world_info::LevelData::default(pumpkin_util::world_seed::Seed(0));
        level.data_packs.enabled.extend([
            "file/minecart_improvements".to_owned(),
            "file/carts".to_owned(),
        ]);
        enable_legacy_pack_features(&mut level, &[]);
        assert_eq!(
            level.enabled_features,
            ["minecraft:vanilla", "minecraft:minecart_improvements"]
        );
    }

    #[test]
    fn pack_metadata_needs_a_described_pack_section() {
        let dir = tempfile::tempdir().unwrap();
        let features = |meta: &str| {
            std::fs::write(dir.path().join("pack.mcmeta"), meta).unwrap();
            super::mcmeta_features(dir.path())
        };
        // A bad format range falls back to the description alone, and no `features` is fine.
        assert!(matches!(
            features(r#"{"pack":{"description":"x","min_format":"bad"}}"#),
            Ok(requested) if requested.is_empty()
        ));
        assert!(matches!(
            features("\u{feff}{\"pack\":{\"description\":\"x\"}}"),
            Ok(requested) if requested.is_empty()
        ));
        assert!(matches!(
            features(r#"{"features":{"enabled":[]}}"#),
            Err(super::PackMetaError::Missing)
        ));
        for invalid in [
            r#"{"pack":null}"#,
            r#"{"pack":{}}"#,
            r#"{"pack":{"description":[]}}"#,
            "[]",
        ] {
            assert!(
                matches!(features(invalid), Err(super::PackMetaError::Invalid(_))),
                "{invalid}"
            );
        }
    }

    #[test]
    fn enabled_packs_load_in_saved_order() {
        let world = tempfile::tempdir().unwrap();
        let datapacks = world.path().join("datapacks");
        for name in ["a", "b"] {
            let dir = datapacks.join(name);
            std::fs::create_dir_all(dir.join("data/test/function")).unwrap();
            std::fs::create_dir_all(dir.join("data/minecraft/dimension")).unwrap();
            std::fs::write(dir.join("pack.mcmeta"), r#"{"pack":{"description":""}}"#).unwrap();
            std::fs::write(
                dir.join("data/test/function/f.mcfunction"),
                format!("say {name}"),
            )
            .unwrap();
            let definition = serde_json::json!({
                "type": "minecraft:overworld",
                "generator": {
                    "type": "minecraft:flat",
                    "settings": {
                        "biome": "minecraft:the_void",
                        "features": name == "a",
                        "layers": []
                    }
                }
            });
            std::fs::write(
                dir.join("data/minecraft/dimension/overworld.json"),
                definition.to_string(),
            )
            .unwrap();
        }
        let mut test_instances = std::collections::HashMap::new();
        let mut damage_types = std::collections::HashMap::new();
        let mut dynamic_registries = std::collections::HashMap::new();
        let mut dimensions = std::collections::HashMap::new();
        let mut trade_registry = super::TradeRegistry::new();
        let mut tags = super::tag_loader::PackTags::default();
        let mut acc = super::PackContentAccumulators {
            test_instances: &mut test_instances,
            damage_types: &mut damage_types,
            dynamic_registries: &mut dynamic_registries,
            dimension_definitions: Some(&mut dimensions),
            trade_registry: &mut trade_registry,
            worldgen: &mut super::WorldgenPaths::default(),
            tags: &mut tags,
        };
        let mut loaded = Vec::new();
        let enabled = ["file/b".to_owned(), "file/a".to_owned()];
        super::load_enabled_packs(&datapacks, &enabled, &mut acc, &mut loaded);

        let ids: Vec<&str> = loaded.iter().map(|pack| pack.id.as_str()).collect();
        assert_eq!(ids, ["file/b", "file/a"]);
        let resources = super::advancement_resources::prepare(world.path(), &enabled).unwrap();
        assert_eq!(resources.functions["test:f"].as_ref(), ["say a"]);
        assert_eq!(
            dimensions["minecraft:overworld"]["generator"]["settings"]["features"].as_bool(),
            Some(true)
        );
    }

    #[test]
    fn archive_startup_resources_are_loaded_and_worldgen_is_staged()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write as _;

        let world = tempfile::tempdir()?;
        let path = world.path().join("resources.zip");
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&path)?);
        for (name, contents) in [
            (
                "data/test/damage_type/hit.json",
                r#"{"message_id":"hit","scaling":"never","exhaustion":0.0}"#,
            ),
            ("data/test/structure/room.nbt", "staged template"),
            (
                "data/test/worldgen/template_pool/room.json",
                r#"{"name":"test:room","fallback":"minecraft:empty","elements":[]}"#,
            ),
            (
                "data/test/worldgen/processor_list/room.json",
                r#"{"processors":[]}"#,
            ),
            (
                "data/test/trade_set/empty.json",
                r#"{"trades":[],"amount":0}"#,
            ),
        ] {
            archive.start_file(name, zip::write::SimpleFileOptions::default())?;
            archive.write_all(contents.as_bytes())?;
        }
        archive.finish()?;
        let mut tests = std::collections::HashMap::new();
        let mut damage = std::collections::HashMap::new();
        let mut registries = std::collections::HashMap::new();
        let mut trades = super::TradeRegistry::new();
        let mut worldgen = super::WorldgenPaths::default();
        let mut tags = super::tag_loader::PackTags::default();
        let counts = super::load_pack_contents(
            &path,
            "test",
            &mut super::PackContentAccumulators {
                worldgen: &mut worldgen,
                tags: &mut tags,
                test_instances: &mut tests,
                damage_types: &mut damage,
                dynamic_registries: &mut registries,
                dimension_definitions: None,
                trade_registry: &mut trades,
            },
        );
        assert_eq!(counts.damage_types, 1);
        assert!(damage.contains_key("test:hit"));
        assert!(counts.trade_sets > 0);
        assert!(trades.trade_sets.contains_key("test:empty"));
        assert_eq!(worldgen.structures.len(), 1);
        assert_eq!(worldgen.pools.len(), 1);
        assert_eq!(worldgen.processors.len(), 1);
        assert_eq!(
            std::fs::read(worldgen.structures[0].1.join("room.nbt"))?,
            b"staged template"
        );
        assert!(!path.join("data").exists());
        Ok(())
    }

    #[test]
    fn directory_worldgen_overlays_follow_metadata_order() -> Result<(), Box<dyn std::error::Error>>
    {
        let pack = tempfile::tempdir()?;
        std::fs::write(
            pack.path().join("pack.mcmeta"),
            r#"{"pack":{"description":"test"},"overlays":{"entries":[{"directory":"active","formats":{"min_inclusive":129,"max_inclusive":129}}]}}"#,
        )?;
        for prefix in ["", "active/"] {
            for directory in [
                "structure",
                "worldgen/template_pool",
                "worldgen/processor_list",
            ] {
                std::fs::create_dir_all(
                    pack.path().join(format!("{prefix}data/test/{directory}")),
                )?;
            }
        }
        let mut tests = std::collections::HashMap::new();
        let mut damage = std::collections::HashMap::new();
        let mut registries = std::collections::HashMap::new();
        let mut trades = super::TradeRegistry::new();
        let mut worldgen = super::WorldgenPaths::default();
        let mut tags = super::tag_loader::PackTags::default();
        super::load_pack_contents(
            pack.path(),
            "test",
            &mut super::PackContentAccumulators {
                worldgen: &mut worldgen,
                tags: &mut tags,
                test_instances: &mut tests,
                damage_types: &mut damage,
                dynamic_registries: &mut registries,
                dimension_definitions: None,
                trade_registry: &mut trades,
            },
        );
        for paths in [&worldgen.structures, &worldgen.pools, &worldgen.processors] {
            assert_eq!(paths.len(), 2);
            assert!(paths[0].1.starts_with(pack.path().join("data")));
            assert!(paths[1].1.starts_with(pack.path().join("active/data")));
        }
        Ok(())
    }

    #[test]
    fn reload_keeps_plugin_biome_raw_ids() {
        let world = tempfile::tempdir().unwrap();
        let pack = world.path().join("datapacks/biomes");
        std::fs::create_dir_all(pack.join("data/test/worldgen/biome")).unwrap();
        std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":""}}"#).unwrap();
        std::fs::write(
            pack.join("data/test/worldgen/biome/added.json"),
            r#"{"temperature":0.5,"downfall":0.5,"has_precipitation":true,"effects":{"water_color":0},"carvers":[],"features":[]}"#,
        )
        .unwrap();

        let manager = DatapackManager::new();
        let recipes = super::RecipeManager::new();
        manager.load_all(world.path(), &[], &recipes).unwrap();
        let registry = "minecraft:worldgen/biome";
        let plugin_id = manager
            .register_dynamic_registry_entry(registry, "plugin:kept".into(), Box::new([]), 255)
            .unwrap();

        manager
            .load_all(world.path(), &["file/biomes".to_owned()], &recipes)
            .unwrap();

        assert_eq!(
            manager.get_dynamic_registry_raw_id(registry, "plugin:kept"),
            Some(plugin_id)
        );
        assert_eq!(
            manager.get_dynamic_registry_raw_id(registry, "test:added"),
            None
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "Checks all supported vanilla resource types"
    )]
    fn vanilla_datapack_coverage_test() {
        let datapack_path = std::env::current_exe()
            .unwrap()
            .with_file_name("assets")
            .join("datapack");
        let datapack_path = if datapack_path.is_dir() {
            datapack_path
        } else {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/datapack")
        };
        if !datapack_path.join("data/minecraft").is_dir() {
            return;
        }
        let mut test_instances = std::collections::HashMap::new();
        let mut damage_types = std::collections::HashMap::new();
        let mut dynamic_registries = std::collections::HashMap::new();
        let mut trade_registry = super::TradeRegistry::new();
        let mut tags = super::tag_loader::PackTags::default();

        let mut acc = super::PackContentAccumulators {
            test_instances: &mut test_instances,
            damage_types: &mut damage_types,
            dynamic_registries: &mut dynamic_registries,
            dimension_definitions: None,
            trade_registry: &mut trade_registry,
            worldgen: &mut super::WorldgenPaths::default(),
            tags: &mut tags,
        };

        let mut counts = super::load_pack_contents(&datapack_path, "vanilla", &mut acc);
        counts.structures = acc
            .worldgen
            .structures
            .iter()
            .map(|(namespace, path)| {
                super::structure_loader::load_structures_from_dir(namespace, path)
            })
            .sum();
        counts.template_pools = acc
            .worldgen
            .pools
            .iter()
            .map(|(namespace, path)| {
                super::structure_loader::load_template_pools_from_dir(namespace, path)
            })
            .sum();
        counts.processor_lists = acc
            .worldgen
            .processors
            .iter()
            .map(|(namespace, path)| {
                super::structure_loader::load_processor_lists_from_dir(namespace, path)
            })
            .sum();
        let advancements = super::advancement_resources::prepare(
            std::path::Path::new("."),
            &["vanilla".to_owned()],
        )
        .unwrap();
        assert_eq!(
            advancements.recipes.len(),
            2107,
            "all vanilla recipes must load"
        );
        assert_eq!(
            advancements.loot_tables.len(),
            1473,
            "all vanilla loot tables must load"
        );
        assert_eq!(
            advancements.definitions.len(),
            pumpkin_data::advancement_definition::VANILLA_ADVANCEMENTS.len()
        );
        assert_eq!(counts.structures, 1511, "all vanilla structures must load");
        assert_eq!(
            counts.template_pools, 245,
            "all vanilla template pools must load"
        );
        assert_eq!(
            counts.processor_lists, 40,
            "all vanilla processor lists must load"
        );
        assert_eq!(
            counts.damage_types, 51,
            "all vanilla damage types must load"
        );
        assert_eq!(
            advancements.context_int_providers.len(),
            26,
            "all vanilla int providers must load"
        );
        assert_eq!(
            advancements.context_float_providers.len(),
            4,
            "all vanilla float providers must load"
        );
        assert_eq!(
            counts.test_instances, 1,
            "all vanilla test instances must load"
        );
        assert!(
            counts.dynamic_registries >= 2080,
            "all vanilla dynamic registry entries must load"
        );
        assert!(
            advancements.tags.len() >= 1406,
            "all vanilla tags must load"
        );
        assert_eq!(
            advancements.ids("minecraft:predicate").len(),
            3,
            "all vanilla predicates must load"
        );
    }

    #[test]
    fn bundled_trade_rebalance_coverage_test() {
        if let Some(pack_path) = super::feature_packs()
            .into_iter()
            .find(|pack| pack.id == "trade_rebalance")
            .and_then(|pack| pack.path)
        {
            let mut test_instances = std::collections::HashMap::new();
            let mut damage_types = std::collections::HashMap::new();
            let mut dynamic_registries = std::collections::HashMap::new();
            let mut trade_registry = super::TradeRegistry::new();
            let mut tags = super::tag_loader::PackTags::default();

            let mut acc = super::PackContentAccumulators {
                test_instances: &mut test_instances,
                damage_types: &mut damage_types,
                dynamic_registries: &mut dynamic_registries,
                dimension_definitions: None,
                trade_registry: &mut trade_registry,
                worldgen: &mut super::WorldgenPaths::default(),
                tags: &mut tags,
            };

            let counts = super::load_pack_contents(&pack_path, "trade_rebalance", &mut acc);
            assert!(counts.trades > 0, "trade rebalance must load trades");
            assert!(
                counts.trade_tags > 0,
                "trade rebalance must load trade tags"
            );
            let resources = super::advancement_resources::prepare(
                std::path::Path::new("."),
                &["vanilla".to_owned(), "trade_rebalance".to_owned()],
            )
            .unwrap();
            assert!(
                resources
                    .loot_tables
                    .contains_key("minecraft:entities/villager"),
                "trade rebalance must load its villager loot table"
            );
        }
    }

    #[test]
    fn datapack_manager_dynamic_registry_and_tag_test() {
        let manager = super::DatapackManager::new();
        assert!(
            manager
                .dynamic_registry_manager
                .get_synced_registries()
                .len()
                >= 30
        );
        let synced = manager.get_all_synced_registries();
        assert!(
            synced
                .iter()
                .any(|r| r.registry_id == "minecraft:painting_variant")
        );
        assert!(
            synced
                .iter()
                .any(|r| r.registry_id == "minecraft:wolf_variant")
        );
    }
}
