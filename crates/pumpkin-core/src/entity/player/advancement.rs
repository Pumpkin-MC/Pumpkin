mod disk;
pub mod predicate;
pub mod trigger;
mod visibility_evaluator;

use crate::data::advancement_data::AdvancementManager;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use indexmap::IndexMap;
use pumpkin_data::advancement_data::{
    AdvancementNode, AdvancementProgressData, AdvancementRequirement, AdvancementReward, Criteria,
};
use pumpkin_data::{ADVANCEMENT_TREE, Advancement, translation};
use pumpkin_protocol::bedrock::server::text::SText;
use pumpkin_protocol::java::client::play::{
    CSelectAdvancementsTab, CSystemChatMessage, CUpdateAdvancements,
};
use pumpkin_util::identifier::Identifier;
use pumpkin_util::text::TextComponent;
use pumpkin_util::translation::Locale;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::read;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::error;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
pub struct CriterionProgress(pub Option<SystemTime>);

impl CriterionProgress {
    pub fn grant(&mut self) {
        self.0 = Some(SystemTime::now());
    }

    pub const fn revoke(&mut self) {
        self.0 = None;
    }

    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.0.is_some()
    }
}

/// Represents the progress of a given advancement for a player.
///
/// Tracks whether the advancement has been fully completed. In the future,
/// this will also track specific criteria progress.
#[derive(Debug, Clone, Default)]
pub struct AdvancementProgress {
    /// Indicates the different progress of all criteria currently only a boolean
    pub criteria: HashMap<Arc<str>, CriterionProgress>,
    /// The Requirement for the Advancement to be mark as complete
    pub requirements: AdvancementRequirement,
}

impl AdvancementProgress {
    /// Returns `true` if the advancement is done.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.requirements.test(|s| self.is_criterion_done(s))
    }

    /// Check if a criterion his mark has complete
    fn is_criterion_done(&self, criterion: &str) -> bool {
        self.criteria
            .get(criterion)
            .is_some_and(CriterionProgress::is_done)
    }

    /// Returns `true` if the advancement has any progress. Currently just returns if it is fully complete.
    #[must_use]
    pub fn has_progress(&self) -> bool {
        for value in self.criteria.values() {
            if value.is_done() {
                return true;
            }
        }
        false
    }

    pub fn grant_progress(&mut self, name: &str) -> bool {
        if let Some(value) = self.criteria.get_mut(name)
            && !value.is_done()
        {
            value.grant();
            true
        } else {
            false
        }
    }

    pub fn revoke_progress(&mut self, name: &str) -> bool {
        if let Some(value) = self.criteria.get_mut(name)
            && value.is_done()
        {
            value.revoke();
            true
        } else {
            false
        }
    }

    pub fn update(&mut self, requirements: AdvancementRequirement) {
        let names = requirements.names();
        self.criteria.retain(|key, _criterion| names.contains(key));
        for name in names {
            self.criteria.entry(name).or_default();
        }
        self.requirements = requirements;
    }

    #[inline]
    pub fn get_remaining_criteria(&self) -> impl Iterator<Item = Arc<str>> {
        self.criteria
            .iter()
            .filter(|&(_id, criterion)| !criterion.is_done())
            .map(|(id, _criterion)| id.clone())
    }

    #[inline]
    pub fn get_completed_criteria(&self) -> impl Iterator<Item = Arc<str>> {
        self.criteria
            .iter()
            .filter(|&(_id, criterion)| criterion.is_done())
            .map(|(id, _criterion)| id.clone())
    }
}

impl Serialize for AdvancementProgress {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let map: HashMap<&Arc<str>, &CriterionProgress> = self
            .criteria
            .iter()
            .filter(|(_key, criteria)| criteria.is_done())
            .collect();
        map.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AdvancementProgress {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let criteria = HashMap::<Arc<str>, CriterionProgress>::deserialize(deserializer)?;
        Ok(Self {
            criteria,
            requirements: AdvancementRequirement::default(),
        })
    }
}

#[derive(Clone, Default)]
pub struct AdvancementProgressMap {
    pub map: IndexMap<&'static Advancement, AdvancementProgress>,
}

impl AdvancementProgressMap {
    /// Gets a mutable reference to the current progress for a given advancement. Creates the state entry if missing.
    pub fn get_mut_or_start_progress(
        &mut self,
        advancement: &'static Advancement,
    ) -> &mut AdvancementProgress {
        self.map.entry(advancement).or_insert_with(|| {
            let mut progress = AdvancementProgress::default();
            progress.update(AdvancementRequirement::from_const(advancement.requirements));
            progress
        })
    }

    #[inline]
    pub fn clear(&mut self) {
        self.map.clear();
    }

    #[inline]
    pub fn insert(&mut self, advancement: &'static Advancement, progress: AdvancementProgress) {
        self.map.insert(advancement, progress);
    }

    #[must_use]
    #[inline]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[must_use]
    #[inline]
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// An active listener for an incomplete advancement criterion.
#[derive(Clone)]
pub struct ActiveCriterionListener {
    pub advancement: &'static Advancement,
    pub criterion: &'static str,
    pub conditions: Arc<predicate::CriterionConditions>,
}

impl std::fmt::Debug for ActiveCriterionListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveCriterionListener")
            .field("advancement", &self.advancement.id)
            .field("criterion", &self.criterion)
            .field("conditions", &self.conditions)
            .finish()
    }
}

#[derive(Clone)]
enum RecipeIndexKey {
    Unsatisfiable,
    Recipes(Box<[Arc<str>]>),
    Wildcard,
}

impl RecipeIndexKey {
    fn from_conditions(cond: &predicate::CriterionConditions) -> Self {
        match cond {
            predicate::CriterionConditions::RecipeUnlocked(pred) => {
                if pred.recipes.is_empty() {
                    Self::Wildcard
                } else {
                    let mut keys: Vec<Arc<str>> = pred
                        .recipes
                        .iter()
                        .map(|r| Arc::<str>::from(r.strip_prefix("minecraft:").unwrap_or(r)))
                        .collect();
                    keys.sort_unstable();
                    keys.dedup();
                    Self::Recipes(keys.into_boxed_slice())
                }
            }
            predicate::CriterionConditions::Custom { .. } => Self::Wildcard,
            _ => Self::Unsatisfiable,
        }
    }
}

struct CachedVanillaCriterion {
    conditions: Arc<predicate::CriterionConditions>,
    inventory_compiled: Option<Arc<predicate::CompiledInventoryPredicate>>,
    recipe_key: Option<RecipeIndexKey>,
}

const INVENTORY_CHANGED_TRIGGER: &str = "minecraft:inventory_changed";
const RECIPE_UNLOCKED_TRIGGER: &str = "minecraft:recipe_unlocked";

static VANILLA_CRITERIA_CACHE: std::sync::LazyLock<
    FxHashMap<(&'static Advancement, &'static str), CachedVanillaCriterion>,
> = std::sync::LazyLock::new(|| {
    let mut map = FxHashMap::default();
    for node in &ADVANCEMENT_TREE.nodes_vector {
        for crit in node.value.criteria_definitions {
            let conditions = Arc::new(predicate::CriterionConditions::from(crit.conditions));
            let inventory_compiled = (crit.trigger == INVENTORY_CHANGED_TRIGGER)
                .then(|| Arc::new(predicate::CompiledInventoryPredicate::compile(&conditions)));
            let recipe_key = (crit.trigger == RECIPE_UNLOCKED_TRIGGER)
                .then(|| RecipeIndexKey::from_conditions(&conditions));
            map.insert(
                (node.value, crit.name),
                CachedVanillaCriterion {
                    conditions,
                    inventory_compiled,
                    recipe_key,
                },
            );
        }
    }
    map
});

#[derive(Default)]
struct TriggerSlotIndex {
    key_to_slot: FxHashMap<(&'static Advancement, &'static str), u32>,
    pos_by_slot: Vec<u32>,
    slot_by_pos: Vec<u32>,
}

#[derive(Default)]
struct InventoryListenerIndex {
    by_item: FxHashMap<u16, Vec<u32>>,
    wildcards: Vec<u32>,
    compiled_by_slot: Vec<Arc<predicate::CompiledInventoryPredicate>>,
    visited: Vec<u32>,
    visit_gen: u32,
}

impl InventoryListenerIndex {
    fn clear(&mut self) {
        self.by_item.clear();
        self.wildcards.clear();
        self.compiled_by_slot.clear();
        self.visited.clear();
        self.visit_gen = 0;
    }

    fn insert(&mut self, slot_id: u32, compiled: Arc<predicate::CompiledInventoryPredicate>) {
        debug_assert_eq!(self.compiled_by_slot.len(), slot_id as usize);
        match &compiled.index_key {
            predicate::InventoryIndexKey::Unsatisfiable => {}
            predicate::InventoryIndexKey::Items(ids) => {
                for &id in ids {
                    self.by_item.entry(id).or_default().push(slot_id);
                }
            }
            predicate::InventoryIndexKey::Wildcard => {
                self.wildcards.push(slot_id);
            }
        }
        self.compiled_by_slot.push(compiled);
    }

    fn next_generation(&mut self, slot_count: usize) -> u32 {
        if self.visited.len() < slot_count {
            self.visited.resize(slot_count, 0);
        }
        self.visit_gen = self.visit_gen.wrapping_add(1);
        if self.visit_gen == 0 {
            self.visited.fill(0);
            self.visit_gen = 1;
        }
        self.visit_gen
    }
}

#[derive(Default)]
struct RecipeListenerIndex {
    by_recipe: FxHashMap<Arc<str>, Vec<u32>>,
    wildcards: Vec<u32>,
}

impl RecipeListenerIndex {
    fn clear(&mut self) {
        self.by_recipe.clear();
        self.wildcards.clear();
    }

    fn insert(&mut self, slot_id: u32, key: &RecipeIndexKey) {
        match key {
            RecipeIndexKey::Unsatisfiable => {}
            RecipeIndexKey::Recipes(recipes) => {
                for recipe in recipes {
                    self.by_recipe
                        .entry(recipe.clone())
                        .or_default()
                        .push(slot_id);
                }
            }
            RecipeIndexKey::Wildcard => {
                self.wildcards.push(slot_id);
            }
        }
    }
}

#[derive(Default)]
struct ListenerIndices {
    positions: FxHashMap<&'static str, TriggerSlotIndex>,
    inventory: InventoryListenerIndex,
    recipe_unlocked: RecipeListenerIndex,
}

impl ListenerIndices {
    fn clear(&mut self) {
        self.positions.clear();
        self.inventory.clear();
        self.recipe_unlocked.clear();
    }

    fn register(
        &mut self,
        active_listeners: &mut HashMap<&'static str, Vec<ActiveCriterionListener>>,
        advancement: &'static Advancement,
        criterion_def: &'static pumpkin_data::advancement_data::AdvancementCriterion,
    ) {
        let trigger = criterion_def.trigger;
        let slot_index = self.positions.entry(trigger).or_default();
        if let Some(&slot_id) = slot_index
            .key_to_slot
            .get(&(advancement, criterion_def.name))
        {
            if slot_index.pos_by_slot[slot_id as usize] != u32::MAX {
                return;
            }
            let conditions = VANILLA_CRITERIA_CACHE
                .get(&(advancement, criterion_def.name))
                .map_or_else(
                    || {
                        Arc::new(predicate::CriterionConditions::from(
                            criterion_def.conditions,
                        ))
                    },
                    |cached| cached.conditions.clone(),
                );
            let list = active_listeners.entry(trigger).or_default();
            let pos = list.len() as u32;
            list.push(ActiveCriterionListener {
                advancement,
                criterion: criterion_def.name,
                conditions,
            });
            slot_index.pos_by_slot[slot_id as usize] = pos;
            slot_index.slot_by_pos.push(slot_id);
            return;
        }

        let (conditions, inventory_compiled, recipe_key) = VANILLA_CRITERIA_CACHE
            .get(&(advancement, criterion_def.name))
            .map_or_else(
                || {
                    let cond = Arc::new(predicate::CriterionConditions::from(
                        criterion_def.conditions,
                    ));
                    let inv = (trigger == INVENTORY_CHANGED_TRIGGER)
                        .then(|| Arc::new(predicate::CompiledInventoryPredicate::compile(&cond)));
                    let rec = (trigger == RECIPE_UNLOCKED_TRIGGER)
                        .then(|| RecipeIndexKey::from_conditions(&cond));
                    (cond, inv, rec)
                },
                |cached| {
                    (
                        cached.conditions.clone(),
                        cached.inventory_compiled.clone(),
                        cached.recipe_key.clone(),
                    )
                },
            );

        let list = active_listeners.entry(trigger).or_default();
        let pos = list.len() as u32;
        list.push(ActiveCriterionListener {
            advancement,
            criterion: criterion_def.name,
            conditions,
        });

        let slot_id = slot_index.pos_by_slot.len() as u32;
        slot_index.pos_by_slot.push(pos);
        slot_index.slot_by_pos.push(slot_id);
        slot_index
            .key_to_slot
            .insert((advancement, criterion_def.name), slot_id);

        if let Some(compiled) = inventory_compiled {
            self.inventory.insert(slot_id, compiled);
        }
        if let Some(key) = recipe_key {
            self.recipe_unlocked.insert(slot_id, &key);
        }
    }

    fn unregister(
        &mut self,
        active_listeners: &mut HashMap<&'static str, Vec<ActiveCriterionListener>>,
        trigger: &'static str,
        advancement: &'static Advancement,
        criterion: &'static str,
    ) {
        let Some(slot_index) = self.positions.get_mut(trigger) else {
            return;
        };
        let Some(&slot_id) = slot_index.key_to_slot.get(&(advancement, criterion)) else {
            return;
        };
        let pos = slot_index.pos_by_slot[slot_id as usize];
        if pos == u32::MAX {
            return;
        }
        slot_index.pos_by_slot[slot_id as usize] = u32::MAX;

        if let Some(list) = active_listeners.get_mut(trigger) {
            let pos = pos as usize;
            list.swap_remove(pos);
            slot_index.slot_by_pos.swap_remove(pos);
            if pos < list.len() {
                let moved_slot = slot_index.slot_by_pos[pos];
                slot_index.pos_by_slot[moved_slot as usize] = pos as u32;
            }
        }
    }
}

/// Manages a player's collection of advancements.
///
/// This handles saving, loading, and tracking the state of granted / revoked advancements.
pub struct PlayerAdvancement {
    pub progress: AdvancementProgressMap,
    pub is_first_packet: bool,
    pub roots_to_update: HashSet<&'static AdvancementNode>,
    pub visible: HashSet<&'static Advancement>,
    pub progress_changed: HashSet<&'static Advancement>,
    pub manager: Arc<AdvancementManager>,
    pub path: PathBuf,
    load_failed: bool,
    unloaded_progress: BTreeMap<Identifier, disk::Progress>,
    pub last_selected_tab: Option<&'static Advancement>,
    /// A weak reference to the player who owns these advancements.
    pub player: Weak<Player>,
    /// Active criteria listeners keyed by trigger identifier (e.g. `minecraft:inventory_changed`).
    /// Mutate only through `PlayerAdvancement` methods so `listener_indices` stays in sync.
    pub active_listeners: HashMap<&'static str, Vec<ActiveCriterionListener>>,
    listener_indices: ListenerIndices,
}

/// The state changes produced by awarding an advancement criterion.
///
/// Completion side effects are deliberately deferred until after the caller releases the
/// player's advancement lock.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[must_use]
pub struct AdvancementAward {
    awarded: bool,
    completed: bool,
}

impl AdvancementAward {
    #[must_use]
    pub const fn awarded(self) -> bool {
        self.awarded
    }

    pub const fn combine(self, other: Self) -> Self {
        Self {
            awarded: self.awarded || other.awarded,
            completed: self.completed || other.completed,
        }
    }
}

/// Errors that can occur when saving or loading advancement data.
#[derive(Debug, thiserror::Error)]
pub enum AdvancementDataError {
    #[error("IO error: {0}")]
    Io(std::io::Error),
    #[error("JSON error: {0}")]
    Json(serde_json::Error),
    #[error("Unsupported advancement data version: {0}")]
    Version(i32),
}

impl PlayerAdvancement {
    /// Creates a new instance of `PlayerAdvancement`.
    #[must_use]
    pub fn new(manager: Arc<AdvancementManager>, uuid: Uuid) -> Self {
        let mut pa = Self {
            progress: AdvancementProgressMap::default(),
            path: manager.advancement_path.join(format!("{uuid}.json")),
            load_failed: false,
            unloaded_progress: BTreeMap::new(),
            manager,
            player: Weak::new(),
            is_first_packet: true,
            roots_to_update: HashSet::default(),
            visible: HashSet::default(),
            progress_changed: HashSet::default(),
            last_selected_tab: None,
            active_listeners: HashMap::default(),
            listener_indices: ListenerIndices::default(),
        };
        pa.register_all_listeners();
        pa
    }

    /// Associates the `PlayerAdvancement` data with the given player.
    pub fn set_player(&mut self, player: &Arc<Player>) {
        self.player = Arc::downgrade(player);
    }

    fn clear_listener_indices(&mut self) {
        self.active_listeners.clear();
        self.listener_indices.clear();
    }

    /// Registers active listeners for all incomplete criteria across all advancements.
    pub fn register_all_listeners(&mut self) {
        self.clear_listener_indices();
        for node in &ADVANCEMENT_TREE.nodes_vector {
            self.register_listeners(node.value);
        }
    }

    /// Registers listeners for any incomplete criteria of the given advancement.
    pub fn register_listeners(&mut self, advancement: &'static Advancement) {
        if !self.manager.enabled {
            return;
        }
        if let Some(progress) = self.progress.map.get(advancement) {
            if progress.is_done() {
                return;
            }
            for criterion_def in advancement.criteria_definitions {
                if !progress.is_criterion_done(criterion_def.name) {
                    self.listener_indices.register(
                        &mut self.active_listeners,
                        advancement,
                        criterion_def,
                    );
                }
            }
        } else {
            for criterion_def in advancement.criteria_definitions {
                self.listener_indices.register(
                    &mut self.active_listeners,
                    advancement,
                    criterion_def,
                );
            }
        }
    }

    /// Unregisters listeners for completed criteria or for a completed advancement.
    pub fn unregister_listeners(&mut self, advancement: &'static Advancement) {
        let Some(progress) = self.progress.map.get(advancement) else {
            return;
        };
        let adv_done = progress.is_done();
        for criterion_def in advancement.criteria_definitions {
            if adv_done || progress.is_criterion_done(criterion_def.name) {
                self.listener_indices.unregister(
                    &mut self.active_listeners,
                    criterion_def.trigger,
                    advancement,
                    criterion_def.name,
                );
            }
        }
    }

    /// Unregisters a single criterion listener for the given advancement.
    pub fn unregister_criterion_listener(
        &mut self,
        advancement: &'static Advancement,
        criterion: &str,
    ) {
        if let Some(criterion_def) = advancement.get_criterion(criterion) {
            self.listener_indices.unregister(
                &mut self.active_listeners,
                criterion_def.trigger,
                advancement,
                criterion_def.name,
            );
        }
    }

    pub(crate) fn match_inventory_changed(
        &mut self,
        held_item_ids: &[u16],
        inventory: &[predicate::IndexedInventoryItem<'_>],
        slots_full: usize,
        slots_empty: usize,
        slots_occupied: usize,
    ) -> Vec<(&'static Advancement, &'static str)> {
        let Some(listeners) = self.active_listeners.get(INVENTORY_CHANGED_TRIGGER) else {
            return Vec::new();
        };
        if listeners.is_empty() {
            return Vec::new();
        }
        let Some(slot_index) = self
            .listener_indices
            .positions
            .get(INVENTORY_CHANGED_TRIGGER)
        else {
            return Vec::new();
        };

        let generation = self
            .listener_indices
            .inventory
            .next_generation(slot_index.pos_by_slot.len());
        let mut matched = Vec::new();

        let eval_bucket =
            |bucket: &[u32],
             visited: &mut [u32],
             compiled_by_slot: &[Arc<predicate::CompiledInventoryPredicate>],
             matched: &mut Vec<(&'static Advancement, &'static str)>| {
                for &slot_id in bucket {
                    let slot_id = slot_id as usize;
                    let pos = slot_index.pos_by_slot[slot_id];
                    if pos == u32::MAX || visited[slot_id] == generation {
                        continue;
                    }
                    visited[slot_id] = generation;
                    let listener = &listeners[pos as usize];
                    if compiled_by_slot[slot_id].matches(
                        &listener.conditions,
                        held_item_ids,
                        inventory,
                        slots_full,
                        slots_empty,
                        slots_occupied,
                    ) {
                        matched.push((listener.advancement, listener.criterion));
                    }
                }
            };

        let index = &mut self.listener_indices.inventory;
        eval_bucket(
            &index.wildcards,
            &mut index.visited,
            &index.compiled_by_slot,
            &mut matched,
        );
        for &item_id in held_item_ids {
            if let Some(bucket) = index.by_item.get(&item_id) {
                eval_bucket(
                    bucket,
                    &mut index.visited,
                    &index.compiled_by_slot,
                    &mut matched,
                );
            }
        }
        matched
    }

    pub(crate) fn match_recipe_unlocked(
        &self,
        recipe_id: &str,
    ) -> Vec<(&'static Advancement, &'static str)> {
        let Some(listeners) = self.active_listeners.get(RECIPE_UNLOCKED_TRIGGER) else {
            return Vec::new();
        };
        if listeners.is_empty() {
            return Vec::new();
        }
        let Some(slot_index) = self.listener_indices.positions.get(RECIPE_UNLOCKED_TRIGGER) else {
            return Vec::new();
        };

        let mut matched = Vec::new();
        let clean_recipe = recipe_id.strip_prefix("minecraft:").unwrap_or(recipe_id);

        let eval_bucket =
            |bucket: &[u32], matched: &mut Vec<(&'static Advancement, &'static str)>| {
                for &slot_id in bucket {
                    let pos = slot_index.pos_by_slot[slot_id as usize];
                    if pos == u32::MAX {
                        continue;
                    }
                    let listener = &listeners[pos as usize];
                    let ok = match listener.conditions.as_ref() {
                        predicate::CriterionConditions::RecipeUnlocked(pred) => {
                            pred.matches(recipe_id)
                        }
                        predicate::CriterionConditions::Custom { .. } => true,
                        _ => false,
                    };
                    if ok {
                        matched.push((listener.advancement, listener.criterion));
                    }
                }
            };

        let index = &self.listener_indices.recipe_unlocked;
        eval_bucket(&index.wildcards, &mut matched);
        if let Some(bucket) = index.by_recipe.get(clean_recipe) {
            eval_bucket(bucket, &mut matched);
        }
        matched
    }

    /// Returns whether advancement saving is enabled for this player.
    #[must_use]
    #[inline]
    pub fn is_save_enabled(&self) -> bool {
        self.manager.save_enabled
    }

    ///reload the advancements from the file
    pub fn reload(&mut self) -> Result<(), AdvancementDataError> {
        self.clear_listener_indices();
        self.progress.clear();
        self.visible.clear();
        self.roots_to_update.clear();
        self.progress_changed.clear();
        self.is_first_packet = true;
        self.last_selected_tab = None;
        self.load()
    }

    pub(crate) fn serialize_for_save(&self) -> Result<Option<String>, AdvancementDataError> {
        if !self.is_save_enabled() || self.load_failed {
            return Ok(None);
        }
        let mut records = self.unloaded_progress.clone();
        for (&advancement, progress) in &self.progress.map {
            if !progress.has_progress() && !records.contains_key(&advancement.id) {
                continue;
            }
            let entry = records.entry(advancement.id.clone()).or_default();
            entry
                .criteria
                .extend(progress.criteria.iter().filter_map(|(name, criterion)| {
                    criterion.0.map(|date| (name.clone(), disk::Date(date)))
                }));
            entry.done = progress.is_done();
        }
        disk::encode(records).map(Some)
    }

    /// Saves the player's advancement progress to disk as JSON.
    pub async fn save(&self) -> Result<(), AdvancementDataError> {
        let Some(json) = self.serialize_for_save()? else {
            return Ok(());
        };
        let Some(parent) = self.path.parent() else {
            return Ok(());
        };
        if let Err(e) = tokio::fs::create_dir_all(parent).await {
            error!("Failed to create player advancement directory : {e}");
            return Err(AdvancementDataError::Io(e));
        }
        tokio::fs::write(&self.path, json)
            .await
            .map_err(AdvancementDataError::Io)?;
        Ok(())
    }

    /// Loads the player's advancement progress from disk.
    pub fn load(&mut self) -> Result<(), AdvancementDataError> {
        if !self.is_save_enabled() {
            self.register_all_listeners();
            return Ok(());
        }

        // Don't replace data we couldn't read or understand.
        self.load_failed = true;
        let json = match read(&self.path) {
            Ok(json) => json,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.load_failed = false;
                self.unloaded_progress.clear();
                self.register_all_listeners();
                return Ok(());
            }
            Err(error) => return Err(AdvancementDataError::Io(error)),
        };

        let loaded_data = disk::decode(&json)?;
        self.load_failed = false;

        self.progress.clear();
        self.unloaded_progress.clear();
        for (id, mut record) in loaded_data {
            if let Some(advancement) = Advancement::from_minecraft_name(&id.to_string()) {
                let mut progress = AdvancementProgress::default();
                progress.update(AdvancementRequirement::from_const(advancement.requirements));
                record.criteria.retain(|name, date| {
                    if let Some(criterion) = progress.criteria.get_mut(name) {
                        criterion.0 = Some(date.0);
                        false
                    } else {
                        true
                    }
                });
                if !record.criteria.is_empty() {
                    self.unloaded_progress.insert(id, record);
                }
                self.progress.insert(advancement, progress);
                self.progress_changed.insert(advancement);
                self.mark_for_visibility_update(advancement);
            } else {
                self.unloaded_progress.insert(id, record);
            }
        }
        self.register_all_listeners();
        Ok(())
    }

    fn mark_for_visibility_update(&mut self, advancement: &'static Advancement) {
        let node = ADVANCEMENT_TREE.get_node_from_id(&advancement.id);
        if let Some(node) = node {
            self.roots_to_update.insert(node.root());
        }
    }

    fn update_tree_visibility(
        &mut self,
        root: &AdvancementNode,
        added: &mut Vec<&'static Advancement>,
        removed: &mut Vec<Identifier>,
    ) {
        visibility_evaluator::evaluate_visibility(
            root,
            self,
            &mut |player_advancement, node| {
                player_advancement
                    .progress
                    .get_mut_or_start_progress(node.value)
                    .is_done()
            },
            &mut move |player_advancement, node, should_be_visible| {
                let advancement = node.value;
                if should_be_visible {
                    if player_advancement.visible.insert(advancement) {
                        added.push(advancement);
                        if player_advancement.progress.map.contains_key(advancement) {
                            player_advancement.progress_changed.insert(advancement);
                        }
                    }
                } else if player_advancement.visible.remove(advancement) {
                    removed.push(advancement.id.clone());
                }
            },
        );
    }

    /// Flushes any pending advancement state down to the client.
    pub fn flush_dirty(&mut self, player: &Player, show_advancement: bool) {
        if !self.manager.enabled {
            return;
        }
        if self.is_first_packet
            || !self.roots_to_update.is_empty()
            || !self.progress_changed.is_empty()
        {
            let mut progress: HashMap<Identifier, &AdvancementProgress> = HashMap::new();
            let mut added: Vec<&Advancement> = Vec::new();
            let mut removed: Vec<Identifier> = Vec::new();
            for root in self.roots_to_update.clone() {
                self.update_tree_visibility(root, &mut added, &mut removed);
            }
            self.roots_to_update.clear();
            for advancement in &self.progress_changed {
                if self.visible.contains(advancement) {
                    progress.insert(advancement.id.clone(), &self.progress.map[advancement]);
                }
            }
            self.progress_changed.clear();
            if !progress.is_empty() || !added.is_empty() || !removed.is_empty() {
                let parsed_progress: Vec<AdvancementProgressData> = progress
                    .into_iter()
                    .map(|(key, val)| AdvancementProgressData {
                        id: key,
                        progress: val
                            .criteria
                            .iter()
                            .map(|(key, val)| Criteria {
                                criterion_id: key.clone(),
                                achieve_date: val.0.map(|time| {
                                    time.duration_since(UNIX_EPOCH)
                                        .map_or(0, |d| d.as_millis() as i64)
                                }),
                            })
                            .collect(),
                    })
                    .collect();
                player.try_send_client_packet(&CUpdateAdvancements::new(
                    self.is_first_packet,
                    added,
                    parsed_progress,
                    removed,
                    show_advancement,
                ));
            }
        }
        self.is_first_packet = false;
    }

    /// Grants the rewards (like experience) associated with completing an advancement.
    pub fn grant_reward(player: &Arc<Player>, reward: &'static AdvancementReward) {
        player.add_experience_points(reward.experience);
    }

    /// Records a criterion award while the player's advancement state is locked.
    ///
    /// Call [`Self::finish_award`] after releasing the lock so completion events and rewards can
    /// safely re-enter advancement APIs.
    pub fn award(
        &mut self,
        advancement: &'static Advancement,
        criterion: &str,
    ) -> AdvancementAward {
        let mut result = AdvancementAward::default();
        if !self.manager.enabled {
            return result;
        }
        let (granted, now_done) = {
            let progress = self.progress.get_mut_or_start_progress(advancement);
            let was_done = progress.is_done();
            let granted = progress.grant_progress(criterion);
            let now_done = !was_done && progress.is_done();
            (granted, now_done)
        };

        if granted {
            self.unregister_criterion_listener(advancement, criterion);
            result.awarded = true;
            self.progress_changed.insert(advancement);
            if now_done {
                result.completed = true;
                self.unregister_listeners(advancement);
            }
        }
        if now_done {
            self.mark_for_visibility_update(advancement);
        }
        result
    }

    /// Runs the callback-producing side effects of a completed award.
    ///
    /// This must only be called after releasing the player's advancement lock.
    pub fn finish_award(
        player: &Arc<Player>,
        advancement: &'static Advancement,
        result: AdvancementAward,
    ) {
        if !result.completed {
            return;
        }

        if let Some(server) = player.world().server.upgrade() {
            let event =
                crate::plugin::api::events::player::player_advancement_done::PlayerAdvancementDoneEvent::new(
                    player.clone(),
                    advancement.id.to_string(),
                );
            server.plugin_manager.fire_blocking(&server, event);
        }
        Self::grant_reward(player, advancement.reward);
        if let Some(display) = advancement.display
            && display.announce_to_chat
            && player
                .world()
                .level_info
                .load()
                .game_rules
                .show_advancement_messages
        {
            let player_name = player.get_display_name();
            let je_component = TextComponent::translate(
                display.frame_type.get_translation(),
                [player_name.clone(), advancement.name()],
            );
            let je_packet = CSystemChatMessage::new(&je_component, false);

            let be_packet = SText::translation(
                translation::bedrock::CHAT_TYPE_ACHIEVEMENT.to_string(),
                vec![
                    player_name.0.to_bedrock_string(),
                    format!("{}§r", advancement.name().0.to_bedrock_legacy(Locale::EnUs)),
                ],
            );

            player.world().broadcast_editioned(&je_packet, &be_packet);
        }
    }

    /// Revokes a previously awarded advancement, clearing its progress state.
    pub fn revoke(&mut self, advancement: &'static Advancement, criterion: &str) -> bool {
        let mut result = false;
        let (revoked, became_incomplete) = {
            let progress = self.progress.get_mut_or_start_progress(advancement);
            let was_done = progress.is_done();
            let revoked = progress.revoke_progress(criterion);
            let became_incomplete = was_done && !progress.is_done();
            (revoked, became_incomplete)
        };

        if revoked {
            self.register_listeners(advancement);
            self.progress_changed.insert(advancement);
            result = true;
        }

        if became_incomplete {
            self.mark_for_visibility_update(advancement);
        }
        result
    }

    /// set the selected advancement tab of the player
    pub fn set_selected_tab(&mut self, advancement: Option<&'static Advancement>) {
        let old = self.last_selected_tab;
        if let Some(value) = advancement
            && value.is_root()
            && value.display.is_some()
        {
            self.last_selected_tab = advancement;
        } else {
            self.last_selected_tab = None;
        }
        if old != self.last_selected_tab
            && let Some(player) = self.player.upgrade()
        {
            let tab_id = self.last_selected_tab.map(|adv| adv.id.clone());
            player.try_send_client_packet(&CSelectAdvancementsTab::new(tab_id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::advancement_data::AdvancementManager;
    use pumpkin_data::Advancement;
    use tempfile::tempdir;

    #[test]
    fn advancement_progress() {
        let mut criteria = HashMap::new();
        criteria.insert(Arc::from("testCriteria"), CriterionProgress::default());
        criteria.insert(Arc::from("testCriteria2"), CriterionProgress::default());
        let requirements = AdvancementRequirement {
            requirements: vec![
                vec![Arc::from("testCriteria")],
                vec![Arc::from("testCriteria2")],
            ],
        };
        let mut progress = AdvancementProgress {
            criteria,
            requirements,
        };
        assert!(!progress.is_done());
        assert!(!progress.has_progress());
        progress.grant_progress("testCriteria");
        assert!(!progress.is_done());
        assert!(progress.has_progress());
        progress.grant_progress("testCriteria2");
        assert!(progress.is_done());
        assert!(progress.has_progress());
    }

    #[test]
    fn new_player_advancement() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let pa = PlayerAdvancement::new(manager, id);
        assert!(pa.is_save_enabled());
        assert!(pa.is_first_packet);
        assert!(pa.roots_to_update.is_empty());
        assert!(pa.progress.is_empty());
    }

    #[test]
    fn get_or_start_progress() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        let adv = Advancement::STORY_ROOT;
        let progress = pa.progress.get_mut_or_start_progress(adv);
        assert!(
            !progress.is_done(),
            "New progress should not be marked done by default"
        );
    }

    #[tokio::test]
    async fn disabled_advancements_preserve_saved_progress_and_reject_awards() {
        let temp_dir = tempdir().unwrap();
        let id = Uuid::new_v4();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let mut enabled = PlayerAdvancement::new(manager, id);
        let advancement = Advancement::STORY_ROOT;
        assert!(enabled.award(advancement, "crafting_table").completed);
        enabled.save().await.unwrap();
        let saved = std::fs::read(&enabled.path).unwrap();

        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), false, true));
        let mut disabled = PlayerAdvancement::new(manager, id);
        disabled.load().unwrap();
        disabled.register_listeners(advancement);
        assert!(disabled.active_listeners.is_empty());
        assert!(disabled.progress.is_empty());
        assert!(!disabled.award(advancement, "crafting_table").awarded);
        assert!(disabled.progress.is_empty());
        disabled.save().await.unwrap();
        assert_eq!(std::fs::read(&disabled.path).unwrap(), saved);
    }

    #[test]
    fn revoke_advancement() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        let adv = Advancement::STORY_ROOT;
        {
            let progress_mut = pa.progress.get_mut_or_start_progress(adv);
            progress_mut.grant_progress("crafting_table");
        };
        assert!(pa.progress.get_mut_or_start_progress(adv).is_done());
        pa.revoke(adv, "crafting_table");
        assert!(!pa.progress.get_mut_or_start_progress(adv).is_done());
    }

    #[tokio::test]
    async fn save_advancement_progress() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        // Add some advancement progress
        let adv = Advancement::STORY_ROOT;
        {
            let progress_mut = pa.progress.get_mut_or_start_progress(adv);
            progress_mut.grant_progress("crafting_table");
        };

        // Save should succeed
        assert!(pa.save().await.is_ok(), "Save should succeed");

        // File should exist
        assert!(pa.path.exists(), "Saved file should exist");

        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&pa.path).unwrap()).unwrap();
        assert_eq!(
            file["DataVersion"],
            pumpkin_data::game_version::WORLD_VERSION
        );
        let progress = &file["minecraft:story/root"];
        assert_eq!(progress["done"], true);
        assert!(progress["criteria"]["crafting_table"].is_string());
    }

    #[tokio::test]
    async fn failed_load_preserves_advancement_file() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());
        let unreadable = format!(
            r#"{{
  "minecraft:adventure/adventuring_time": {{
    "criteria": {{"minecraft:taiga": "not a timestamp"}},
    "done": false
  }},
  "DataVersion": {}
}}"#,
            pumpkin_data::game_version::WORLD_VERSION
        );
        std::fs::write(&pa.path, &unreadable).unwrap();

        assert!(matches!(pa.load(), Err(AdvancementDataError::Json(_))));
        assert!(pa.award(Advancement::STORY_ROOT, "crafting_table").awarded);
        pa.save().await.unwrap();

        assert_eq!(std::fs::read(&pa.path).unwrap(), unreadable.as_bytes());

        std::fs::write(&pa.path, b"{}").unwrap();
        pa.reload().unwrap();
        assert!(pa.award(Advancement::STORY_ROOT, "crafting_table").awarded);
        pa.save().await.unwrap();

        pa.reload().unwrap();
        assert!(
            pa.progress
                .map
                .get(Advancement::STORY_ROOT)
                .is_some_and(AdvancementProgress::is_done)
        );
    }

    #[tokio::test]
    async fn vanilla_advancements_round_trip_with_unloaded_progress() {
        let dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());
        std::fs::write(
            &pa.path,
            format!(
                r#"{{
          "minecraft:adventure/adventuring_time": {{
            "criteria": {{"minecraft:taiga": "2026-12-16 02:05:20 +0100", "pack:extra": "2026-12-16 01:05:20 +0000"}},
            "done": true
          }},
          "pack:custom": {{"criteria": {{"criterion": "2026-12-16 03:05:20 +0200"}}, "done": true}},
          "DataVersion": {}
        }}"#,
                pumpkin_data::game_version::WORLD_VERSION
            ),
        )
        .unwrap();

        let adv = Advancement::ADVENTURE_ADVENTURING_TIME;
        pa.load().unwrap();
        let progress = &pa.progress.map[adv];
        assert!(progress.is_criterion_done("minecraft:taiga"));
        assert!(!progress.is_done());
        pa.revoke(adv, "minecraft:taiga");
        assert!(
            pa.award(Advancement::STORY_ROOT, "crafting_table")
                .awarded()
        );
        pa.save().await.unwrap();

        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&pa.path).unwrap()).unwrap();
        let partial = &json["minecraft:adventure/adventuring_time"];
        assert_eq!(
            partial["criteria"],
            serde_json::json!({"pack:extra": "2026-12-16 01:05:20 +0000"})
        );
        assert_eq!(partial["done"], false);
        assert_eq!(
            json["pack:custom"]["criteria"]["criterion"],
            "2026-12-16 01:05:20 +0000"
        );
        assert_eq!(json["pack:custom"]["done"], true);
        pa.reload().unwrap();
        assert!(pa.progress.map[Advancement::STORY_ROOT].is_done());
        assert!(!pa.progress.map[adv].is_criterion_done("minecraft:taiga"));
    }

    #[tokio::test]
    async fn legacy_advancement_file_is_migrated_to_vanilla_format() {
        let dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());
        std::fs::write(&pa.path, br#"{
          "minecraft:story/root": {"crafting_table": {"secs_since_epoch": 4, "nanos_since_epoch": 500000000}}
        }"#).unwrap();
        pa.load().unwrap();
        assert!(pa.progress.map[Advancement::STORY_ROOT].is_done());
        pa.save().await.unwrap();

        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&pa.path).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "DataVersion": pumpkin_data::game_version::WORLD_VERSION,
                "minecraft:story/root": {
                    "criteria": {"crafting_table": "1970-01-01 00:00:04 +0000"},
                    "done": true
                }
            })
        );
    }

    #[tokio::test]
    async fn save_disabled() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, false));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        // Add some advancement progress
        let adv = Advancement::STORY_ROOT;
        {
            let progress_mut = pa.progress.get_mut_or_start_progress(adv);
            progress_mut.grant_progress("crafting_table");
        };

        // Save should return Ok but not actually save
        assert!(
            pa.save().await.is_ok(),
            "Save with disabled saving should return Ok"
        );
        assert!(
            !pa.path.exists(),
            "File should not be created when saving is disabled"
        );
    }

    #[tokio::test]
    async fn load_nonexistent_file() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        // Load from nonexistent file should return Ok (not error)
        assert!(
            pa.load().is_ok(),
            "Loading from nonexistent file should return Ok"
        );
        assert!(pa.progress.is_empty(), "Advancements should remain empty");
    }

    #[tokio::test]
    async fn load_advancement_progress() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));

        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        // Create a JSON file with advancement data
        let adv = Advancement::STORY_ROOT;
        let mut progress = AdvancementProgress::default();
        progress.update(AdvancementRequirement::from_const(adv.requirements));
        progress.grant_progress("crafting_table");
        let data = serde_json::json!({ adv.id.to_string():progress });
        std::fs::write(&pa.path, data.to_string()).unwrap();

        // Load the file
        assert!(pa.load().is_ok(), "Load should succeed");

        // Verify the advancement was loaded
        let loaded_progress = pa.progress.get_mut_or_start_progress(adv);
        assert!(
            loaded_progress.is_done(),
            "Loaded advancement should be marked complete"
        );
    }

    #[tokio::test]
    async fn save_load_roundtrip() {
        let temp_dir = tempdir().unwrap();

        // Create and save advancements
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager.clone(), id);

        let adv = Advancement::STORY_ROOT;
        {
            let progress_mut = pa.progress.get_mut_or_start_progress(adv);
            progress_mut.grant_progress("crafting_table");
        };

        assert!(pa.save().await.is_ok(), "Save should succeed");

        // Load the saved advancements into a new instance
        let mut pa_loaded = PlayerAdvancement::new(manager, id);
        assert!(pa_loaded.load().is_ok(), "Load should succeed");

        // Verify the loaded data matches the saved data
        let loaded_progress = pa_loaded.progress.get_mut_or_start_progress(adv);
        assert!(
            loaded_progress.is_done(),
            "Loaded progress should match saved progress"
        );
        assert_eq!(
            pa_loaded.progress.len(),
            pa.progress.len(),
            "Loaded advancements count should match"
        );
    }

    #[tokio::test]
    async fn load_invalid_advancement_id() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));

        // Create a JSON file with invalid advancement ID
        let mut criteria = HashMap::new();
        criteria.insert(Arc::from("testCriteria"), CriterionProgress::default());
        let requirements = AdvancementRequirement {
            requirements: vec![vec![Arc::from("testCriteria")]],
        };
        let progress = AdvancementProgress {
            criteria,
            requirements,
        };
        let data = serde_json::json!({
            "invalid_advancement_id_12345": progress
        });
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        std::fs::write(&pa.path, data.to_string()).unwrap();

        // Load should still succeed but skip the invalid entry

        assert!(
            pa.load().is_ok(),
            "Load should succeed even with invalid IDs"
        );
        assert!(
            pa.progress.is_empty(),
            "Invalid advancements should be skipped"
        );
    }

    #[tokio::test]
    async fn save_multiple_advancements() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        // Add multiple advancements
        let adv1 = Advancement::STORY_ROOT;
        let adv2 = Advancement::NETHER_ROOT;

        {
            let progress_mut1 = pa.progress.get_mut_or_start_progress(adv1);
            progress_mut1.grant_progress("crafting_table");
        };
        {
            let progress_mut2 = pa.progress.get_mut_or_start_progress(adv2);
            progress_mut2.grant_progress("entered_nether");
        };

        assert!(pa.save().await.is_ok(), "Save should succeed");

        // Verify both were saved
        let content = std::fs::read_to_string(&pa.path).unwrap();
        let saved_data = disk::decode(content.as_bytes()).unwrap();
        assert_eq!(saved_data.len(), 2, "Should have saved both advancements");
    }

    #[tokio::test]
    async fn ignore_loading() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, false));

        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        // Create a JSON file with advancement data
        let adv = Advancement::STORY_ROOT;
        let data = serde_json::json!({ adv.id.to_string(): { "complete": true } });
        std::fs::write(&pa.path, data.to_string()).unwrap();

        //try load the file
        assert!(pa.load().is_ok(), "Load should succeed");

        // Verify that the advancement was not loaded
        assert!(
            pa.progress.is_empty(),
            "The advancement shouldn't have been loaded"
        );
    }

    #[test]
    fn active_listeners_lifecycle() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        assert!(!pa.active_listeners.is_empty());
        assert!(
            pa.active_listeners
                .contains_key("minecraft:inventory_changed")
        );

        // Awarding unregisters listener
        let _ = pa.award(Advancement::STORY_ROOT, "crafting_table");
        let listeners = pa
            .active_listeners
            .get("minecraft:inventory_changed")
            .unwrap();
        let still_has_crafting_table = listeners
            .iter()
            .any(|l| l.advancement == Advancement::STORY_ROOT && l.criterion == "crafting_table");
        assert!(!still_has_crafting_table);

        // Revoking re-registers listener
        pa.revoke(Advancement::STORY_ROOT, "crafting_table");
        let listeners = pa
            .active_listeners
            .get("minecraft:inventory_changed")
            .unwrap();
        let has_crafting_table_again = listeners
            .iter()
            .any(|l| l.advancement == Advancement::STORY_ROOT && l.criterion == "crafting_table");
        assert!(has_crafting_table_again);
    }

    fn assert_inventory_parity(
        pa: &mut PlayerAdvancement,
        items: &[(&pumpkin_data::item::Item, u32)],
    ) {
        let mut held_ids = Vec::new();
        let mut indexed = Vec::new();
        let mut raw = Vec::new();
        let mut slots_full = 0usize;
        for &(item, count) in items {
            if !held_ids.contains(&item.id) {
                held_ids.push(item.id);
            }
            if count >= 64 {
                slots_full += 1;
            }
            indexed.push(predicate::IndexedInventoryItem {
                item_id: item.id,
                key: item.registry_key,
                count,
                enchantments: &[],
            });
            raw.push((item.registry_key, count, &[][..]));
        }
        let slots_occupied = items.len();
        let slots_empty = 36usize.saturating_sub(slots_occupied);

        let mut expected: Vec<_> = pa
            .active_listeners
            .get(INVENTORY_CHANGED_TRIGGER)
            .unwrap()
            .iter()
            .filter(|l| match l.conditions.as_ref() {
                predicate::CriterionConditions::InventoryChanged(p) => {
                    p.matches(&raw, slots_full, slots_empty, slots_occupied)
                }
                predicate::CriterionConditions::Custom { .. } => true,
                _ => false,
            })
            .map(|l| (l.advancement.id.to_string(), l.criterion))
            .collect();
        expected.sort();

        let mut actual: Vec<_> = pa
            .match_inventory_changed(&held_ids, &indexed, slots_full, slots_empty, slots_occupied)
            .into_iter()
            .map(|(adv, crit)| (adv.id.to_string(), crit))
            .collect();
        let actual_len = actual.len();
        actual.sort();
        actual.dedup();
        assert_eq!(actual.len(), actual_len, "duplicate inventory matches");
        assert_eq!(actual, expected);
    }

    #[test]
    fn indexed_inventory_matching_matches_linear_scan() {
        use pumpkin_data::item::Item;

        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let mut pa = PlayerAdvancement::new(manager, Uuid::new_v4());

        assert_inventory_parity(&mut pa, &[]);
        assert_inventory_parity(&mut pa, &[(&Item::COBBLESTONE, 1)]);
        assert_inventory_parity(
            &mut pa,
            &[
                (&Item::OAK_LOG, 1),
                (&Item::OAK_PLANKS, 4),
                (&Item::SPRUCE_PLANKS, 4),
            ],
        );
        assert_inventory_parity(
            &mut pa,
            &[
                (&Item::DIAMOND, 64),
                (&Item::IRON_INGOT, 12),
                (&Item::CRAFTING_TABLE, 1),
                (&Item::WHITE_WOOL, 3),
                (&Item::BLACKSTONE, 16),
                (&Item::GOLD_INGOT, 5),
                (&Item::WHEAT, 20),
                (&Item::STICK, 32),
            ],
        );

        let matched = pa.match_inventory_changed(
            &[Item::COBBLESTONE.id],
            &[predicate::IndexedInventoryItem {
                item_id: Item::COBBLESTONE.id,
                key: Item::COBBLESTONE.registry_key,
                count: 1,
                enchantments: &[],
            }],
            0,
            35,
            1,
        );
        assert!(!matched.is_empty());
        let initial_slots = pa
            .listener_indices
            .positions
            .get(INVENTORY_CHANGED_TRIGGER)
            .unwrap()
            .pos_by_slot
            .len();
        for (adv, crit) in &matched {
            let _ = pa.award(adv, crit);
        }
        assert_inventory_parity(&mut pa, &[(&Item::COBBLESTONE, 1)]);

        for (adv, crit) in &matched {
            let _ = pa.revoke(adv, crit);
        }
        assert_eq!(
            pa.listener_indices
                .positions
                .get(INVENTORY_CHANGED_TRIGGER)
                .unwrap()
                .pos_by_slot
                .len(),
            initial_slots,
            "re-registering revoked criteria must reuse existing slot ids"
        );
        assert_inventory_parity(&mut pa, &[(&Item::COBBLESTONE, 1)]);
    }

    #[test]
    fn indexed_recipe_matching_matches_linear_scan() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true));
        let pa = PlayerAdvancement::new(manager, Uuid::new_v4());

        for recipe in [
            "minecraft:oak_planks",
            "oak_planks",
            "minecraft:stick",
            "minecraft:nonexistent_recipe",
        ] {
            let mut expected: Vec<_> = pa
                .active_listeners
                .get(RECIPE_UNLOCKED_TRIGGER)
                .unwrap()
                .iter()
                .filter(|l| match l.conditions.as_ref() {
                    predicate::CriterionConditions::RecipeUnlocked(p) => p.matches(recipe),
                    predicate::CriterionConditions::Custom { .. } => true,
                    _ => false,
                })
                .map(|l| (l.advancement.id.to_string(), l.criterion))
                .collect();
            expected.sort();

            let mut actual: Vec<_> = pa
                .match_recipe_unlocked(recipe)
                .into_iter()
                .map(|(adv, crit)| (adv.id.to_string(), crit))
                .collect();
            actual.sort();
            assert_eq!(actual, expected, "recipe mismatch for {recipe}");
        }
    }
}
