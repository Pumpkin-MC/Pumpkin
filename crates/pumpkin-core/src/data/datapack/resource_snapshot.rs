use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Deref;
use std::sync::Arc;

use pumpkin_data::advancement_definition::AdvancementDefinitions;
use pumpkin_protocol::codec::recipe::DynamicRecipe;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::loot_table::DynamicLootTable;
use serde_json::Value;

/// Reloadable resources selected and decoded from one pack generation.
#[derive(Clone, Default)]
pub struct ResourceSnapshot {
    pub advancements: Arc<AdvancementDefinitions>,
    pub(crate) pack_counts: HashMap<String, (usize, usize)>,
    pub(crate) functions: Arc<HashMap<String, Arc<[String]>>>,
    pub(crate) function_tags: Arc<HashMap<String, Vec<String>>>,
    pub(crate) recipes: Arc<[DynamicRecipe]>,
    pub(crate) context_int_providers: Arc<HashMap<String, pumpkin_nbt::tag::NbtTag>>,
    pub(crate) context_float_providers: Arc<HashMap<String, pumpkin_nbt::tag::NbtTag>>,
    pub(crate) predicates:
        Arc<HashMap<String, pumpkin_data::advancement_condition::ContextPredicate>>,
    pub(crate) loot_tables: Arc<HashMap<String, Arc<DynamicLootTable>>>,
    // Programmatic replacements invalidate their original datapack JSON.
    pub(crate) json: Arc<BTreeMap<(String, Identifier), Value>>,
    pub(crate) tags: Arc<BTreeMap<(String, Identifier), Vec<Identifier>>>,
    pub(crate) registry_entries: Arc<BTreeMap<String, BTreeSet<Identifier>>>,
}

impl From<AdvancementDefinitions> for ResourceSnapshot {
    fn from(advancements: AdvancementDefinitions) -> Self {
        Self {
            advancements: Arc::new(advancements),
            ..Self::default()
        }
    }
}

impl Deref for ResourceSnapshot {
    type Target = AdvancementDefinitions;

    fn deref(&self) -> &Self::Target {
        &self.advancements
    }
}

impl ResourceSnapshot {
    pub(crate) fn ids(&self, registry: &str) -> Vec<String> {
        self.json
            .keys()
            .filter(|(kind, _)| kind == registry)
            .map(|(_, id)| id.to_string())
            .collect()
    }

    #[must_use]
    pub fn contains_registry_entry(&self, registry: &str, id: &Identifier) -> bool {
        self.registry_entries
            .get(registry)
            .is_some_and(|entries| entries.contains(id))
    }

    pub(crate) fn insert_runtime_entry(&mut self, registry: &str, id: Identifier) {
        Arc::make_mut(&mut self.json).remove(&(registry.to_owned(), id.clone()));
        if registry == "minecraft:predicate" {
            Arc::make_mut(&mut self.predicates).remove(&id.to_string());
        }
        Arc::make_mut(&mut self.registry_entries)
            .entry(registry.to_owned())
            .or_default()
            .insert(id);
    }

    pub(crate) fn remove_runtime_entry(&mut self, registry: &str, id: &Identifier) {
        Arc::make_mut(&mut self.json).remove(&(registry.to_owned(), id.clone()));
        if registry == "minecraft:predicate" {
            Arc::make_mut(&mut self.predicates).remove(&id.to_string());
        }
        if let Some(entries) = Arc::make_mut(&mut self.registry_entries).get_mut(registry) {
            entries.remove(id);
        }
        for ((kind, _), entries) in Arc::make_mut(&mut self.tags) {
            if kind == registry {
                entries.retain(|entry| entry != id);
            }
        }
    }

    pub(crate) fn json(&self, registry: &str, id: &str) -> Option<&Value> {
        let id = Identifier::parse(id).ok()?;
        self.json.get(&(registry.to_owned(), id))
    }

    pub(crate) fn tag(&self, registry: &str, id: &str) -> Option<&[Identifier]> {
        let registry = if registry.contains(':') {
            registry.to_owned()
        } else {
            format!("minecraft:{registry}")
        };
        let id = Identifier::parse(id.strip_prefix('#').unwrap_or(id)).ok()?;
        self.tags.get(&(registry, id)).map(Vec::as_slice)
    }
}
