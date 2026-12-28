mod disk;
pub mod predicate;
mod rewards;
pub mod trigger;
mod visibility_evaluator;

use crate::data::advancement_data::AdvancementManager;
use crate::data::datapack::resource_snapshot::ResourceSnapshot as AdvancementDefinitions;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use indexmap::IndexMap;
use pumpkin_data::advancement_data::{
    AdvancementProgressData, AdvancementRequirement, AdvancementReward, Criteria,
};
use pumpkin_data::advancement_definition::{AdvancementDefinition, AdvancementReference};
use pumpkin_data::game_version::WORLD_VERSION;
use pumpkin_data::{Advancement, translation};
use pumpkin_protocol::bedrock::server::text::SText;
use pumpkin_protocol::java::client::play::{
    CSelectAdvancementsTab, CSystemChatMessage, CUpdateAdvancements,
};
use pumpkin_util::identifier::Identifier;
use pumpkin_util::text::TextComponent;
use pumpkin_util::translation::Locale;
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::to_string_pretty;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::{error, warn};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
pub struct CriterionProgress(pub Option<SystemTime>);

impl CriterionProgress {
    pub fn grant(&mut self) {
        if self.0.is_none() {
            self.0 = Some(SystemTime::now());
        }
    }

    pub const fn revoke(&mut self) {
        self.0 = None;
    }

    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.0.is_some()
    }
}

fn timestamp_nanos(time: SystemTime) -> i128 {
    let nanos = |duration: std::time::Duration| {
        i128::from(duration.as_secs()) * 1_000_000_000 + i128::from(duration.subsec_nanos())
    };
    time.duration_since(UNIX_EPOCH)
        .map_or_else(|error| -nanos(error.duration()), nanos)
}

/// Represents a player's progress for a given advancement.
#[derive(Debug, Clone, Default)]
pub struct AdvancementProgress {
    /// Completion state and timestamp for each criterion.
    pub criteria: HashMap<Arc<str>, CriterionProgress>,
    /// The requirements that determine whether the advancement is complete.
    pub requirements: AdvancementRequirement,
}

impl AdvancementProgress {
    /// Returns `true` if the advancement is done.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.requirements.test(|s| self.is_criterion_done(s))
    }

    /// Counts completed requirement groups, rather than individual criteria.
    #[must_use]
    pub fn completed_requirement_count(&self) -> usize {
        self.requirements.count(|name| self.is_criterion_done(name))
    }

    /// Returns the fraction of requirement groups completed.
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "Vanilla computes progress using float group counts"
    )]
    pub fn get_percent(&self) -> f32 {
        if self.criteria.is_empty() || self.requirements.requirements.is_empty() {
            0.0
        } else {
            self.completed_requirement_count() as f32 / self.requirements.requirements.len() as f32
        }
    }

    #[must_use]
    pub fn get_criterion(&self, criterion: &str) -> Option<&CriterionProgress> {
        self.criteria.get(criterion)
    }

    /// Returns `true` if the named criterion has been completed.
    #[must_use]
    pub fn is_criterion_done(&self, criterion: &str) -> bool {
        self.criteria
            .get(criterion)
            .is_some_and(CriterionProgress::is_done)
    }

    /// Returns `true` if the named criterion exists and has not been completed.
    #[must_use]
    pub fn is_criterion_incomplete(&self, criterion: &str) -> bool {
        self.criteria
            .get(criterion)
            .is_some_and(|progress| !progress.is_done())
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
        let format = time::macros::format_description!(
            "[year]-[month]-[day] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute]"
        );
        let mut criteria = HashMap::new();
        for (name, progress) in &self.criteria {
            if let Some(obtained) = progress.0 {
                let date =
                    time::OffsetDateTime::from_unix_timestamp_nanos(timestamp_nanos(obtained))
                        .map_err(serde::ser::Error::custom)?;
                criteria.insert(
                    name,
                    date.format(format).map_err(serde::ser::Error::custom)?,
                );
            }
        }
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("criteria", &criteria)?;
        map.serialize_entry("done", &self.is_done())?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for AdvancementProgress {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct VanillaProgress {
            criteria: HashMap<Arc<str>, String>,
            #[serde(default, rename = "done")]
            _done: Option<bool>,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum SavedProgress {
            Legacy(HashMap<Arc<str>, CriterionProgress>),
            Vanilla(VanillaProgress),
        }
        let criteria = match SavedProgress::deserialize(deserializer)? {
            SavedProgress::Vanilla(VanillaProgress { criteria, .. }) => {
                let format = time::macros::format_description!(
                    "[year]-[month]-[day] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute]"
                );
                criteria
                    .into_iter()
                    .map(|(name, obtained)| {
                        let date = time::OffsetDateTime::parse(&obtained, format)
                            .map_err(serde::de::Error::custom)?;
                        Ok((name, CriterionProgress(Some(SystemTime::from(date)))))
                    })
                    .collect::<Result<HashMap<_, _>, D::Error>>()?
            }
            SavedProgress::Legacy(criteria) => {
                for obtained in criteria.values().filter_map(|progress| progress.0) {
                    time::OffsetDateTime::from_unix_timestamp_nanos(timestamp_nanos(obtained))
                        .map_err(serde::de::Error::custom)?;
                }
                criteria
            }
        };
        Ok(Self {
            criteria,
            requirements: AdvancementRequirement::default(),
        })
    }
}

#[derive(Clone, Default)]
pub struct AdvancementProgressMap {
    pub map: IndexMap<Identifier, AdvancementProgress>,
}

struct SavedAdvancements {
    data_version: Option<i32>,
    progress: HashMap<String, AdvancementProgress>,
}

impl<'de> Deserialize<'de> for SavedAdvancements {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut records = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let data_version = records
            .remove("DataVersion")
            .filter(|value| !value.is_null())
            .map(serde_json::from_value)
            .transpose()
            .map_err(serde::de::Error::custom)?;
        let progress = records
            .into_iter()
            .map(|(id, mut record)| {
                if data_version.is_some()
                    && let Some(object) = record.as_object_mut()
                    && !object.contains_key("criteria")
                {
                    object.insert("criteria".to_owned(), serde_json::json!({}));
                }
                serde_json::from_value(record)
                    .map(|progress| (id, progress))
                    .map_err(serde::de::Error::custom)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            data_version,
            progress,
        })
    }
}

fn merge_saved_record(
    records: &mut HashMap<String, disk::Progress>,
    id: String,
    record: disk::Progress,
) {
    let canonical = Identifier::parse(&id).map_or(id, |parsed| parsed.to_string());
    match records.entry(canonical) {
        std::collections::hash_map::Entry::Occupied(mut entry) => {
            entry.get_mut().criteria.extend(record.criteria);
            entry.get_mut().done |= record.done;
        }
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(record);
        }
    }
}

impl AdvancementProgressMap {
    pub fn get_mut_or_start_progress<T: AdvancementReference + ?Sized>(
        &mut self,
        advancement: &T,
    ) -> &mut AdvancementProgress {
        self.map
            .entry(advancement.identifier().clone())
            .or_insert_with(|| {
                let mut progress = AdvancementProgress::default();
                progress.update(advancement.requirement());
                progress
            })
    }
    pub fn clear(&mut self) {
        self.map.clear();
    }
    pub fn insert<T: AdvancementReference + ?Sized>(
        &mut self,
        advancement: &T,
        progress: AdvancementProgress,
    ) {
        self.map.insert(advancement.identifier().clone(), progress);
    }
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// An active listener for an incomplete advancement criterion.
#[derive(Clone)]
pub struct ActiveCriterionListener {
    pub advancement: Arc<AdvancementDefinition>,
    pub criterion: Arc<str>,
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

/// Manages a player's collection of advancements.
///
/// This handles saving, loading, and tracking the state of granted / revoked advancements.
pub struct PlayerAdvancement {
    load_failed: bool,
    unloaded_progress: HashMap<String, disk::Progress>,
    pub progress: AdvancementProgressMap,
    pub is_first_packet: bool,
    pub roots_to_update: HashSet<Identifier>,
    pub visible: HashSet<Identifier>,
    pub progress_changed: HashSet<Identifier>,
    pub manager: Arc<AdvancementManager>,
    pub definitions: Arc<AdvancementDefinitions>,
    pub path: PathBuf,
    pub last_selected_tab: Option<Identifier>,
    /// A weak reference to the player who owns these advancements.
    pub player: Weak<Player>,
    /// Active criteria listeners keyed by trigger identifier (e.g. `minecraft:inventory_changed`).
    pub active_listeners: HashMap<String, Arc<Vec<ActiveCriterionListener>>>,
}

/// The state changes produced by awarding an advancement criterion.
///
/// Completion side effects are deliberately deferred until after the caller releases the
/// player's advancement lock.
#[derive(Clone, Default)]
#[must_use]
pub struct AdvancementAward {
    awarded: bool,
    completed: bool,
    resources: Option<Arc<AdvancementDefinitions>>,
}

impl AdvancementAward {
    #[must_use]
    pub const fn awarded(&self) -> bool {
        self.awarded
    }

    #[must_use]
    pub const fn completed(&self) -> bool {
        self.completed
    }

    pub fn combine(self, other: Self) -> Self {
        Self {
            awarded: self.awarded || other.awarded,
            completed: self.completed || other.completed,
            resources: self.resources.or(other.resources),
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
            load_failed: false,
            unloaded_progress: HashMap::new(),
            progress: AdvancementProgressMap::default(),
            path: manager.advancement_path.join(format!("{uuid}.json")),
            definitions: manager.definitions.load_full(),
            manager,
            player: Weak::new(),
            is_first_packet: true,
            roots_to_update: HashSet::default(),
            visible: HashSet::default(),
            progress_changed: HashSet::default(),
            last_selected_tab: None,
            active_listeners: HashMap::default(),
        };
        pa.register_all_listeners();
        pa
    }

    /// Associates the `PlayerAdvancement` data with the given player.
    pub fn set_player(&mut self, player: &Arc<Player>) {
        self.player = Arc::downgrade(player);
    }

    pub fn register_all_listeners(&mut self) {
        self.active_listeners.clear();
        let definitions = self.definitions.clone();
        for definition in definitions.definitions.values() {
            self.register_listeners(definition);
        }
    }

    pub fn register_listeners(&mut self, advancement: &Arc<AdvancementDefinition>) {
        if !self.manager.enabled {
            return;
        }
        let progress = self.progress.map.get(&advancement.id);
        if progress.is_some_and(AdvancementProgress::is_done) {
            return;
        }
        for (name, criterion) in &advancement.criteria {
            if progress.is_some_and(|p| p.is_criterion_done(name)) {
                continue;
            }
            let trigger = criterion.trigger.to_string();
            let conditions = criterion.conditions().clone();
            let listeners = self.active_listeners.entry(trigger).or_default();
            Arc::make_mut(listeners).push(ActiveCriterionListener {
                advancement: advancement.clone(),
                criterion: name.clone(),
                conditions,
            });
        }
    }

    fn unregister_advancement_listeners(&mut self, advancement: &AdvancementDefinition) {
        for criterion in advancement.criteria.values() {
            if let Some(listeners) = self
                .active_listeners
                .get_mut(&criterion.trigger.to_string())
            {
                Arc::make_mut(listeners)
                    .retain(|listener| listener.advancement.id != advancement.id);
            }
        }
    }

    pub fn unregister_listeners(&mut self, advancement: &AdvancementDefinition) {
        let progress = self.progress.map.get(&advancement.id);
        let done = progress.is_some_and(AdvancementProgress::is_done);
        for listeners in self.active_listeners.values_mut() {
            Arc::make_mut(listeners).retain(|listener| {
                listener.advancement.id != advancement.id
                    || (!done
                        && !progress.is_some_and(|p| p.is_criterion_done(&listener.criterion)))
            });
        }
    }

    pub fn unregister_criterion_listener(
        &mut self,
        advancement: &AdvancementDefinition,
        criterion: &str,
    ) {
        if let Some(definition) = advancement.criteria.get(criterion)
            && let Some(listeners) = self
                .active_listeners
                .get_mut(&definition.trigger.to_string())
        {
            Arc::make_mut(listeners).retain(|listener| {
                listener.advancement.id != advancement.id
                    || listener.criterion.as_ref() != criterion
            });
        }
    }

    pub fn rebind(&mut self, definitions: Arc<AdvancementDefinitions>) {
        if let Err(error) = self.save() {
            error!("Couldn't save player advancements before reload: {error}");
        }
        // Reconcile live state even if saving failed; disk is not the reload source of truth.
        let records = self.saved_progress();
        self.definitions = definitions;
        self.apply_progress(records);
        self.visible.clear();
        self.roots_to_update = self.definitions.roots.iter().cloned().collect();
        self.progress_changed = self.progress.map.keys().cloned().collect();
        self.last_selected_tab = None;
        self.is_first_packet = true;
        self.register_all_listeners();
    }

    /// Returns whether advancement saving is enabled for this player.
    #[must_use]
    #[inline]
    pub fn is_save_enabled(&self) -> bool {
        self.manager.save_enabled
    }

    ///reload the advancements from the file
    pub fn reload(&mut self) -> Result<(), AdvancementDataError> {
        self.load()?;
        self.visible.clear();
        self.roots_to_update = self.definitions.roots.iter().cloned().collect();
        self.progress_changed = self.progress.map.keys().cloned().collect();
        self.is_first_packet = true;
        self.last_selected_tab = None;
        Ok(())
    }

    /// Saves the player's advancement progress to disk as JSON.
    pub(crate) fn save(&self) -> Result<(), AdvancementDataError> {
        if !self.is_save_enabled()
            || self.load_failed
            || self
                .player
                .upgrade()
                .is_some_and(|player| !player.client.should_persist_player_data())
        {
            return Ok(());
        }
        let json = to_string_pretty(self).map_err(AdvancementDataError::Json)?;
        let Some(parent) = self.path.parent() else {
            return Ok(());
        };
        std::fs::create_dir_all(parent).map_err(AdvancementDataError::Io)?;
        let temporary_path = self.path.with_extension(format!("{}.tmp", Uuid::new_v4()));
        let mut file =
            std::fs::File::create_new(&temporary_path).map_err(AdvancementDataError::Io)?;
        let written = file
            .write_all(json.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        let result = written.and_then(|()| std::fs::rename(&temporary_path, &self.path));
        if result.is_err()
            && let Err(error) = std::fs::remove_file(&temporary_path)
        {
            warn!(
                "Couldn't remove temporary advancement file {}: {error}",
                temporary_path.display()
            );
        }
        result.map_err(AdvancementDataError::Io)
    }

    /// Loads the player's advancement progress from disk.
    pub fn load(&mut self) -> Result<(), AdvancementDataError> {
        let result = self.load_progress();
        self.load_failed = result.is_err();
        self.register_all_listeners();
        result
    }

    fn load_progress(&mut self) -> Result<(), AdvancementDataError> {
        if !self.is_save_enabled() {
            return Ok(());
        }

        let json = match std::fs::read(&self.path) {
            Ok(json) => json,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.progress.clear();
                self.unloaded_progress.clear();
                return Ok(());
            }
            Err(error) => return Err(AdvancementDataError::Io(error)),
        };

        let saved: serde_json::Value =
            serde_json::from_slice(&json).map_err(AdvancementDataError::Json)?;
        let loaded_data: SavedAdvancements =
            serde_json::from_value(saved.clone()).map_err(AdvancementDataError::Json)?;

        if let Some(version) = loaded_data.data_version
            && version > WORLD_VERSION
        {
            return Err(AdvancementDataError::Version(version));
        }
        let mut records: HashMap<String, disk::Progress> = HashMap::new();
        for (id, progress) in loaded_data.progress {
            let done = saved[&id]
                .get("done")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            let criteria = progress
                .criteria
                .into_iter()
                .filter_map(|(name, progress)| progress.0.map(|date| (name, disk::Date(date))))
                .collect();
            merge_saved_record(&mut records, id, disk::Progress { criteria, done });
        }
        self.apply_progress(records);
        Ok(())
    }

    fn saved_progress(&self) -> HashMap<String, disk::Progress> {
        let mut records = HashMap::new();
        for (id, record) in &self.unloaded_progress {
            merge_saved_record(&mut records, id.clone(), record.clone());
        }
        for (id, progress) in &self.progress.map {
            if !progress.has_progress() && !records.contains_key(&id.to_string()) {
                continue;
            }
            let record = records.entry(id.to_string()).or_default();
            record
                .criteria
                .extend(progress.criteria.iter().filter_map(|(name, progress)| {
                    progress.0.map(|date| (name.clone(), disk::Date(date)))
                }));
            record.done = progress.is_done();
        }
        records
    }

    fn apply_progress(&mut self, records: HashMap<String, disk::Progress>) {
        self.progress.clear();
        self.unloaded_progress.clear();
        let mut canonical_records = HashMap::new();
        for (id, record) in records {
            merge_saved_record(&mut canonical_records, id, record);
        }
        for (id, mut record) in canonical_records {
            let advancement = Identifier::parse(&id)
                .ok()
                .and_then(|id| self.definitions.definitions.get(&id).cloned());
            if let Some(advancement) = advancement {
                let mut progress = AdvancementProgress::default();
                progress.update(advancement.requirements.clone());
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
                self.progress.insert(&advancement, progress);
                self.progress_changed.insert(advancement.id.clone());
                self.mark_for_visibility_update(&advancement);
            } else {
                self.unloaded_progress.insert(id, record);
            }
        }
    }

    fn mark_for_visibility_update(&mut self, advancement: &AdvancementDefinition) {
        if let Some(node) = self.definitions.nodes.get(&advancement.id) {
            self.roots_to_update.insert(node.root.clone());
        }
    }

    fn update_tree_visibility(
        &mut self,
        root: &Identifier,
        added: &mut Vec<Arc<AdvancementDefinition>>,
        removed: &mut Vec<Identifier>,
    ) {
        let definitions = self.definitions.clone();
        visibility_evaluator::evaluate_visibility(
            root,
            &definitions,
            self,
            &mut |state, id, visible| {
                if visible {
                    if state.visible.insert(id.clone()) {
                        if let Some(definition) = definitions.definitions.get(id) {
                            added.push(definition.clone());
                        }
                        if state.progress.map.contains_key(id) {
                            state.progress_changed.insert(id.clone());
                        }
                    }
                } else if state.visible.remove(id) {
                    removed.push(id.clone());
                }
            },
        );
    }

    /// Flushes any pending advancement state down to the client.
    pub fn flush_dirty(player: &Player, show_advancement: bool) {
        let mut advancements = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(packet) = advancements.take_dirty_packet(show_advancement) {
            player.try_send_client_packet(&packet);
        }
    }

    pub fn take_dirty_packet(&mut self, show_advancement: bool) -> Option<CUpdateAdvancements> {
        let mut packet = None;
        if !self.manager.enabled {
            return None;
        }
        if self.is_first_packet
            || !self.roots_to_update.is_empty()
            || !self.progress_changed.is_empty()
        {
            let mut progress: HashMap<Identifier, &AdvancementProgress> = HashMap::new();
            let mut added = Vec::new();
            let mut removed: Vec<Identifier> = Vec::new();
            for root in std::mem::take(&mut self.roots_to_update) {
                self.update_tree_visibility(&root, &mut added, &mut removed);
            }
            for advancement in &self.progress_changed {
                if self.visible.contains(advancement) {
                    progress.insert(advancement.clone(), &self.progress.map[advancement]);
                }
            }
            self.progress_changed.clear();
            if self.is_first_packet
                || !progress.is_empty()
                || !added.is_empty()
                || !removed.is_empty()
            {
                let parsed_progress: Vec<AdvancementProgressData> = progress
                    .into_iter()
                    .map(|(key, val)| AdvancementProgressData {
                        id: key,
                        progress: val
                            .criteria
                            .iter()
                            .map(|(key, val)| Criteria {
                                criterion_id: key.clone(),
                                achieve_date: val.0.and_then(|time| {
                                    i64::try_from(timestamp_nanos(time).div_euclid(1_000_000)).ok()
                                }),
                            })
                            .collect(),
                    })
                    .collect();
                packet = Some(CUpdateAdvancements::new(
                    self.is_first_packet,
                    added,
                    parsed_progress,
                    removed,
                    show_advancement,
                ));
            }
        }
        self.is_first_packet = false;
        packet
    }

    /// Grants the rewards (like experience) associated with completing an advancement.
    pub fn grant_reward(player: &Arc<Player>, reward: &'static AdvancementReward) {
        player.add_experience_points(reward.experience);
    }

    /// Records a criterion award while the player's advancement state is locked.
    ///
    /// Call [`Self::finish_award`] after releasing the lock so completion events and rewards can
    /// safely re-enter advancement APIs.
    pub fn award(&mut self, advancement: &Advancement, criterion: &str) -> AdvancementAward {
        self.definitions
            .definitions
            .get(&advancement.id)
            .cloned()
            .map_or_else(AdvancementAward::default, |definition| {
                self.award_definition(&definition, criterion)
            })
    }

    pub fn award_definition(
        &mut self,
        advancement: &AdvancementDefinition,
        criterion: &str,
    ) -> AdvancementAward {
        let mut result = AdvancementAward::default();
        if !self.manager.enabled {
            return result;
        }
        let Some(current) = self.definitions.definitions.get(&advancement.id).cloned() else {
            return result;
        };
        let advancement = current.as_ref();
        if !advancement.criteria.contains_key(criterion) {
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
            self.progress_changed.insert(advancement.id.clone());
            if now_done {
                result.completed = true;
                result.resources = Some(self.definitions.clone());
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
        advancement: &Advancement,
        result: &AdvancementAward,
    ) {
        if let Some(definition) = result
            .resources
            .as_ref()
            .and_then(|resources| resources.definitions.get(&advancement.id))
        {
            Self::finish_definition_award(player, definition, result);
        }
    }

    pub fn finish_definition_award(
        player: &Arc<Player>,
        advancement: &AdvancementDefinition,
        result: &AdvancementAward,
    ) {
        let Some(resources) = &result.resources else {
            return;
        };
        let Some(advancement) = resources.definitions.get(&advancement.id) else {
            return;
        };

        if let Some(server) = player.world().server.upgrade() {
            let event =
                crate::plugin::api::events::player::player_advancement_done::PlayerAdvancementDoneEvent::new(
                    player.clone(),
                    advancement.id.to_string(),
                );
            server.plugin_manager.fire_blocking(&server, event);
        }
        rewards::grant(player, advancement, resources);
        if let Some(display) = &advancement.display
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
                display.frame.get_translation(),
                [player_name.clone(), advancement.name()],
            );
            let je_packet = CSystemChatMessage::new(&je_component, false);

            let be_packet = SText::translation(
                translation::bedrock::CHAT_TYPE_ACHIEVEMENT.to_string(),
                vec![
                    player_name.0.to_bedrock_string(),
                    format!("{}§r", display.title.0.to_bedrock_legacy(Locale::EnUs)),
                ],
            );

            player.world().broadcast_editioned(&je_packet, &be_packet);
        }
    }

    /// Revokes a previously awarded advancement, clearing its progress state.
    pub fn revoke(&mut self, advancement: &Advancement, criterion: &str) -> bool {
        self.definitions
            .definitions
            .get(&advancement.id)
            .cloned()
            .is_some_and(|definition| self.revoke_definition(&definition, criterion))
    }

    /// Revokes every completed criterion of an advancement.
    pub fn revoke_advancement(&mut self, advancement: &Advancement) -> bool {
        self.definitions
            .definitions
            .get(&advancement.id)
            .cloned()
            .is_some_and(|definition| self.revoke_advancement_definition(&definition))
    }

    /// Revokes every completed criterion of a definition-backed advancement.
    pub fn revoke_advancement_definition(&mut self, advancement: &AdvancementDefinition) -> bool {
        let Some(progress) = self.progress.map.get(&advancement.id) else {
            return false;
        };
        let completed: Vec<_> = progress.get_completed_criteria().collect();
        let mut revoked = false;
        for criterion in completed {
            revoked |= self.revoke_definition(advancement, &criterion);
        }
        revoked
    }

    pub fn revoke_definition(
        &mut self,
        advancement: &AdvancementDefinition,
        criterion: &str,
    ) -> bool {
        let Some(current) = self.definitions.definitions.get(&advancement.id).cloned() else {
            return false;
        };
        let advancement = current.as_ref();
        if !advancement.criteria.contains_key(criterion) {
            return false;
        }
        let mut result = false;
        let (revoked, became_incomplete) = {
            let progress = self.progress.get_mut_or_start_progress(advancement);
            let was_done = progress.is_done();
            let revoked = progress.revoke_progress(criterion);
            let became_incomplete = was_done && !progress.is_done();
            (revoked, became_incomplete)
        };

        if revoked {
            if let Some(definition) = self.definitions.definitions.get(&advancement.id).cloned() {
                self.unregister_advancement_listeners(&definition);
                self.register_listeners(&definition);
            }
            self.progress_changed.insert(advancement.id.clone());
            result = true;
        }

        if became_incomplete {
            self.mark_for_visibility_update(advancement);
        }
        result
    }

    pub fn set_selected_tab(
        &mut self,
        advancement: Option<Identifier>,
    ) -> Option<CSelectAdvancementsTab> {
        let selected = advancement.filter(|id| {
            self.definitions
                .definitions
                .get(id)
                .is_some_and(|definition| {
                    definition.parent.is_none() && definition.display.is_some()
                })
        });
        if self.last_selected_tab != selected {
            self.last_selected_tab = selected;
            return Some(CSelectAdvancementsTab::new(self.last_selected_tab.clone()));
        }
        None
    }
}

impl Serialize for PlayerAdvancement {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let records = self.saved_progress();
        let mut map = serializer.serialize_map(Some(records.len() + 1))?;
        map.serialize_entry("DataVersion", &WORLD_VERSION)?;
        for (id, record) in records {
            map.serialize_entry(&id, &record)?;
        }
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::advancement_data::AdvancementManager;
    use pumpkin_data::Advancement;
    use tempfile::tempdir;

    #[test]
    fn reload_missing_file_resets_live_progress() -> Result<(), Box<dyn std::error::Error>> {
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, true)?);
        let mut player = manager.new_player_advancement(Uuid::new_v4());
        let advancement = Advancement::STORY_ROOT;
        assert!(player.award(advancement, "crafting_table").completed());
        player.save()?;
        std::fs::remove_file(&player.path)?;
        player.reload()?;
        assert!(!player.progress.map.contains_key(&advancement.id));
        assert!(player.is_first_packet);
        assert!(
            player
                .active_listeners
                .values()
                .flat_map(|listeners| listeners.iter())
                .any(|listener| listener.advancement.id == advancement.id)
        );
        player.save()?;
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&player.path)?)?;
        assert!(saved.get(advancement.id.to_string()).is_none());
        Ok(())
    }

    #[test]
    fn vanilla_file_metadata_and_partial_progress_survive_load()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::advancement_definition::{AdvancementDefinition, AdvancementDefinitions};
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, true)?);
        let id = Identifier::parse("custom:progress")?;
        let definition = AdvancementDefinition::decode(
            id.clone(),
            r#"{"criteria":{"a":{"trigger":"impossible"},"b":{"trigger":"impossible"},"c":{"trigger":"impossible"}}}"#,
        )?;
        let definitions = Arc::new(
            AdvancementDefinitions::new(
                std::iter::once((id.clone(), Arc::new(definition))).collect(),
            )
            .into(),
        );
        let mut player = PlayerAdvancement::new(manager, Uuid::new_v4());
        player.rebind(definitions);
        std::fs::write(
            &player.path,
            r#"{
            "DataVersion":5136,
            "custom:progress":{"criteria":{
                "a":"2026-01-02 04:04:05 +0100",
                "b":"2026-01-02 03:04:06 +0000",
                "removed":"2026-01-01 00:00:00 +0000"
            },"done":true},
            "custom:unknown":{"criteria":{"old":"2026-01-01 00:00:00 +0000"},"done":true}
        }"#,
        )?;
        player.load()?;
        assert_eq!(player.progress.len(), 1);
        let progress = &player.progress.map[&id];
        assert!(progress.is_criterion_done("a"));
        assert!(progress.is_criterion_done("b"));
        assert!(!progress.is_criterion_done("c"));
        assert!(!progress.criteria.contains_key("removed"));
        assert!(!progress.is_done());
        let saved = serde_json::to_value(&player)?;
        assert_eq!(saved["DataVersion"], WORLD_VERSION);
        assert_eq!(
            saved["custom:progress"]["criteria"]["a"],
            "2026-01-02 03:04:05 +0000"
        );
        assert_eq!(saved["custom:progress"]["done"], false);
        assert_eq!(
            saved["custom:progress"]["criteria"]["removed"],
            "2026-01-01 00:00:00 +0000"
        );
        assert_eq!(
            saved["custom:unknown"]["criteria"]["old"],
            "2026-01-01 00:00:00 +0000"
        );
        assert_eq!(saved["custom:unknown"]["done"], true);
        Ok(())
    }

    #[test]
    fn sparse_unknown_record_survives_completed_progress_roundtrip()
    -> Result<(), Box<dyn std::error::Error>> {
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, true)?);
        let mut player = PlayerAdvancement::new(manager, Uuid::new_v4());
        std::fs::write(
            &player.path,
            format!(
                r#"{{
            "DataVersion":{WORLD_VERSION},
            "story/root":{{"criteria":{{"crafting_table":"2026-01-01 00:00:00 +0000"}},"done":true}},
            "minecraft:story/root":{{"done":false}},
            "custom:retired":{{"done":false}},
            "bad id":{{"done":false}}
        }}"#
            ),
        )?;
        player.load()?;
        let root = Identifier::parse("minecraft:story/root")?;
        assert!(player.progress.map[&root].is_done());
        player.save()?;
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&player.path)?)?;
        assert!(saved.get("story/root").is_none());
        assert_eq!(saved["custom:retired"]["done"], false);
        assert!(saved["custom:retired"].get("criteria").is_none());
        player.reload()?;
        assert!(player.progress.map[&root].is_done());
        assert!(player.unloaded_progress.contains_key("custom:retired"));
        assert!(player.unloaded_progress.contains_key("bad id"));
        assert!(
            serde_json::from_str::<SavedAdvancements>(r#"{"minecraft:story/root":{"done":true}}"#)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn failed_reload_save_preserves_live_progress() -> Result<(), Box<dyn std::error::Error>> {
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, true)?);
        let mut player = PlayerAdvancement::new(manager.clone(), Uuid::new_v4());
        let definition = manager
            .get(&Identifier::parse("minecraft:story/root")?)
            .ok_or("Missing vanilla root")?;
        let criterion = definition
            .criteria
            .keys()
            .next()
            .ok_or("Missing criterion")?;
        assert!(player.award_definition(&definition, criterion).completed);
        let timestamp = player.progress.map[&definition.id].criteria[criterion].0;
        std::fs::create_dir(&player.path)?;
        player.rebind(manager.definitions.load_full());
        assert!(player.progress.map[&definition.id].is_done());
        assert_eq!(
            player.progress.map[&definition.id].criteria[criterion].0,
            timestamp
        );
        assert!(
            !player
                .active_listeners
                .values()
                .flat_map(|listeners| listeners.iter())
                .any(|listener| listener.advancement.id == definition.id)
        );
        assert!(player.path.is_dir());
        Ok(())
    }

    #[test]
    fn reload_without_saving_reconciles_progress_and_listeners()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::advancement_definition::{AdvancementDefinition, AdvancementDefinitions};
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, false)?);
        let mut player = PlayerAdvancement::new(manager, Uuid::new_v4());
        let id = Identifier::parse("custom:progress")?;
        let first = Arc::new(AdvancementDefinition::decode(
            id.clone(),
            r#"{"criteria":{"kept":{"trigger":"impossible"},"removed":{"trigger":"impossible"}}}"#,
        )?);
        player.rebind(Arc::new(
            AdvancementDefinitions::new(std::iter::once((id.clone(), first.clone())).collect())
                .into(),
        ));
        assert!(player.award_definition(&first, "kept").awarded);
        let timestamp = player.progress.map[&id].criteria["kept"].0;
        let replacement = Arc::new(AdvancementDefinition::decode(
            id.clone(),
            r#"{"criteria":{"kept":{"trigger":"impossible"},"added":{"trigger":"impossible"}}}"#,
        )?);
        player.rebind(Arc::new(
            AdvancementDefinitions::new(std::iter::once((id.clone(), replacement)).collect())
                .into(),
        ));
        assert!(!player.path.exists());
        assert_eq!(player.progress.map[&id].criteria["kept"].0, timestamp);
        assert!(!player.progress.map[&id].criteria.contains_key("removed"));
        assert!(!player.progress.map[&id].is_done());
        let listeners = &player.active_listeners["minecraft:impossible"];
        assert_eq!(listeners.len(), 1);
        assert_eq!(listeners[0].criterion.as_ref(), "added");
        assert!(Arc::ptr_eq(
            &listeners[0].advancement,
            &player.definitions.definitions[&id]
        ));
        Ok(())
    }

    #[test]
    fn malformed_reload_does_not_clear_progress() -> Result<(), Box<dyn std::error::Error>> {
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, true)?);
        let mut player = PlayerAdvancement::new(manager.clone(), Uuid::new_v4());
        let definition = manager
            .get(&Identifier::parse("minecraft:story/root")?)
            .ok_or("Missing vanilla root")?;
        let criterion = definition
            .criteria
            .keys()
            .next()
            .ok_or("Missing criterion")?;
        assert!(player.award_definition(&definition, criterion).completed);
        let timestamp = player.progress.map[&definition.id].criteria[criterion].0;
        std::fs::write(
            &player.path,
            r#"{"DataVersion":5136,"minecraft:story/root":{"criteria":{"crafting_table":"invalid"}}}"#,
        )?;
        assert!(player.reload().is_err());
        player.save()?;
        assert!(std::fs::read_to_string(&player.path)?.contains("\"invalid\""));
        assert!(player.progress.map[&definition.id].is_done());
        assert_eq!(
            player.progress.map[&definition.id].criteria[criterion].0,
            timestamp
        );
        Ok(())
    }

    #[test]
    fn future_version_load_preserves_live_progress_and_file()
    -> Result<(), Box<dyn std::error::Error>> {
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, true)?);
        let mut player = PlayerAdvancement::new(manager, Uuid::new_v4());
        let advancement = Advancement::STORY_ROOT;
        assert!(player.award(advancement, "crafting_table").completed());
        let future = serde_json::json!({"DataVersion": WORLD_VERSION + 1});
        let original = serde_json::to_vec(&future)?;
        std::fs::write(&player.path, &original)?;
        assert!(player.reload().is_err());
        assert!(player.progress.map[&Identifier::parse("minecraft:story/root")?].is_done());
        player.save()?;
        assert_eq!(std::fs::read(&player.path)?, original);
        Ok(())
    }

    #[test]
    fn legacy_file_load_keeps_timestamps_and_updates_the_version()
    -> Result<(), Box<dyn std::error::Error>> {
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, true)?);
        let mut player = PlayerAdvancement::new(manager, Uuid::new_v4());
        let id = Identifier::parse("minecraft:story/root")?;
        std::fs::write(
            &player.path,
            r#"{"minecraft:story/root":{
            "crafting_table":{"secs_since_epoch":100,"nanos_since_epoch":123000000}
        }}"#,
        )?;
        player.load()?;
        let timestamp = UNIX_EPOCH + std::time::Duration::new(100, 123_000_000);
        assert_eq!(
            player.progress.map[&id].criteria["crafting_table"].0,
            Some(timestamp)
        );
        assert!(player.progress.map[&id].is_done());
        assert_eq!(serde_json::to_value(&player)?["DataVersion"], WORLD_VERSION);

        std::fs::write(
            &player.path,
            r#"{"DataVersion":5135,"minecraft:story/root":{
            "criteria":{"crafting_table":"1970-01-01 00:01:40 +0000"},"done":false
        }}"#,
        )?;
        player.load()?;
        assert!(player.progress.map[&id].is_done());
        let saved = serde_json::to_value(&player)?;
        assert_eq!(saved["DataVersion"], WORLD_VERSION);
        player.save()?;
        player.reload()?;
        assert!(player.progress.map[&id].is_done());
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&player.path)?)?;
        assert_eq!(saved["DataVersion"], WORLD_VERSION);
        assert_eq!(saved["minecraft:story/root"]["done"], true);
        Ok(())
    }

    #[test]
    fn definition_reload_saves_and_preserves_live_criterion_timestamps()
    -> Result<(), Box<dyn std::error::Error>> {
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, true)?);
        let mut player = PlayerAdvancement::new(manager.clone(), Uuid::new_v4());
        let id = Identifier::parse("minecraft:story/root")?;
        let definition = manager.get(&id).ok_or("Missing vanilla root")?;
        let name = definition
            .criteria
            .keys()
            .next()
            .ok_or("Missing criterion")?
            .clone();
        let timestamp = UNIX_EPOCH + std::time::Duration::new(100, 123_000_000);
        let mut progress = AdvancementProgress::default();
        progress.update(definition.requirements.clone());
        progress
            .criteria
            .insert(name.clone(), CriterionProgress(Some(timestamp)));
        player.progress.insert(definition.as_ref(), progress);
        player.rebind(manager.definitions.load_full());
        assert!(player.path.is_file());
        assert_eq!(player.progress.map[&id].criteria[&name].0, Some(timestamp));
        assert!(player.progress.map[&id].is_done());
        Ok(())
    }

    #[test]
    fn definition_rebind_preserves_partial_progress() -> Result<(), Box<dyn std::error::Error>> {
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, false)?);
        let mut player = PlayerAdvancement::new(manager.clone(), Uuid::new_v4());
        let advancement = Advancement::ADVENTURE_SALVAGE_SHERD;

        assert!(player.award(advancement, "desert_pyramid").awarded());
        let timestamp = player.progress.map[&advancement.id].criteria["desert_pyramid"].0;
        player.rebind(manager.definitions.load_full());

        let progress = &player.progress.map[&advancement.id];
        assert!(!progress.is_done());
        assert_eq!(progress.criteria["desert_pyramid"].0, timestamp);
        assert!(progress.is_criterion_incomplete("has_sherd"));
        assert!(player.award(advancement, "has_sherd").completed());
        player.rebind(Arc::new(
            pumpkin_data::advancement_definition::AdvancementDefinitions::new(
                std::collections::BTreeMap::default(),
            )
            .into(),
        ));
        assert!(player.progress.is_empty());
        player.rebind(manager.definitions.load_full());
        assert!(player.progress.map[&advancement.id].is_done());
        assert_eq!(
            player.progress.map[&advancement.id].criteria["desert_pyramid"].0,
            timestamp
        );
        assert!(player.revoke(advancement, "has_sherd"));
        player.rebind(manager.definitions.load_full());
        assert!(player.progress.map[&advancement.id].is_criterion_incomplete("has_sherd"));
        Ok(())
    }

    #[test]
    fn legacy_progress_does_not_disappear_during_migration()
    -> Result<(), Box<dyn std::error::Error>> {
        let progress: AdvancementProgress =
            serde_json::from_str(r#"{"old":{"secs_since_epoch":100,"nanos_since_epoch":0}}"#)?;
        assert!(progress.is_criterion_done("old"));
        assert!(serde_json::from_str::<AdvancementProgress>(r#"{"crafting_table":true}"#).is_err());
        assert!(serde_json::from_str::<AdvancementProgress>(r#"{"done":true}"#).is_err());
        assert!(
            serde_json::from_str::<AdvancementProgress>(
                r#"{"old":{"secs_since_epoch":"invalid"}}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<AdvancementProgress>(
                r#"{"old":{"secs_since_epoch":1000000000000,"nanos_since_epoch":0}}"#
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn retired_definitions_cannot_mutate_rebound_progress() -> Result<(), Box<dyn std::error::Error>>
    {
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, false)?);
        let mut player = PlayerAdvancement::new(manager, Uuid::new_v4());
        let definition = player.definitions.definitions[&Advancement::STORY_ROOT.id].clone();
        let replacement = Arc::new(AdvancementDefinition::decode(
            definition.id.clone(),
            r#"{"criteria":{"new":{"trigger":"tick"}}}"#,
        )?);
        player.rebind(Arc::new(
            pumpkin_data::advancement_definition::AdvancementDefinitions::new(
                std::iter::once((replacement.id.clone(), replacement.clone())).collect(),
            )
            .into(),
        ));
        assert!(
            !player
                .award_definition(&definition, "crafting_table")
                .awarded
        );
        assert!(!player.revoke_definition(&definition, "crafting_table"));
        assert!(!player.progress.map.contains_key(&definition.id));
        assert!(player.award_definition(&replacement, "new").completed());
        assert!(player.progress.map[&replacement.id].is_done());
        player.rebind(Arc::new(
            pumpkin_data::advancement_definition::AdvancementDefinitions::new(
                std::collections::BTreeMap::default(),
            )
            .into(),
        ));
        assert!(!player.award_definition(&replacement, "new").awarded());
        assert!(!player.revoke_definition(&replacement, "new"));
        assert!(!player.progress.map.contains_key(&replacement.id));
        Ok(())
    }

    #[test]
    fn revoking_partial_progress_does_not_duplicate_listeners()
    -> Result<(), Box<dyn std::error::Error>> {
        let world = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, false)?);
        let mut player = PlayerAdvancement::new(manager, Uuid::new_v4());
        let id = Identifier::parse("custom:listeners")?;
        let definition = Arc::new(AdvancementDefinition::decode(
            id.clone(),
            r#"{"criteria":{"a":{"trigger":"tick"},"b":{"trigger":"tick"}}}"#,
        )?);
        player.rebind(Arc::new(
            pumpkin_data::advancement_definition::AdvancementDefinitions::new(
                std::iter::once((id, definition.clone())).collect(),
            )
            .into(),
        ));
        let award = player.award_definition(&definition, "a");
        assert!(award.awarded && !award.completed);
        assert!(player.revoke_definition(&definition, "a"));
        let listeners = &player.active_listeners["minecraft:tick"];
        assert_eq!(listeners.len(), 2);
        assert_eq!(
            listeners
                .iter()
                .filter(|listener| listener.criterion.as_ref() == "b")
                .count(),
            1
        );
        Ok(())
    }

    #[test]
    fn vanilla_saved_progress_rebinds_criteria_without_trusting_done()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut progress: AdvancementProgress = serde_json::from_str(
            r#"{"criteria":{"kept":"2026-01-02 03:04:05 +0000","removed":"2026-01-01 00:00:00 +0000"},"done":true}"#,
        )?;
        let timestamp = progress.criteria["kept"].0;
        assert!(!progress.is_done());
        progress.update(AdvancementRequirement::from_const(&[&["kept"], &["added"]]));
        assert_eq!(progress.criteria["kept"].0, timestamp);
        assert!(!progress.criteria.contains_key("removed"));
        assert!(!progress.is_done());
        assert!(progress.grant_progress("added"));
        assert!(progress.is_done());
        let saved = serde_json::to_value(&progress)?;
        assert_eq!(saved["criteria"]["kept"], "2026-01-02 03:04:05 +0000");
        assert_eq!(saved["done"], true);
        Ok(())
    }

    #[test]
    fn requirement_progress_counts_groups_not_criteria() {
        let mut progress = AdvancementProgress::default();
        assert_eq!(progress.get_percent(), 0.0);
        assert_eq!(progress.completed_requirement_count(), 0);
        progress.update(AdvancementRequirement::from_const(&[&["a", "b"], &["c"]]));
        assert!(progress.grant_progress("a"));
        assert!(progress.grant_progress("b"));
        assert_eq!(progress.completed_requirement_count(), 1);
        assert_eq!(progress.get_percent(), 0.5);
        assert!(progress.grant_progress("c"));
        assert_eq!(progress.completed_requirement_count(), 2);
        assert_eq!(progress.get_percent(), 1.0);
    }

    #[test]
    fn decoded_requirements_rebind_real_progress() -> Result<(), String> {
        use pumpkin_data::advancement_definition::AdvancementDefinition;
        let id = pumpkin_util::identifier::Identifier::parse("custom:mixed")
            .map_err(|error| error.to_string())?;
        let definition = AdvancementDefinition::decode(
            id.clone(),
            r#"{"criteria":{"a":{"trigger":"impossible"},"b":{"trigger":"impossible"},"c":{"trigger":"impossible"}},"requirements":[["a","b"],["c"]]}"#,
        )?;
        let mut progress = AdvancementProgress::default();
        progress.update(definition.requirements);
        assert!(progress.grant_progress("b"));
        assert!(!progress.is_done());
        assert!(progress.grant_progress("c"));
        assert!(progress.is_done());
        assert!(!progress.grant_progress("c"));
        assert!(progress.revoke_progress("b"));
        assert!(!progress.is_done());
        let replacement = AdvancementDefinition::decode(
            id,
            r#"{"criteria":{"c":{"trigger":"impossible"},"d":{"trigger":"impossible"}}}"#,
        )?;
        progress.update(replacement.requirements);
        assert!(!progress.is_done());
        assert!(progress.is_criterion_done("c"));
        assert!(!progress.grant_progress("b"));
        assert!(progress.grant_progress("d"));
        assert!(progress.is_done());
        Ok(())
    }

    #[test]
    fn criterion_progress_preserves_timestamps_and_reports_incomplete()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut progress = AdvancementProgress::default();
        progress.update(AdvancementRequirement::from_const(&[&["a"], &["b"]]));
        assert!(progress.is_criterion_incomplete("a"));
        assert!(!progress.is_criterion_done("a"));
        assert!(!progress.is_criterion_incomplete("missing"));

        assert!(progress.grant_progress("a"));
        let timestamp = progress
            .get_criterion("a")
            .and_then(|criterion| criterion.0)
            .ok_or("missing completion timestamp")?;
        assert!(!progress.grant_progress("a"));
        assert_eq!(
            progress
                .get_criterion("a")
                .and_then(|criterion| criterion.0),
            Some(timestamp)
        );

        let fixed = UNIX_EPOCH + std::time::Duration::from_secs(100);
        let criterion = progress.get_criterion("b").ok_or("missing criterion")?;
        assert!(!criterion.is_done());
        progress
            .criteria
            .get_mut("b")
            .ok_or("missing mutable criterion")?
            .0 = Some(fixed);
        progress
            .criteria
            .get_mut("b")
            .ok_or("missing mutable criterion")?
            .grant();
        assert_eq!(
            progress
                .get_criterion("b")
                .and_then(|criterion| criterion.0),
            Some(fixed)
        );
        assert!(progress.is_criterion_done("b"));
        assert!(!progress.is_criterion_incomplete("b"));
        assert!(progress.is_done());
        Ok(())
    }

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
    fn player_progress_and_revocation_are_isolated() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = tempdir()?;
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, false)?);
        let advancement = Advancement::ADVENTURE_SALVAGE_SHERD;
        let mut first = PlayerAdvancement::new(manager.clone(), Uuid::new_v4());
        let mut second = PlayerAdvancement::new(manager, Uuid::new_v4());

        assert!(first.award(advancement, "desert_pyramid").awarded());
        assert!(!first.progress.map[&advancement.id].is_done());
        assert!(!second.progress.map.contains_key(&advancement.id));

        assert!(second.award(advancement, "desert_well").awarded());
        assert!(first.progress.map[&advancement.id].is_criterion_done("desert_pyramid"));
        assert!(!first.progress.map[&advancement.id].is_criterion_done("desert_well"));
        assert!(second.progress.map[&advancement.id].is_criterion_done("desert_well"));
        assert!(!second.progress.map[&advancement.id].is_criterion_done("desert_pyramid"));
        assert!(!second.progress.map[&advancement.id].is_done());

        assert!(first.award(advancement, "has_sherd").completed());
        assert!(first.progress.map[&advancement.id].is_done());
        assert!(!second.progress.map[&advancement.id].is_done());

        assert!(first.revoke(advancement, "has_sherd"));
        assert!(!first.progress.map[&advancement.id].is_done());
        assert!(first.progress.map[&advancement.id].is_criterion_done("desert_pyramid"));
        assert!(first.award(advancement, "has_sherd").completed());

        assert!(first.revoke_advancement(advancement));
        assert!(!first.progress.map[&advancement.id].has_progress());
        assert!(!first.revoke_advancement(advancement));
        assert!(second.progress.map[&advancement.id].is_criterion_done("desert_well"));
        assert!(!second.progress.map[&advancement.id].is_done());
        Ok(())
    }

    #[test]
    fn new_player_advancement() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());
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
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);
        let adv = Advancement::STORY_ROOT;
        let progress = pa.progress.get_mut_or_start_progress(adv);
        assert!(
            !progress.is_done(),
            "New progress should not be marked done by default"
        );
    }

    #[test]
    fn disabled_advancements_preserve_saved_progress_and_reject_awards() {
        let temp_dir = tempdir().unwrap();
        let id = Uuid::new_v4();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());
        let mut enabled = PlayerAdvancement::new(manager, id);
        let advancement = Advancement::STORY_ROOT;
        assert!(enabled.award(advancement, "crafting_table").completed);
        enabled.save().unwrap();
        let saved = std::fs::read(&enabled.path).unwrap();

        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), false, true).unwrap());
        let mut disabled = PlayerAdvancement::new(manager, id);
        disabled.load().unwrap();
        disabled.register_listeners(&disabled.manager.get(&advancement.id).unwrap());
        assert!(disabled.active_listeners.is_empty());
        assert!(disabled.progress.is_empty());
        assert!(!disabled.award(advancement, "crafting_table").awarded);
        assert!(disabled.progress.is_empty());
        disabled.save().unwrap();
        assert_eq!(std::fs::read(&disabled.path).unwrap(), saved);
    }

    #[test]
    fn revoke_advancement() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());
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

    #[test]
    fn save_advancement_progress() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager, id);

        // Add some advancement progress
        let adv = Advancement::STORY_ROOT;
        {
            let progress_mut = pa.progress.get_mut_or_start_progress(adv);
            progress_mut.grant_progress("crafting_table");
        };

        // Save should succeed
        assert!(pa.save().is_ok(), "Save should succeed");

        // File should exist
        assert!(pa.path.exists(), "Saved file should exist");

        // Content should be valid JSON
        let content = std::fs::read_to_string(&pa.path).unwrap();
        assert!(!content.is_empty(), "Saved file should not be empty");
        let _: SavedAdvancements =
            serde_json::from_str(&content).expect("Saved content should be valid JSON");
    }

    #[test]
    fn save_disabled() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, false).unwrap());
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
            pa.save().is_ok(),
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
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());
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
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());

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

    #[test]
    fn save_load_roundtrip() {
        let temp_dir = tempdir().unwrap();

        // Create and save advancements
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());
        let id = Uuid::new_v4();
        let mut pa = PlayerAdvancement::new(manager.clone(), id);

        let adv = Advancement::STORY_ROOT;
        {
            let progress_mut = pa.progress.get_mut_or_start_progress(adv);
            progress_mut.grant_progress("crafting_table");
        };

        assert!(pa.save().is_ok(), "Save should succeed");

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

    #[test]
    fn partial_progress_survives_reconnect_and_restart() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = tempdir()?;
        let uuid = Uuid::new_v4();
        let advancement = Advancement::ADVENTURE_SALVAGE_SHERD;
        let first_timestamp = UNIX_EPOCH + std::time::Duration::from_secs(100);
        let second_timestamp = UNIX_EPOCH + std::time::Duration::from_secs(200);

        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true)?);
        let mut player = PlayerAdvancement::new(manager, uuid);
        assert!(player.award(advancement, "desert_pyramid").awarded());
        assert!(!player.progress.map[&advancement.id].is_done());
        player.progress.map[&advancement.id]
            .criteria
            .get_mut("desert_pyramid")
            .ok_or("missing criterion")?
            .0 = Some(first_timestamp);
        player.save()?;

        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true)?);
        let mut player = PlayerAdvancement::new(manager, uuid);
        player.load()?;
        let progress = &player.progress.map[&advancement.id];
        assert!(!progress.is_done());
        assert_eq!(progress.criteria["desert_pyramid"].0, Some(first_timestamp));
        assert!(progress.is_criterion_incomplete("has_sherd"));

        assert!(player.award(advancement, "has_sherd").completed());
        player.progress.map[&advancement.id]
            .criteria
            .get_mut("has_sherd")
            .ok_or("missing criterion")?
            .0 = Some(second_timestamp);
        player.save()?;

        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true)?);
        let mut player = PlayerAdvancement::new(manager, uuid);
        player.load()?;
        let progress = &player.progress.map[&advancement.id];
        assert!(progress.is_done());
        assert_eq!(progress.criteria["desert_pyramid"].0, Some(first_timestamp));
        assert_eq!(progress.criteria["has_sherd"].0, Some(second_timestamp));
        assert!(player.revoke(advancement, "has_sherd"));
        assert!(!player.progress.map[&advancement.id].is_done());
        player.save()?;

        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true)?);
        let mut player = PlayerAdvancement::new(manager, uuid);
        player.load()?;
        let progress = &player.progress.map[&advancement.id];
        assert!(!progress.is_done());
        assert_eq!(progress.criteria["desert_pyramid"].0, Some(first_timestamp));
        assert!(progress.is_criterion_incomplete("has_sherd"));
        Ok(())
    }

    #[tokio::test]
    async fn load_invalid_advancement_id() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());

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

    #[test]
    fn save_multiple_advancements() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());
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

        assert!(pa.save().is_ok(), "Save should succeed");

        // Verify both were saved
        let content = std::fs::read_to_string(&pa.path).unwrap();
        let saved_data: SavedAdvancements = serde_json::from_str(&content).unwrap();
        assert_eq!(saved_data.data_version, Some(WORLD_VERSION));
        assert_eq!(
            saved_data.progress.len(),
            2,
            "Should have saved both advancements"
        );
        assert!(saved_data.progress[&adv1.id.to_string()].is_criterion_done("crafting_table"));
        assert!(saved_data.progress[&adv2.id.to_string()].is_criterion_done("entered_nether"));
    }

    #[tokio::test]
    async fn ignore_loading() {
        let temp_dir = tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, false).unwrap());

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
        let manager = Arc::new(AdvancementManager::new(temp_dir.path(), true, true).unwrap());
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
        let still_has_crafting_table = listeners.iter().any(|l| {
            l.advancement.id == Advancement::STORY_ROOT.id
                && l.criterion.as_ref() == "crafting_table"
        });
        assert!(!still_has_crafting_table);

        // Revoking re-registers listener
        pa.revoke(Advancement::STORY_ROOT, "crafting_table");
        let listeners = pa
            .active_listeners
            .get("minecraft:inventory_changed")
            .unwrap();
        let has_crafting_table_again = listeners.iter().any(|l| {
            l.advancement.id == Advancement::STORY_ROOT.id
                && l.criterion.as_ref() == "crafting_table"
        });
        assert!(has_crafting_table_again);
    }
}
