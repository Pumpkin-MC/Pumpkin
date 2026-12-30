use pumpkin_protocol::bedrock::types::ScoreboardId;
use rustc_hash::{FxHashMap, FxHashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_data::scoreboard::ScoreboardDisplaySlot;
use pumpkin_protocol::{
    BClientPacket, ClientPacket, NumberFormat,
    bedrock::packets::client::{
        remove_objective::CRemoveObjective as BRemoveObjective,
        set_display_objective::CSetDisplayObjective as BSetDisplayObjective,
        set_score::{CSetScore as BSetScore, ScoreInfo},
    },
    codec::var_int::VarInt,
    java::client::play::{
        CDisplayObjective, CResetScore, CSetPlayerTeam, CUpdateObjectives, CUpdateScore, Mode,
        RenderType, TeamMethod, TeamParameters,
    },
};
use pumpkin_util::text::{TextComponent, color::NamedColor, hover::HoverEvent};
use tracing::warn;

use super::World;
use crate::{
    entity::{EntityBase, player::Player},
    net::bedrock::{BedrockClient, nethernet::MAX_FRAME_SIZE},
};

pub(crate) mod criteria;
mod persistence;

pub use criteria::ObjectiveCriterion;

#[cfg(test)]
mod server_tests;

pub(crate) const DISPLAY_SLOTS: &[(&str, ScoreboardDisplaySlot)] = &[
    ("list", ScoreboardDisplaySlot::List),
    ("sidebar", ScoreboardDisplaySlot::Sidebar),
    ("below_name", ScoreboardDisplaySlot::BelowName),
    ("sidebar.team.black", ScoreboardDisplaySlot::TeamBlack),
    (
        "sidebar.team.dark_blue",
        ScoreboardDisplaySlot::TeamDarkBlue,
    ),
    (
        "sidebar.team.dark_green",
        ScoreboardDisplaySlot::TeamDarkGreen,
    ),
    (
        "sidebar.team.dark_aqua",
        ScoreboardDisplaySlot::TeamDarkAqua,
    ),
    ("sidebar.team.dark_red", ScoreboardDisplaySlot::TeamDarkRed),
    (
        "sidebar.team.dark_purple",
        ScoreboardDisplaySlot::TeamDarkPurple,
    ),
    ("sidebar.team.gold", ScoreboardDisplaySlot::TeamGold),
    ("sidebar.team.gray", ScoreboardDisplaySlot::TeamGray),
    (
        "sidebar.team.dark_gray",
        ScoreboardDisplaySlot::TeamDarkGray,
    ),
    ("sidebar.team.blue", ScoreboardDisplaySlot::TeamBlue),
    ("sidebar.team.green", ScoreboardDisplaySlot::TeamGreen),
    ("sidebar.team.aqua", ScoreboardDisplaySlot::TeamAqua),
    ("sidebar.team.red", ScoreboardDisplaySlot::TeamRed),
    (
        "sidebar.team.light_purple",
        ScoreboardDisplaySlot::TeamLightPurple,
    ),
    ("sidebar.team.yellow", ScoreboardDisplaySlot::TeamYellow),
    ("sidebar.team.white", ScoreboardDisplaySlot::TeamWhite),
];

pub trait ScoreboardTarget: Send + Sync {
    fn send_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        self.send_je(je_packet);
        self.send_bedrock(be_packet);
    }

    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J);
    fn send_bedrock<B: BClientPacket + Sync>(&self, be_packet: &B);
}

/// A world's scoreboard is the server's, so its changes go to the players of every world.
impl ScoreboardTarget for World {
    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        if let Some(server) = self.server.upgrade() {
            server.send_je(je_packet);
        }
    }

    fn send_bedrock<B: BClientPacket + Sync>(&self, be_packet: &B) {
        if let Some(server) = self.server.upgrade() {
            server.send_bedrock(be_packet);
        }
    }
}

impl<T: ScoreboardTarget + ?Sized> ScoreboardTarget for &T {
    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        (*self).send_je(je_packet);
    }

    fn send_bedrock<B: BClientPacket + Sync>(&self, be_packet: &B) {
        (*self).send_bedrock(be_packet);
    }
}

impl ScoreboardTarget for std::sync::Arc<World> {
    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        (**self).send_je(je_packet);
    }

    fn send_bedrock<B: BClientPacket + Sync>(&self, be_packet: &B) {
        (**self).send_bedrock(be_packet);
    }
}

impl ScoreboardTarget for Player {
    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        if self.can_receive_scoreboard_updates() {
            self.try_send_client_packet(je_packet);
        }
    }

    fn send_bedrock<B: BClientPacket + Sync>(&self, be_packet: &B) {
        if self.can_receive_scoreboard_updates()
            && let Some(client) = self.client.bedrock()
        {
            client.try_enqueue_scoreboard_packet(be_packet);
        }
    }
}

impl ScoreboardTarget for std::sync::Arc<Player> {
    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        ScoreboardTarget::send_je(self.as_ref(), je_packet);
    }

    fn send_bedrock<B: BClientPacket + Sync>(&self, be_packet: &B) {
        ScoreboardTarget::send_bedrock(self.as_ref(), be_packet);
    }
}

pub struct NoTarget;

impl ScoreboardTarget for NoTarget {
    fn send_je<J: ClientPacket + Sync>(&self, _je_packet: &J) {}
    fn send_bedrock<B: BClientPacket + Sync>(&self, _be_packet: &B) {}
}

/// Sends shared scoreboard changes across dimensions to clients viewing the shared board.
impl ScoreboardTarget for crate::server::Server {
    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        World::broadcast_java_players(
            je_packet,
            self.players
                .load()
                .iter()
                .filter(|player| player.uses_shared_java_scoreboard()),
        );
    }

    fn send_bedrock<B: BClientPacket + Sync>(&self, be_packet: &B) {
        for client in self
            .players
            .load()
            .iter()
            .filter(|player| player.uses_shared_bedrock_scoreboard())
            .filter_map(|player| player.client.bedrock())
        {
            client.try_enqueue_scoreboard_packet(be_packet);
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct TrackedCriteria {
    pub statistics: AtomicBool,
    pub player_values: AtomicBool,
}

#[derive(Debug, Default)]
struct ObjectiveSignal(Option<Arc<TrackedCriteria>>);

impl Clone for ObjectiveSignal {
    fn clone(&self) -> Self {
        // Snapshots and private scoreboards do not change the server's signal.
        Self::default()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Scoreboard {
    track_displayed_objectives: bool,
    objectives: FxHashMap<String, ScoreboardObjective>,
    objectives_by_criterion: FxHashMap<ObjectiveCriterion, FxHashSet<String>>,
    objective_signal: ObjectiveSignal,
    display_slots: FxHashMap<ScoreboardDisplaySlot, String>,
    scores: FxHashMap<String, FxHashMap<String, ScoreboardScore>>,
    /// Removing an objective keeps its holders, so this can hold names without any score.
    tracked_holders: FxHashSet<String>,
    teams: FxHashMap<String, Team>,
    team_by_member: FxHashMap<String, String>,
    /// The saved file couldn't be read or moved aside yet, so it must not be overwritten.
    /// Snapshots share this.
    unread_file: Arc<AtomicBool>,
    /// Keep the original before replacing a file that did not round-trip.
    preserve_original: Arc<AtomicBool>,
}

impl Scoreboard {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) const fn track_displayed_objectives(mut self) -> Self {
        self.track_displayed_objectives = true;
        self
    }

    pub(crate) fn track_criteria(&mut self) -> Arc<TrackedCriteria> {
        let active = Arc::new(TrackedCriteria::default());
        self.objective_signal.0 = Some(active.clone());
        self.refresh_objective_signal();
        active
    }

    fn refresh_objective_signal(&self) {
        if let Some(active) = &self.objective_signal.0 {
            active.player_values.store(
                self.objectives_by_criterion
                    .keys()
                    .any(|criterion| criterion.is_read_only()),
                Ordering::Release,
            );
            active.statistics.store(
                self.objectives_by_criterion
                    .keys()
                    .any(|criterion| matches!(criterion, ObjectiveCriterion::Statistic(..))),
                Ordering::Release,
            );
        }
    }

    fn has_display_slot(&self, name: &str) -> bool {
        self.display_slots
            .values()
            .any(|objective| objective == name)
    }

    fn has_displayed_objective(&self) -> bool {
        self.display_slots
            .values()
            .any(|name| self.objectives.contains_key(name))
    }

    fn is_java_visible(&self, name: &str) -> bool {
        !self.track_displayed_objectives || self.has_display_slot(name)
    }

    fn send_java_objective(
        &self,
        objective: &ScoreboardObjective,
        send_objective: impl FnOnce(&CUpdateObjectives),
        mut send_display: impl FnMut(&CDisplayObjective),
        mut send_score: impl FnMut(&CUpdateScore),
    ) {
        send_objective(&objective.java_packet(Mode::Add));
        for &(_, slot) in DISPLAY_SLOTS {
            if self.get_display_objective(slot) == Some(&objective.name) {
                send_display(&CDisplayObjective::new(slot, objective.name.clone()));
            }
        }
        if let Some(scores) = self.scores.get(&objective.name) {
            for score in scores.values() {
                send_score(&score.java_packet());
            }
        }
    }

    #[must_use]
    pub const fn get_objectives(&self) -> &FxHashMap<String, ScoreboardObjective> {
        &self.objectives
    }

    #[must_use]
    pub fn get_objective(&self, name: &str) -> Option<&ScoreboardObjective> {
        self.objectives.get(name)
    }

    #[must_use]
    pub const fn get_display_slots(&self) -> &FxHashMap<ScoreboardDisplaySlot, String> {
        &self.display_slots
    }

    #[must_use]
    pub fn get_display_objective(&self, slot: ScoreboardDisplaySlot) -> Option<&str> {
        self.display_slots.get(&slot).map(String::as_str)
    }

    #[must_use]
    pub const fn get_scores(&self) -> &FxHashMap<String, FxHashMap<String, ScoreboardScore>> {
        &self.scores
    }

    #[must_use]
    pub fn get_score(&self, entity_name: &str, objective_name: &str) -> Option<&ScoreboardScore> {
        self.scores.get(objective_name)?.get(entity_name)
    }

    #[must_use]
    pub fn get_score_value(&self, entity_name: &str, objective_name: &str) -> Option<i32> {
        self.get_score(entity_name, objective_name)
            .map(|s| s.value.0)
    }

    #[must_use]
    pub fn get_scores_for_objective(
        &self,
        objective_name: &str,
    ) -> Option<&FxHashMap<String, ScoreboardScore>> {
        self.scores.get(objective_name)
    }

    #[must_use]
    pub fn get_scores_for_entity(&self, entity_name: &str) -> FxHashMap<String, &ScoreboardScore> {
        let mut entity_scores = FxHashMap::default();
        for (obj_name, obj_scores) in &self.scores {
            if let Some(score) = obj_scores.get(entity_name) {
                entity_scores.insert(obj_name.clone(), score);
            }
        }
        entity_scores
    }

    pub(crate) const fn tracked_holders(&self) -> &FxHashSet<String> {
        &self.tracked_holders
    }

    fn insert_score(&mut self, score: ScoreboardScore) {
        self.tracked_holders.insert(score.entity_name.clone());
        self.scores
            .entry(score.objective_name.clone())
            .or_default()
            .insert(score.entity_name.clone(), score);
    }

    /// Creates a missing zero score without telling clients, and returns whether it was missing.
    /// The first write to a new score has to be sent even when it leaves the value at zero.
    pub(crate) fn create_score(&mut self, entity_name: &str, objective_name: &str) -> bool {
        let is_new = self.get_score(entity_name, objective_name).is_none();
        if is_new {
            self.insert_score(ScoreboardScore::new(
                entity_name,
                objective_name,
                VarInt(0),
                None,
                None,
            ));
        }
        is_new
    }

    #[must_use]
    pub const fn get_teams(&self) -> &FxHashMap<String, Team> {
        &self.teams
    }

    #[must_use]
    pub fn get_team(&self, name: &str) -> Option<&Team> {
        self.teams.get(name)
    }

    #[must_use]
    pub fn get_entity_team(&self, entity_name: &str) -> Option<&Team> {
        self.teams.get(self.team_by_member.get(entity_name)?)
    }

    pub fn add_objective(
        &mut self,
        target: &impl ScoreboardTarget,
        objective: ScoreboardObjective,
    ) {
        if self.objectives.contains_key(&objective.name) {
            warn!(
                "Tried to create an objective which already exists: {}",
                &objective.name
            );
            return;
        }
        if !objective.criterion.is_known() {
            warn!(
                "Tried to create an objective with an unknown statistic criterion: {}",
                &objective.name
            );
            return;
        }

        let name = objective.name.clone();
        if self.is_java_visible(&name) {
            self.send_java_objective(
                &objective,
                |packet| target.send_je(packet),
                |packet| target.send_je(packet),
                |packet| target.send_je(packet),
            );
        }
        self.insert_objective(objective);
        self.refresh_bedrock_objective(target, &name);
    }

    pub fn update_objective(
        &mut self,
        target: &impl ScoreboardTarget,
        mut objective: ScoreboardObjective,
    ) {
        let Some(existing) = self.objectives.get(&objective.name) else {
            warn!(
                "Tried to update an objective which does not exist: {}",
                &objective.name
            );
            return;
        };
        if !objective.criterion.is_known() {
            warn!(
                "Tried to update an objective to an unknown statistic criterion: {}",
                &objective.name
            );
            return;
        }
        objective.identity.clone_from(&existing.identity);

        let name = objective.name.clone();
        if self.is_java_visible(&name) {
            target.send_je(&objective.java_packet(Mode::Update));
        }
        self.insert_objective(objective);
        self.refresh_bedrock_objective(target, &name);
    }

    fn insert_objective(&mut self, objective: ScoreboardObjective) {
        let name = objective.name.clone();
        let criterion = objective.criterion;
        if let Some(previous) = self.objectives.insert(name.clone(), objective) {
            self.remove_criterion_index(&previous);
        }
        self.objectives_by_criterion
            .entry(criterion)
            .or_default()
            .insert(name);
        self.refresh_objective_signal();
    }

    fn remove_criterion_index(&mut self, objective: &ScoreboardObjective) {
        if let std::collections::hash_map::Entry::Occupied(mut entry) =
            self.objectives_by_criterion.entry(objective.criterion)
        {
            entry.get_mut().remove(&objective.name);
            if entry.get().is_empty() {
                entry.remove();
            }
        }
    }

    pub(crate) fn set_criterion_score(
        &mut self,
        target: &impl ScoreboardTarget,
        holder: &dyn EntityBase,
        criterion: ObjectiveCriterion,
        value: i32,
    ) {
        self.update_criterion_scores(target, holder, criterion, |_| value);
    }

    pub(crate) fn add_criterion_score(
        &mut self,
        target: &impl ScoreboardTarget,
        holder: &dyn EntityBase,
        criterion: ObjectiveCriterion,
        amount: i32,
    ) {
        self.update_criterion_scores(target, holder, criterion, |value| {
            value.wrapping_add(amount)
        });
    }

    pub(crate) fn award_kill_criteria(
        &mut self,
        target: &impl ScoreboardTarget,
        killer: &Player,
        victim: &dyn EntityBase,
    ) {
        self.add_criterion_score(target, killer, ObjectiveCriterion::TotalKillCount, 1);
        if victim.get_player().is_some() {
            self.add_criterion_score(target, killer, ObjectiveCriterion::PlayerKillCount, 1);
        }
        if let Some(color) = self
            .get_entity_team(&victim.get_scoreboard_name())
            .and_then(|team| team.color)
        {
            self.add_criterion_score(target, killer, ObjectiveCriterion::TeamKill(color), 1);
        }
        if let Some(color) = self
            .get_entity_team(&killer.get_scoreboard_name())
            .and_then(|team| team.color)
        {
            self.add_criterion_score(target, victim, ObjectiveCriterion::KilledByTeam(color), 1);
        }
    }

    fn update_criterion_scores(
        &mut self,
        target: &impl ScoreboardTarget,
        holder: &dyn EntityBase,
        criterion: ObjectiveCriterion,
        update: impl Fn(i32) -> i32,
    ) {
        let Some(objectives) = self.objectives_by_criterion.get(&criterion).cloned() else {
            return;
        };
        let holder_name = holder.get_scoreboard_name();
        let display_name = objectives
            .iter()
            .any(|name| self.objectives[name].display_auto_update)
            .then(|| holder.get_display_name_with_team(self.get_entity_team(&holder_name)));
        for name in objectives {
            let existing = self.get_score(&holder_name, &name);
            let value = update(existing.map_or(0, |score| score.value.0));
            let auto_display = display_name
                .as_ref()
                .filter(|_| self.objectives[&name].display_auto_update);
            if existing.is_some_and(|score| {
                score.value.0 == value
                    && auto_display
                        .is_none_or(|display| score.display_name.as_ref() == Some(display))
            }) {
                continue;
            }
            self.set_score_value_with_display(
                target,
                holder_name.clone(),
                name,
                value,
                auto_display,
                false,
            );
        }
    }

    fn refresh_bedrock_objective(&self, target: &impl ScoreboardTarget, name: &str) {
        let mut displays = self
            .bedrock_displays()
            .filter(|packet| packet.objective_name == name)
            .peekable();
        if displays.peek().is_some() {
            target.send_bedrock(&BRemoveObjective {
                objective_name: name.to_owned(),
            });
            for display in displays {
                target.send_bedrock(&display);
            }
            for scores in self.bedrock_score_updates(name) {
                target.send_bedrock(&scores);
            }
        }
    }

    pub fn set_display_objective(
        &mut self,
        target: &impl ScoreboardTarget,
        slot: ScoreboardDisplaySlot,
        objective_name: Option<&str>,
    ) {
        let name = objective_name.unwrap_or_default();
        let was_tracked = self.has_display_slot(name);
        let previous = if let Some(name) = objective_name {
            self.display_slots.insert(slot, name.to_owned())
        } else {
            self.display_slots.remove(&slot)
        };
        if self.track_displayed_objectives {
            let next = self.objectives.get(name);
            let display = || {
                CDisplayObjective::new(
                    slot,
                    next.map_or(String::new(), |objective| objective.name.clone()),
                )
            };
            if let Some(old) = previous
                .as_deref()
                .and_then(|name| self.objectives.get(name))
                && Some(old.name.as_str()) != next.map(|objective| objective.name.as_str())
            {
                if self.has_display_slot(&old.name) {
                    target.send_je(&display());
                } else {
                    target.send_je(&old.java_packet(Mode::Remove));
                }
            }
            if let Some(objective) = next {
                if was_tracked {
                    target.send_je(&display());
                } else {
                    self.send_java_objective(
                        objective,
                        |packet| target.send_je(packet),
                        |packet| target.send_je(packet),
                        |packet| target.send_je(packet),
                    );
                }
            }
        } else if objective_name.is_none() || self.objectives.contains_key(name) {
            target.send_je(&CDisplayObjective::new(slot, name.to_owned()));
        } else if previous
            .as_ref()
            .is_some_and(|previous| self.objectives.contains_key(previous))
        {
            target.send_je(&CDisplayObjective::new(slot, String::new()));
        }
        if let Some(display) = self.bedrock_display(slot, name) {
            if let Some(previous) = previous
                && previous != name
                && !self.is_displayed_on_bedrock(&previous)
            {
                target.send_bedrock(&BRemoveObjective {
                    objective_name: previous,
                });
            }
            target.send_bedrock(&display);
            for scores in self.bedrock_score_updates(name) {
                target.send_bedrock(&scores);
            }
        }
    }

    fn bedrock_display(
        &self,
        slot: ScoreboardDisplaySlot,
        name: &str,
    ) -> Option<BSetDisplayObjective> {
        let slot = BedrockDisplaySlot::from_java(slot)?;
        let objective = self.objectives.get(name);
        Some(BSetDisplayObjective {
            display_slot_name: slot.to_str().to_owned(),
            objective_name: name.to_owned(),
            objective_display_name: objective.map_or_else(
                || name.to_owned(),
                |objective| objective.display_name.clone().get_text(),
            ),
            criteria_name: "dummy".to_owned(),
            sort_order: 0,
        })
    }

    fn bedrock_displays(&self) -> impl Iterator<Item = BSetDisplayObjective> {
        self.display_slots
            .iter()
            .filter_map(|(slot, name)| self.bedrock_display(*slot, name))
    }

    fn is_displayed_on_bedrock(&self, name: &str) -> bool {
        self.display_slots.iter().any(|(slot, objective)| {
            objective == name && BedrockDisplaySlot::from_java(*slot).is_some()
        })
    }

    fn bedrock_score_updates<'a>(&'a self, name: &'a str) -> impl Iterator<Item = BSetScore> + 'a {
        bedrock_score_batches(self.scores.get(name).into_iter().flat_map(|scores| {
            scores
                .values()
                .map(|score| bedrock_score_entry(&score.entity_name, name, score.value.0))
        }))
    }

    pub fn clear_display_objective(
        &mut self,
        target: &impl ScoreboardTarget,
        slot: ScoreboardDisplaySlot,
    ) {
        self.set_display_objective(target, slot, None);
    }

    pub fn remove_objective(&mut self, target: &impl ScoreboardTarget, name: &str) {
        if !self.objectives.contains_key(name) {
            warn!(
                "Tried to remove an objective which does not exist: {}",
                name
            );
            return;
        }

        if let Some(objective) = self.objectives.get(name)
            && self.is_java_visible(name)
        {
            if self.track_displayed_objectives {
                let slots = DISPLAY_SLOTS
                    .iter()
                    .filter(|&&(_, slot)| self.get_display_objective(slot) == Some(name));
                let mut slots = slots.peekable();
                while let Some(&(_, slot)) = slots.next() {
                    if slots.peek().is_some() {
                        target.send_je(&CDisplayObjective::new(slot, String::new()));
                    }
                }
            }
            target.send_je(&objective.java_packet(Mode::Remove));
        }
        if self.is_displayed_on_bedrock(name) {
            target.send_bedrock(&BRemoveObjective {
                objective_name: name.to_owned(),
            });
        }

        if let Some(objective) = self.objectives.remove(name) {
            self.remove_criterion_index(&objective);
            self.refresh_objective_signal();
        }
        self.scores.remove(name);
        self.display_slots.retain(|_, obj| obj != name);
    }

    pub fn update_score(&mut self, target: &impl ScoreboardTarget, score: ScoreboardScore) {
        self.write_score(target, score, false);
    }

    pub(crate) fn write_score(
        &mut self,
        target: &impl ScoreboardTarget,
        score: ScoreboardScore,
        force_sync: bool,
    ) {
        if !self.objectives.contains_key(&score.objective_name) {
            warn!(
                "Tried to place a score into an objective which does not exist: {}",
                &score.objective_name
            );
            return;
        }

        let changed = self
            .get_score(&score.entity_name, &score.objective_name)
            .is_none_or(|previous| {
                previous.value != score.value
                    || previous.display_name != score.display_name
                    || previous.number_format != score.number_format
            });
        if (changed || force_sync) && self.is_java_visible(&score.objective_name) {
            target.send_je(&score.java_packet());
        }
        if self.is_displayed_on_bedrock(&score.objective_name) {
            target.send_bedrock(&bedrock_score_update(&score));
        }

        self.insert_score(score);
    }

    pub fn set_score_value(
        &mut self,
        target: &impl ScoreboardTarget,
        entity_name: impl Into<String>,
        objective_name: impl Into<String>,
        value: i32,
    ) {
        self.set_score_value_with_display(target, entity_name, objective_name, value, None, false);
    }

    pub(crate) fn set_score_value_with_display(
        &mut self,
        target: &impl ScoreboardTarget,
        entity_name: impl Into<String>,
        objective_name: impl Into<String>,
        value: i32,
        display_name: Option<&TextComponent>,
        force_sync: bool,
    ) {
        let entity_name = entity_name.into();
        let objective_name = objective_name.into();
        let existing = self.get_score(&entity_name, &objective_name);
        let display_name = self.score_display_name(&entity_name, &objective_name, display_name);
        let score = ScoreboardScore {
            entity_name,
            objective_name,
            value: VarInt(value),
            display_name,
            number_format: existing.and_then(|s| s.number_format.clone()),
            locked: existing.is_none_or(|s| s.locked),
        };
        self.write_score(target, score, force_sync);
    }

    pub(crate) fn score_display_name(
        &self,
        entity_name: &str,
        objective_name: &str,
        display_name: Option<&TextComponent>,
    ) -> Option<TextComponent> {
        let auto_update = self
            .get_objective(objective_name)
            .is_some_and(|objective| objective.display_auto_update);
        if auto_update { display_name } else { None }
            .or_else(|| {
                self.get_score(entity_name, objective_name)
                    .and_then(|score| score.display_name.as_ref())
            })
            .cloned()
    }

    pub fn add_score(
        &mut self,
        target: &impl ScoreboardTarget,
        entity_name: impl Into<String>,
        objective_name: impl Into<String>,
        delta: i32,
    ) -> i32 {
        let entity_s = entity_name.into();
        let obj_s = objective_name.into();
        let current_val = self.get_score_value(&entity_s, &obj_s).unwrap_or(0);
        let new_val = current_val.wrapping_add(delta);
        self.set_score_value(target, entity_s, obj_s, new_val);
        new_val
    }

    pub fn remove_score(
        &mut self,
        target: &impl ScoreboardTarget,
        entity_name: &str,
        objective_name: &str,
    ) {
        let removed = self
            .scores
            .get_mut(objective_name)
            .and_then(|scores| scores.remove(entity_name))
            .is_some();
        let holder_removed = !self
            .scores
            .values()
            .any(|scores| scores.contains_key(entity_name))
            && self.tracked_holders.remove(entity_name);
        if !self.track_displayed_objectives {
            target.send_je(&CResetScore::new(
                entity_name.to_owned(),
                Some(objective_name.to_owned()),
            ));
        } else if holder_removed {
            if self.has_displayed_objective() {
                target.send_je(&CResetScore::new(entity_name.to_owned(), None));
            }
        } else if removed && self.has_display_slot(objective_name) {
            target.send_je(&CResetScore::new(
                entity_name.to_owned(),
                Some(objective_name.to_owned()),
            ));
        }
        if self.is_displayed_on_bedrock(objective_name) {
            target.send_bedrock(&BSetScore {
                entries: vec![bedrock_score_removal(entity_name, objective_name)],
            });
        }
    }

    pub fn reset_scores_for_entity(&mut self, target: &impl ScoreboardTarget, entity_name: &str) {
        let je_packet = CResetScore::new(entity_name.to_string(), None);

        let mut be_entries = Vec::new();
        for (obj_name, obj_scores) in &self.scores {
            if obj_scores.contains_key(entity_name) && self.is_displayed_on_bedrock(obj_name) {
                be_entries.push(bedrock_score_removal(entity_name, obj_name));
            }
        }

        let holder_removed = self.tracked_holders.remove(entity_name);
        if !self.track_displayed_objectives || (holder_removed && self.has_displayed_objective()) {
            target.send_je(&je_packet);
        }
        if !be_entries.is_empty() {
            target.send_bedrock(&BSetScore {
                entries: be_entries,
            });
        }

        for obj_scores in self.scores.values_mut() {
            obj_scores.remove(entity_name);
        }
    }

    /// Vanilla `Scoreboard.entityRemoved`: forgets the scores and team of a removed entity.
    pub fn entity_removed(&mut self, target: &impl ScoreboardTarget, entity_name: &str) {
        if self.tracked_holders.contains(entity_name) {
            self.reset_scores_for_entity(target, entity_name);
        }
        if let Some(team) = self
            .get_entity_team(entity_name)
            .map(|team| team.name.clone())
        {
            self.remove_player_from_team(target, &team, entity_name);
        }
    }

    pub fn add_team(&mut self, target: &impl ScoreboardTarget, team: Team) {
        if self.teams.contains_key(&team.name) {
            warn!("Tried to create Team which already exists, {}", team.name);
            return;
        }

        let parameters = TeamParameters {
            display_name: &team.display_name,
            options: team.options,
            nametag_visibility: team.nametag_visibility.to_str(),
            collision_rule: team.collision_rule.to_str(),
            color: team.color.map_or(-1, |color| color as i32),
            player_prefix: &team.player_prefix,
            player_suffix: &team.player_suffix,
        };

        target.send_je(&CSetPlayerTeam {
            team_name: team.name.clone(),
            method: TeamMethod::Create,
            parameters: Some(parameters),
            players: team.players.clone().into(),
        });

        self.insert_team(team);
    }

    fn insert_team(&mut self, team: Team) {
        if let Some(previous) = self.teams.get(&team.name) {
            for player in &previous.players {
                self.team_by_member.remove(player);
            }
        }
        for player in &team.players {
            // A member can only be on one team, so it leaves the one it was on.
            if let Some(previous) = self
                .team_by_member
                .insert(player.clone(), team.name.clone())
                && let Some(previous) = self.teams.get_mut(&previous)
            {
                previous.players.retain(|member| member != player);
            }
        }
        self.teams.insert(team.name.clone(), team);
    }

    pub fn create_team(&mut self, target: &impl ScoreboardTarget, team: Team) {
        self.add_team(target, team);
    }

    /// Updates team settings. Membership changes go through the player add/remove methods.
    pub fn update_team(&mut self, target: &impl ScoreboardTarget, mut team: Team) {
        let Some(existing) = self.teams.get_mut(&team.name) else {
            warn!("Tried to update Team which does not exist, {}", team.name);
            return;
        };

        let parameters = TeamParameters {
            display_name: &team.display_name,
            options: team.options,
            nametag_visibility: team.nametag_visibility.to_str(),
            collision_rule: team.collision_rule.to_str(),
            color: team.color.map_or(-1, |color| color as i32),
            player_prefix: &team.player_prefix,
            player_suffix: &team.player_suffix,
        };

        target.send_je(&CSetPlayerTeam {
            team_name: team.name.clone(),
            method: TeamMethod::Update,
            parameters: Some(parameters),
            players: Box::new([]),
        });

        team.players = std::mem::take(&mut existing.players);
        *existing = team;
    }

    pub fn remove_team(&mut self, target: &impl ScoreboardTarget, name: &str) {
        if !self.teams.contains_key(name) {
            warn!("Tried to remove Team which does not exist, {}", name);
            return;
        }

        target.send_je(&CSetPlayerTeam {
            team_name: name.to_string(),
            method: TeamMethod::Remove,
            parameters: None,
            players: Box::new([]),
        });

        if let Some(team) = self.teams.remove(name) {
            for player in &team.players {
                self.team_by_member.remove(player);
            }
        }
    }

    pub fn add_player_to_team(
        &mut self,
        target: &impl ScoreboardTarget,
        team_name: &str,
        player: String,
    ) {
        if !self.teams.contains_key(team_name) {
            warn!(
                "Tried to add player to Team which does not exist, {}",
                team_name
            );
            return;
        }

        // Vanilla removes the current membership before adding, even for a same-team join.
        if let Some(previous_team) = self.get_entity_team(&player).map(|team| team.name.clone()) {
            self.remove_player_from_team(target, &previous_team, &player);
        }

        if let Some(team) = self.teams.get_mut(team_name) {
            let packet = CSetPlayerTeam {
                team_name: team_name.to_string(),
                method: TeamMethod::AddPlayers,
                parameters: None,
                players: vec![player.clone()].into(),
            };
            self.team_by_member
                .insert(player.clone(), team_name.to_string());
            team.players.push(player);
            target.send_je(&packet);
        }
    }

    pub fn remove_player_from_team(
        &mut self,
        target: &impl ScoreboardTarget,
        team_name: &str,
        player: &str,
    ) {
        let Some(team) = self.teams.get_mut(team_name) else {
            warn!(
                "Tried to remove player from Team which does not exist, {}",
                team_name
            );
            return;
        };

        if !team.players.contains(&player.to_string()) {
            return;
        }

        target.send_je(&CSetPlayerTeam {
            team_name: team_name.to_string(),
            method: TeamMethod::RemovePlayers,
            parameters: None,
            players: vec![player.to_string()].into(),
        });

        team.players.retain(|p| p != player);
        self.team_by_member.remove(player);
    }

    pub fn clear_team_players(&mut self, target: &impl ScoreboardTarget, team_name: &str) {
        let Some(team) = self.teams.get_mut(team_name) else {
            warn!(
                "Tried to clear players from Team which does not exist, {}",
                team_name
            );
            return;
        };

        if team.players.is_empty() {
            return;
        }

        let players_to_remove = team.players.clone();
        target.send_je(&CSetPlayerTeam {
            team_name: team_name.to_string(),
            method: TeamMethod::RemovePlayers,
            parameters: None,
            players: players_to_remove.clone().into(),
        });

        team.players.clear();
        for player in &players_to_remove {
            self.team_by_member.remove(player);
        }
    }

    pub(crate) fn remove_from_java_player(&self, player: &Player) {
        for name in self
            .objectives
            .keys()
            .filter(|name| self.is_java_visible(name))
        {
            player.try_send_client_packet(&CUpdateObjectives::new(
                name.clone(),
                Mode::Remove,
                TextComponent::empty(),
                RenderType::Integer,
                None,
            ));
        }
        for name in self.teams.keys() {
            player.try_send_client_packet(&CSetPlayerTeam {
                team_name: name.clone(),
                method: TeamMethod::Remove,
                parameters: None,
                players: Box::new([]),
            });
        }
    }

    pub(crate) fn remove_from_bedrock_client(&self, client: &BedrockClient) {
        let displayed: FxHashSet<_> = self
            .display_slots
            .iter()
            .filter_map(|(slot, name)| BedrockDisplaySlot::from_java(*slot).map(|_| name))
            .collect();
        for name in displayed {
            client.try_enqueue_scoreboard_packet(&BRemoveObjective {
                objective_name: name.clone(),
            });
        }
    }

    pub fn send_to_player(&self, player: &Player) {
        if let Some(client) = player.client.bedrock() {
            for packet in self.bedrock_snapshot() {
                packet.send(client);
            }
            return;
        }

        if !self.track_displayed_objectives {
            for objective in self.objectives.values() {
                player.try_send_client_packet(&CUpdateObjectives::new(
                    objective.name.clone(),
                    Mode::Add,
                    objective.display_name.clone(),
                    objective.render_type,
                    objective.number_format.clone(),
                ));
            }
            for (slot, objective_name) in &self.display_slots {
                if self.objectives.contains_key(objective_name) {
                    player.try_send_client_packet(&CDisplayObjective::new(
                        *slot,
                        objective_name.clone(),
                    ));
                }
            }
            for objective_scores in self.scores.values() {
                for score in objective_scores.values() {
                    player.try_send_client_packet(&CUpdateScore::new(
                        score.entity_name.clone(),
                        score.objective_name.clone(),
                        score.value,
                        score.display_name.clone(),
                        score.number_format.clone(),
                    ));
                }
            }
        }

        for team in self.teams.values() {
            let parameters = TeamParameters {
                display_name: &team.display_name,
                options: team.options,
                nametag_visibility: team.nametag_visibility.to_str(),
                collision_rule: team.collision_rule.to_str(),
                color: team.color.map_or(-1, |color| color as i32),
                player_prefix: &team.player_prefix,
                player_suffix: &team.player_suffix,
            };
            let je_packet = CSetPlayerTeam {
                team_name: team.name.clone(),
                method: TeamMethod::Create,
                parameters: Some(parameters),
                players: team.players.clone().into(),
            };
            player.try_send_client_packet(&je_packet);
        }

        if self.track_displayed_objectives {
            let mut sent = FxHashSet::default();
            for &(_, slot) in DISPLAY_SLOTS {
                if let Some(name) = self.get_display_objective(slot)
                    && let Some(objective) = self.objectives.get(name)
                    && sent.insert(name)
                {
                    self.send_java_objective(
                        objective,
                        |packet| player.try_send_client_packet(packet),
                        |packet| player.try_send_client_packet(packet),
                        |packet| player.try_send_client_packet(packet),
                    );
                }
            }
        }
    }

    fn bedrock_snapshot(&self) -> impl Iterator<Item = BedrockObjectivePacket> {
        let displays = self.bedrock_displays().map(BedrockObjectivePacket::Display);
        let scores = self
            .scores
            .keys()
            .filter(|name| self.is_displayed_on_bedrock(name))
            .flat_map(|name| self.bedrock_score_updates(name))
            .map(BedrockObjectivePacket::Scores);
        displays.chain(scores)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScoreboardObjective {
    pub name: String,
    pub display_name: TextComponent,
    pub render_type: RenderType,
    pub number_format: Option<NumberFormat>,
    pub criterion: ObjectiveCriterion,
    pub display_auto_update: bool,
    identity: std::sync::Arc<()>,
}

impl ScoreboardObjective {
    fn java_packet(&self, mode: Mode) -> CUpdateObjectives {
        CUpdateObjectives::new(
            self.name.clone(),
            mode,
            self.display_name.clone(),
            self.render_type,
            self.number_format.clone(),
        )
    }

    #[must_use]
    pub fn new(
        name: impl Into<String>,
        display_name: TextComponent,
        render_type: RenderType,
        number_format: Option<NumberFormat>,
        criterion: ObjectiveCriterion,
    ) -> Self {
        Self {
            name: name.into(),
            display_name,
            render_type,
            number_format,
            criterion,
            display_auto_update: false,
            identity: std::sync::Arc::new(()),
        }
    }

    pub(crate) fn is_same(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.identity, &other.identity)
    }

    pub(crate) fn formatted_display_name(&self) -> TextComponent {
        TextComponent::translate(
            pumpkin_data::translation::java::CHAT_SQUARE_BRACKETS,
            [self.display_name.clone().hover_event(
                pumpkin_util::text::hover::HoverEvent::show_text(TextComponent::text(
                    self.name.clone(),
                )),
            )],
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScoreboardScore {
    pub entity_name: String,
    pub objective_name: String,
    pub value: VarInt,
    pub display_name: Option<TextComponent>,
    pub number_format: Option<NumberFormat>,
    pub locked: bool,
}

impl ScoreboardScore {
    fn java_packet(&self) -> CUpdateScore {
        CUpdateScore::new(
            self.entity_name.clone(),
            self.objective_name.clone(),
            self.value,
            self.display_name.clone(),
            self.number_format.clone(),
        )
    }

    #[must_use]
    pub fn new(
        entity_name: impl Into<String>,
        objective_name: impl Into<String>,
        value: VarInt,
        display_name: Option<TextComponent>,
        number_format: Option<NumberFormat>,
    ) -> Self {
        Self {
            entity_name: entity_name.into(),
            objective_name: objective_name.into(),
            value,
            display_name,
            number_format,
            locked: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameTagVisibility {
    Always,
    Never,
    HideForOtherTeams,
    HideForOwnTeam,
}

impl NameTagVisibility {
    pub(crate) fn from_name(name: &str) -> Self {
        match name {
            "never" => Self::Never,
            "hideForOtherTeams" => Self::HideForOtherTeams,
            "hideForOwnTeam" => Self::HideForOwnTeam,
            _ => Self::Always,
        }
    }

    pub(crate) fn display_name(self) -> TextComponent {
        TextComponent::translate(format!("team.visibility.{}", self.to_str()), [])
    }

    #[must_use]
    pub const fn to_str(&self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Never => "never",
            Self::HideForOtherTeams => "hideForOtherTeams",
            Self::HideForOwnTeam => "hideForOwnTeam",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollisionRule {
    Always,
    Never,
    PushOtherTeams,
    PushOwnTeam,
}

impl CollisionRule {
    pub(crate) fn display_name(self) -> TextComponent {
        TextComponent::translate(format!("team.collision.{}", self.to_str()), [])
    }

    #[must_use]
    pub const fn to_str(&self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Never => "never",
            Self::PushOtherTeams => "pushOtherTeams",
            Self::PushOwnTeam => "pushOwnTeam",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Team {
    pub name: String,
    pub display_name: TextComponent,
    pub options: i8,
    pub nametag_visibility: NameTagVisibility,
    pub collision_rule: CollisionRule,
    pub color: Option<NamedColor>,
    pub death_message_visibility: NameTagVisibility,
    pub player_prefix: TextComponent,
    pub player_suffix: TextComponent,
    pub players: Vec<String>,
}

impl Team {
    pub(crate) fn format_member_name(team: Option<&Self>, name: TextComponent) -> TextComponent {
        let Some(team) = team else {
            return name;
        };
        let formatted = TextComponent::empty()
            .add_child(team.player_prefix.clone())
            .add_child(name)
            .add_child(team.player_suffix.clone());
        match team.color {
            Some(color) => formatted.color_named(color),
            None => formatted,
        }
    }

    pub(crate) fn formatted_display_name(&self) -> TextComponent {
        let name = self
            .display_name
            .clone()
            .insertion(self.name.clone())
            .hover_event(HoverEvent::show_text(TextComponent::text(
                self.name.clone(),
            )))
            .wrap_in_square_brackets();
        match self.color {
            Some(color) => name.color_named(color),
            None => name,
        }
    }

    pub(crate) const ALLOW_FRIENDLY_FIRE: i8 = 0x01;
    pub(crate) const SEE_FRIENDLY_INVISIBLES: i8 = 0x02;

    #[must_use]
    pub const fn is_allow_friendly_fire(&self) -> bool {
        self.options & Self::ALLOW_FRIENDLY_FIRE != 0
    }

    #[must_use]
    pub const fn can_see_friendly_invisibles(&self) -> bool {
        self.options & Self::SEE_FRIENDLY_INVISIBLES != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BedrockSortOrder {
    Ascending,
    Descending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BedrockDisplaySlot {
    PlayerList,
    Sidebar,
    BelowName,
}

impl BedrockDisplaySlot {
    const fn from_java(slot: ScoreboardDisplaySlot) -> Option<Self> {
        match slot {
            ScoreboardDisplaySlot::List => Some(Self::PlayerList),
            ScoreboardDisplaySlot::Sidebar => Some(Self::Sidebar),
            ScoreboardDisplaySlot::BelowName => Some(Self::BelowName),
            _ => None,
        }
    }

    #[must_use]
    pub const fn to_str(&self) -> &'static str {
        match self {
            Self::PlayerList => "list",
            Self::Sidebar => "sidebar",
            Self::BelowName => "belowname",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BedrockObjective {
    pub name: String,
    pub display_name: String,
    pub sort_order: BedrockSortOrder,
}

#[derive(Clone, Debug, Default)]
enum BedrockSidebar {
    #[default]
    Unassigned,
    Implicit(String),
    Explicit,
}

#[derive(Clone, Debug, Default)]
pub struct BedrockScoreboard {
    pub objectives: FxHashMap<String, BedrockObjective>,
    pub display_slots: FxHashMap<BedrockDisplaySlot, String>,
    pub scores: FxHashMap<(String, String), i32>,
    sidebar: BedrockSidebar,
}

fn bedrock_score_batches(
    entries: impl Iterator<Item = ScoreInfo>,
) -> impl Iterator<Item = BSetScore> {
    // Leave room for the batch header and worst-case Deflate expansion.
    const PAYLOAD_BUDGET: usize = MAX_FRAME_SIZE / 2;
    // Type byte, length-prefixed "changefakeplayer", ID, two string lengths and score.
    const MAX_ROW_OVERHEAD: usize = 1 + (1 + "changefakeplayer".len()) + 10 + 2 * 5 + 4;
    let mut entries = entries
        .filter_map(|entry| {
            let ScoreInfo::ChangeFakePlayer {
                ref objective_name,
                ref fake_player_name,
                ..
            } = entry
            else {
                return None;
            };

            let size = MAX_ROW_OVERHEAD + objective_name.len() + fake_player_name.len();
            if size > PAYLOAD_BUDGET {
                warn!("Scoreboard entry exceeds the Bedrock replay limit");
                return None;
            }
            Some((entry, size))
        })
        .peekable();
    std::iter::from_fn(move || {
        let (first, mut size) = entries.next()?;
        let mut batch = vec![first];
        while let Some((entry, entry_size)) =
            entries.next_if(|(_, next_size)| size + next_size <= PAYLOAD_BUDGET)
        {
            size += entry_size;
            batch.push(entry);
        }
        Some(BSetScore { entries: batch })
    })
}

fn bedrock_scoreboard_id(entity_name: &str, objective_name: &str) -> ScoreboardId {
    // IDs must survive string reallocations, score changes and scoreboard replay.
    let mut hasher = DefaultHasher::new();
    (entity_name, objective_name).hash(&mut hasher);
    i64::from_ne_bytes(hasher.finish().to_ne_bytes()).into()
}

fn bedrock_score_entry(entity_name: &str, objective_name: &str, value: i32) -> ScoreInfo {
    let non_empty = |name: &str| if name.is_empty() { " " } else { name }.to_owned();
    ScoreInfo::ChangeFakePlayer {
        scoreboard_id: bedrock_scoreboard_id(entity_name, objective_name),
        objective_name: non_empty(objective_name),
        score_value: value,
        fake_player_name: non_empty(entity_name),
    }
}

fn bedrock_score_removal(entity_name: &str, objective_name: &str) -> ScoreInfo {
    ScoreInfo::Remove {
        scoreboard_id: bedrock_scoreboard_id(entity_name, objective_name),
        objective_name: (!objective_name.is_empty()).then(|| objective_name.to_owned()),
    }
}

fn bedrock_score_update(score: &ScoreboardScore) -> BSetScore {
    BSetScore {
        entries: vec![
            bedrock_score_entry(&score.entity_name, &score.objective_name, score.value.0).into(),
        ],
    }
}

enum BedrockObjectivePacket {
    Remove(BRemoveObjective),
    Display(BSetDisplayObjective),
    Scores(BSetScore),
}

impl BedrockObjectivePacket {
    fn send(&self, client: &BedrockClient) {
        match self {
            Self::Remove(packet) => client.try_enqueue_scoreboard_packet(packet),
            Self::Display(packet) => client.try_enqueue_scoreboard_packet(packet),
            Self::Scores(packet) => client.try_enqueue_scoreboard_packet(packet),
        }
    }
}

impl BedrockScoreboard {
    fn objective_names(&self) -> FxHashSet<&String> {
        self.objectives
            .keys()
            .chain(self.display_slots.values())
            .collect()
    }

    pub(crate) fn remove_from_bedrock_client(&self, client: &BedrockClient) {
        for name in self.objective_names() {
            client.try_enqueue_scoreboard_packet(&BRemoveObjective {
                objective_name: name.clone(),
            });
        }
    }

    fn insert_objective(&mut self, objective: BedrockObjective) -> String {
        let name = objective.name.clone();
        if matches!(self.sidebar, BedrockSidebar::Unassigned)
            && !self
                .display_slots
                .contains_key(&BedrockDisplaySlot::Sidebar)
            && !self
                .display_slots
                .values()
                .any(|assigned| assigned == &name)
        {
            // The automatic Bedrock display must not create a Java display slot.
            self.sidebar = BedrockSidebar::Implicit(name.clone());
        }
        self.objectives.insert(name.clone(), objective);
        name
    }

    fn set_display_slot(&mut self, slot: BedrockDisplaySlot, objective_name: Option<&str>) {
        if slot == BedrockDisplaySlot::Sidebar
            || objective_name.is_some_and(
                |name| matches!(&self.sidebar, BedrockSidebar::Implicit(owner) if owner == name),
            )
        {
            self.sidebar = BedrockSidebar::Explicit;
        }
        if let Some(name) = objective_name {
            self.display_slots.insert(slot, name.to_owned());
        } else {
            self.display_slots.remove(&slot);
        }
    }

    fn objective_packets(&self, name: &str) -> Vec<BedrockObjectivePacket> {
        let objective = self.objectives.get(name);
        let mut slots: Vec<_> = self
            .display_slots
            .iter()
            .filter(|(_, objective_name)| objective_name.as_str() == name)
            .map(|(slot, _)| *slot)
            .collect();
        if !self
            .display_slots
            .contains_key(&BedrockDisplaySlot::Sidebar)
            && matches!(&self.sidebar, BedrockSidebar::Implicit(owner) if owner == name)
        {
            slots.push(BedrockDisplaySlot::Sidebar);
        }

        // Bedrock objective changes require recreating the display and restoring its rows.
        let mut packets = vec![BedrockObjectivePacket::Remove(BRemoveObjective {
            objective_name: name.to_owned(),
        })];
        for slot in slots {
            packets.push(BedrockObjectivePacket::Display(BSetDisplayObjective {
                display_slot_name: slot.to_str().to_owned(),
                objective_name: name.to_owned(),
                objective_display_name: objective.map_or_else(
                    || name.to_owned(),
                    |objective| objective.display_name.clone(),
                ),
                criteria_name: "dummy".to_owned(),
                sort_order: match objective.map(|objective| objective.sort_order) {
                    Some(BedrockSortOrder::Descending) => 1,
                    _ => 0,
                },
            }));
        }
        let rows = self
            .scores
            .iter()
            .filter(|((_, objective_name), _)| objective_name == name)
            .map(|((entity, objective), value)| bedrock_score_entry(entity, objective, *value));
        let mut batches = bedrock_score_batches(rows).peekable();
        if batches.peek().is_none() {
            packets.push(BedrockObjectivePacket::Scores(BSetScore {
                entries: Vec::new(),
            }));
        }
        packets.extend(batches.map(BedrockObjectivePacket::Scores));
        packets
    }

    pub fn add_objective(&mut self, player: &Player, objective: BedrockObjective) {
        self.set_objective(player, objective, Mode::Add);
    }

    pub fn update_objective(&mut self, player: &Player, objective: BedrockObjective) {
        self.set_objective(player, objective, Mode::Update);
    }

    fn set_objective(&mut self, player: &Player, objective: BedrockObjective, mode: Mode) {
        player.send_je(&CUpdateObjectives::new(
            objective.name.clone(),
            mode,
            TextComponent::text(objective.display_name.clone()),
            RenderType::Integer,
            None,
        ));
        let name = self.insert_objective(objective);
        if player.can_receive_scoreboard_updates()
            && let Some(client) = player.client.bedrock()
        {
            for packet in self.objective_packets(&name) {
                packet.send(client);
            }
        }
    }

    pub fn remove_objective(&mut self, player: &Player, name: &str) {
        let be_remove = BRemoveObjective {
            objective_name: name.to_string(),
        };
        ScoreboardTarget::send_editioned(
            player,
            &pumpkin_protocol::java::client::play::CUpdateObjectives::new(
                name.to_string(),
                pumpkin_protocol::java::client::play::Mode::Remove,
                TextComponent::text(""),
                pumpkin_protocol::java::client::play::RenderType::Integer,
                None,
            ),
            &be_remove,
        );
        self.objectives.remove(name);
        if matches!(&self.sidebar, BedrockSidebar::Implicit(owner) if owner == name) {
            self.sidebar = BedrockSidebar::Explicit;
        }
        self.display_slots.retain(|_, v| v != name);
        self.scores.retain(|(_, obj), _| obj != name);
    }

    pub fn set_display_objective(
        &mut self,
        player: &Player,
        slot: BedrockDisplaySlot,
        objective_name: Option<&str>,
    ) {
        player.send_je(&CDisplayObjective::new(
            match slot {
                BedrockDisplaySlot::PlayerList => ScoreboardDisplaySlot::List,
                BedrockDisplaySlot::Sidebar => ScoreboardDisplaySlot::Sidebar,
                BedrockDisplaySlot::BelowName => ScoreboardDisplaySlot::BelowName,
            },
            objective_name.unwrap_or("").to_owned(),
        ));

        self.set_display_slot(slot, objective_name);
        if let Some(name) = objective_name {
            if player.can_receive_scoreboard_updates()
                && let Some(client) = player.client.bedrock()
            {
                for packet in self.objective_packets(name) {
                    packet.send(client);
                }
            }
        } else if player.can_receive_scoreboard_updates()
            && let Some(client) = player.client.bedrock()
        {
            client.try_enqueue_scoreboard_packet(&BSetDisplayObjective {
                display_slot_name: slot.to_str().to_owned(),
                objective_name: String::new(),
                objective_display_name: String::new(),
                criteria_name: "dummy".to_owned(),
                sort_order: 0,
            });
        }
    }

    pub fn clear_display_objective(&mut self, player: &Player, slot: BedrockDisplaySlot) {
        self.set_display_objective(player, slot, None);
    }

    pub fn update_score(
        &mut self,
        player: &Player,
        entity_name: &str,
        objective_name: &str,
        value: i32,
    ) {
        let score = ScoreboardScore::new(
            entity_name.to_string(),
            objective_name.to_string(),
            VarInt(value),
            None,
            None,
        );
        let be_score = BSetScore {
            entries: vec![bedrock_score_entry(entity_name, objective_name, value).into()],
        };
        ScoreboardTarget::send_editioned(
            player,
            &pumpkin_protocol::java::client::play::CUpdateScore::new(
                score.entity_name.clone(),
                score.objective_name.clone(),
                score.value,
                score.display_name.clone(),
                score.number_format,
            ),
            &be_score,
        );

        self.scores
            .insert((entity_name.to_string(), objective_name.to_string()), value);
    }

    pub fn add_score(
        &mut self,
        player: &Player,
        entity_name: impl Into<String>,
        objective_name: impl Into<String>,
        delta: i32,
    ) -> i32 {
        let entity_s = entity_name.into();
        let obj_s = objective_name.into();
        let current = self
            .scores
            .get(&(entity_s.clone(), obj_s.clone()))
            .copied()
            .unwrap_or(0);
        let new_val = current + delta;
        self.update_score(player, &entity_s, &obj_s, new_val);
        new_val
    }

    pub fn remove_score(&mut self, player: &Player, entity_name: &str, objective_name: &str) {
        let be_score = BSetScore {
            entries: vec![bedrock_score_removal(entity_name, objective_name)],
        };
        ScoreboardTarget::send_editioned(
            player,
            &pumpkin_protocol::java::client::play::CResetScore::new(
                entity_name.to_string(),
                Some(objective_name.to_string()),
            ),
            &be_score,
        );
        self.scores
            .remove(&(entity_name.to_string(), objective_name.to_string()));
    }

    pub fn reset_scores_for_entity(&mut self, player: &Player, entity_name: &str) {
        let be_score = BSetScore {
            entries: self
                .scores
                .keys()
                .filter(|(entity, _)| entity == entity_name)
                .map(|(entity, objective)| bedrock_score_removal(entity, objective))
                .collect(),
        };
        ScoreboardTarget::send_editioned(
            player,
            &pumpkin_protocol::java::client::play::CResetScore::new(entity_name.to_string(), None),
            &be_score,
        );
        self.scores.retain(|(entity, _), _| entity != entity_name);
    }

    pub fn send_to_player(&self, player: &Player) {
        if let Some(client) = player.client.bedrock() {
            for name in self.objective_names() {
                for packet in self.objective_packets(name) {
                    packet.send(client);
                }
            }
            return;
        }

        for objective in self.objectives.values() {
            player.try_send_client_packet(&CUpdateObjectives::new(
                objective.name.clone(),
                Mode::Add,
                TextComponent::text(objective.display_name.clone()),
                RenderType::Integer,
                None,
            ));
        }
        for (slot, objective_name) in &self.display_slots {
            player.try_send_client_packet(&CDisplayObjective::new(
                match slot {
                    BedrockDisplaySlot::PlayerList => ScoreboardDisplaySlot::List,
                    BedrockDisplaySlot::Sidebar => ScoreboardDisplaySlot::Sidebar,
                    BedrockDisplaySlot::BelowName => ScoreboardDisplaySlot::BelowName,
                },
                objective_name.clone(),
            ));
        }
        for ((entity_name, objective_name), value) in &self.scores {
            player.try_send_client_packet(&CUpdateScore::new(
                entity_name.clone(),
                objective_name.clone(),
                VarInt(*value),
                None,
                None,
            ));
        }
    }
}

#[derive(Default, Debug)]
pub struct ScoreboardBuilder {
    scoreboard: Scoreboard,
}

impl ScoreboardBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn objective(mut self, name: impl Into<String>, display_name: TextComponent) -> Self {
        let obj = ScoreboardObjective::new(
            name.into(),
            display_name,
            RenderType::Integer,
            None,
            ObjectiveCriterion::Dummy,
        );
        self.scoreboard.insert_objective(obj);
        self
    }

    #[must_use]
    pub fn objective_with_render(
        mut self,
        name: impl Into<String>,
        display_name: TextComponent,
        render_type: RenderType,
    ) -> Self {
        let obj = ScoreboardObjective::new(
            name.into(),
            display_name,
            render_type,
            None,
            ObjectiveCriterion::Dummy,
        );
        self.scoreboard.insert_objective(obj);
        self
    }

    #[must_use]
    pub fn display_slot(
        mut self,
        slot: ScoreboardDisplaySlot,
        objective_name: impl Into<String>,
    ) -> Self {
        self.scoreboard
            .display_slots
            .insert(slot, objective_name.into());
        self
    }

    #[must_use]
    pub fn score(
        mut self,
        entity_name: impl Into<String>,
        objective_name: impl Into<String>,
        value: i32,
    ) -> Self {
        let entity_s = entity_name.into();
        let obj_s = objective_name.into();
        let score = ScoreboardScore::new(entity_s, obj_s, VarInt(value), None, None);
        self.scoreboard.insert_score(score);
        self
    }

    #[must_use]
    pub fn team(mut self, team: Team) -> Self {
        self.scoreboard.insert_team(team);
        self
    }

    #[must_use]
    pub fn build(self) -> Scoreboard {
        self.scoreboard
    }
}

#[derive(Default, Debug)]
pub struct BedrockScoreboardBuilder {
    scoreboard: BedrockScoreboard,
}

impl BedrockScoreboardBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn objective(
        mut self,
        name: impl Into<String>,
        display_name: impl Into<String>,
        sort_order: BedrockSortOrder,
    ) -> Self {
        let name = name.into();
        let obj = BedrockObjective {
            name,
            display_name: display_name.into(),
            sort_order,
        };
        self.scoreboard.insert_objective(obj);
        self
    }

    #[must_use]
    pub fn display_slot(
        mut self,
        slot: BedrockDisplaySlot,
        objective_name: impl Into<String>,
    ) -> Self {
        self.scoreboard
            .set_display_slot(slot, Some(&objective_name.into()));
        self
    }

    #[must_use]
    pub fn score(
        mut self,
        entity_name: impl Into<String>,
        objective_name: impl Into<String>,
        value: i32,
    ) -> Self {
        self.scoreboard
            .scores
            .insert((entity_name.into(), objective_name.into()), value);
        self
    }

    #[must_use]
    pub fn build(self) -> BedrockScoreboard {
        self.scoreboard
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use pumpkin_data::statistic::StatisticCategory;

    use super::*;

    #[test]
    fn a_member_belongs_to_the_last_team_it_was_added_with() {
        let team = |name: &str| Team {
            name: name.into(),
            display_name: TextComponent::text(""),
            options: 0,
            nametag_visibility: NameTagVisibility::Always,
            collision_rule: CollisionRule::Always,
            death_message_visibility: NameTagVisibility::Always,
            color: None,
            player_prefix: TextComponent::text(""),
            player_suffix: TextComponent::text(""),
            players: vec!["Alice".into()],
        };
        let mut board = ScoreboardBuilder::new().team(team("red")).build();
        assert_eq!(board.get_entity_team("Alice").unwrap().name, "red");
        board.add_team(&NoTarget, team("blue"));
        assert!(board.get_team("red").unwrap().players.is_empty());
        board.remove_team(&NoTarget, "red");
        let mut settings = team("blue");
        settings.players = vec!["Bob".into()];
        settings.color = Some(NamedColor::Blue);
        board.update_team(&NoTarget, settings);
        let blue = board.get_entity_team("Alice").unwrap();
        assert_eq!(blue.color, Some(NamedColor::Blue));
        assert_eq!(blue.players, ["Alice"]);
        assert!(board.get_entity_team("Bob").is_none());
    }

    #[test]
    fn unknown_statistic_criteria_are_not_registered() {
        let criterion = ObjectiveCriterion::Statistic(StatisticCategory::Custom, -1);
        let mut board = Scoreboard::new();
        board.add_objective(
            &NoTarget,
            ScoreboardObjective::new(
                "bad",
                TextComponent::text("bad"),
                RenderType::Integer,
                None,
                criterion,
            ),
        );
        assert!(board.get_objective("bad").is_none());
    }

    #[test]
    fn bedrock_scoreboard_replay_fits_nethernet_without_compression() -> Result<(), Box<dyn Error>>
    {
        use pumpkin_protocol::bedrock::packet_encoder::BedrockBatchEncoder;

        let mut board = BedrockScoreboardBuilder::new().objective(
            "kills",
            "Kills",
            BedrockSortOrder::Ascending,
        );
        for value in 0..60 {
            board = board.score(format!("{value}{}", "é".repeat(16_000)), "kills", value);
        }
        let packets = board.build().objective_packets("kills");
        let [
            BedrockObjectivePacket::Remove(_),
            BedrockObjectivePacket::Display(_),
            batches @ ..,
        ] = packets.as_slice()
        else {
            return Err("expected the replay to open with removal and display packets".into());
        };
        assert!(batches.len() > 1);
        let mut encoder = BedrockBatchEncoder::new();
        encoder.set_compression((0, 0));
        let mut scores = Vec::new();
        for packet in batches {
            let BedrockObjectivePacket::Scores(batch) = packet else {
                return Err("expected a score batch after the display".into());
            };
            let mut frame = Vec::new();
            encoder.write_packet(batch, &mut frame)?;
            assert!(frame.len() - 1 <= MAX_FRAME_SIZE);
            scores.extend(batch.entries.iter().filter_map(|entry| match entry {
                ScoreInfo::ChangeFakePlayer { score_value, .. } => Some(*score_value),
                _ => None,
            }));
        }
        scores.sort_unstable();
        assert!(scores.into_iter().eq(0..60));
        Ok(())
    }

    #[test]
    fn bedrock_row_ids_survive_updates_and_distinguish_objectives() {
        let ScoreInfo::ChangeFakePlayer {
            scoreboard_id: original_scoreboard_id,
            objective_name: original_objective_name,
            score_value: original_score_value,
            fake_player_name: original_fake_player_name,
        } = bedrock_score_entry("§fOnline players: 12", "voxel_board", 7)
        else {
            panic!("expected ScoreInfo::ChangeFakePlayer");
        };

        let name = String::from("§fOnline players: 12");

        let ScoreInfo::ChangeFakePlayer {
            scoreboard_id: updated_scoreboard_id,
            ..
        } = bedrock_score_entry(&name, "voxel_board", 6)
        else {
            panic!("expected ScoreInfo::ChangeFakePlayer");
        };

        let ScoreInfo::ChangeFakePlayer {
            scoreboard_id: removed_scoreboard_id,
            ..
        } = bedrock_score_entry(&name, "voxel_board", 0)
        else {
            panic!("expected ScoreInfo::ChangeFakePlayer");
        };

        let ScoreInfo::ChangeFakePlayer {
            scoreboard_id: other_board_scoreboard_id,
            ..
        } = bedrock_score_entry(&name, "other_board", 7)
        else {
            panic!("expected ScoreInfo::ChangeFakePlayer");
        };

        let ScoreInfo::ChangeFakePlayer {
            scoreboard_id: other_name_scoreboard_id,
            ..
        } = bedrock_score_entry("§fRank: None", "voxel_board", 7)
        else {
            panic!("expected ScoreInfo::ChangeFakePlayer");
        };

        assert_eq!(original_scoreboard_id, updated_scoreboard_id);
        assert_eq!(original_scoreboard_id, removed_scoreboard_id);
        assert_ne!(original_scoreboard_id, other_board_scoreboard_id);
        assert_ne!(original_scoreboard_id, other_name_scoreboard_id);
        assert_eq!(original_objective_name, "voxel_board");
        assert_eq!(original_fake_player_name, name);
        assert_eq!(original_score_value, 7);
    }

    #[test]
    fn bedrock_objective_refresh_restores_rows_after_all_displays() -> Result<(), Box<dyn Error>> {
        let rows = [
            ("§0", 8),
            ("§fOnline players: 12", 7),
            ("§2", 6),
            ("§fRank: §4Owner", 5),
            ("§fPing: 0 ms", 4),
            ("§5", 3),
            ("§fWebsite and IP:", 2),
            ("§evxl.gg", 1),
        ];
        let mut board = BedrockScoreboardBuilder::new()
            .objective("voxel_board", "Voxel Network", BedrockSortOrder::Descending)
            .objective("other", "Other board", BedrockSortOrder::Ascending)
            .display_slot(BedrockDisplaySlot::Sidebar, "voxel_board")
            .display_slot(BedrockDisplaySlot::PlayerList, "voxel_board")
            .score("unrelated", "other", 99)
            .build();
        for (name, value) in rows {
            board
                .scores
                .insert((name.into(), "voxel_board".into()), value);
        }
        let scores = board.scores.clone();
        let mut previous_ids = None;
        for title in [
            "§b§lVoxel Network",
            "§f§lVoxel Network",
            "§b§lVoxel Network",
        ] {
            board
                .objectives
                .get_mut("voxel_board")
                .ok_or("Missing objective")?
                .display_name = title.into();
            let packets = board.objective_packets("voxel_board");
            let [
                BedrockObjectivePacket::Remove(remove),
                BedrockObjectivePacket::Display(first),
                BedrockObjectivePacket::Display(second),
                BedrockObjectivePacket::Scores(scores),
            ] = packets.as_slice()
            else {
                return Err("Expected remove, both displays, then restored scores".into());
            };
            assert_eq!(remove.objective_name, "voxel_board");
            let mut slots = [
                first.display_slot_name.as_str(),
                second.display_slot_name.as_str(),
            ];
            slots.sort_unstable();
            assert_eq!(slots, ["list", "sidebar"]);
            for display in [first, second] {
                assert_eq!(display.objective_name, "voxel_board");
                assert_eq!(display.objective_display_name, title);
                assert_eq!(display.sort_order, 1);
            }
            assert_eq!(scores.entries.len(), rows.len());
            let mut ids = FxHashMap::default();
            for entry in &scores.entries {
                let ScoreInfo::ChangeFakePlayer {
                    scoreboard_id,
                    objective_name,
                    score_value,
                    fake_player_name,
                    ..
                } = entry
                else {
                    return Err("Expected a fake player score row".into());
                };
                assert_eq!(objective_name, "voxel_board");
                let expected = rows
                    .iter()
                    .find(|(name, _)| *name == fake_player_name)
                    .ok_or("Unexpected score row")?;
                assert_eq!(*score_value, expected.1);
                ids.insert(fake_player_name.clone(), *scoreboard_id);
            }
            if let Some(previous) = previous_ids {
                assert_eq!(ids, previous);
            }
            previous_ids = Some(ids);
        }
        assert_eq!(board.scores, scores);
        Ok(())
    }

    #[test]
    fn unassigned_bedrock_objective_preserves_an_occupied_sidebar() {
        let mut board = BedrockScoreboardBuilder::new()
            .objective("displayed", "Displayed", BedrockSortOrder::Ascending)
            .objective("unassigned", "Unassigned", BedrockSortOrder::Ascending)
            .build();

        assert!(board.objective_packets("displayed").iter().any(|packet| {
            matches!(packet, BedrockObjectivePacket::Display(display) if display.display_slot_name == "sidebar")
        }));

        board
            .display_slots
            .insert(BedrockDisplaySlot::Sidebar, "displayed".into());
        assert!(
            !board
                .objective_packets("unassigned")
                .iter()
                .any(|packet| { matches!(packet, BedrockObjectivePacket::Display(_)) })
        );
    }

    #[test]
    fn implicit_bedrock_sidebar_survives_updates_replay_and_explicit_clear() {
        fn displayed_names(board: &BedrockScoreboard) -> Vec<String> {
            board
                .objectives
                .keys()
                .flat_map(|name| board.objective_packets(name))
                .filter_map(|packet| match packet {
                    BedrockObjectivePacket::Display(display) => Some(display.objective_name),
                    _ => None,
                })
                .collect()
        }

        let mut board = BedrockScoreboardBuilder::new()
            .objective("first", "First", BedrockSortOrder::Ascending)
            .objective("second", "Second", BedrockSortOrder::Ascending)
            .build();
        assert_eq!(displayed_names(&board), ["first"]);
        assert!(board.display_slots.is_empty());
        board.insert_objective(BedrockObjective {
            name: "second".into(),
            display_name: "Updated".into(),
            sort_order: BedrockSortOrder::Descending,
        });
        assert_eq!(displayed_names(&board.clone()), ["first"]);
        board.set_display_slot(BedrockDisplaySlot::Sidebar, Some("second"));
        assert_eq!(displayed_names(&board), ["second"]);
        board.set_display_slot(BedrockDisplaySlot::Sidebar, None);
        board.insert_objective(BedrockObjective {
            name: "third".into(),
            display_name: "Third".into(),
            sort_order: BedrockSortOrder::Ascending,
        });
        assert!(displayed_names(&board.clone()).is_empty());
        assert!(board.display_slots.is_empty());

        let list_only = BedrockScoreboardBuilder::new()
            .objective("list", "List", BedrockSortOrder::Ascending)
            .display_slot(BedrockDisplaySlot::PlayerList, "list")
            .build();
        let slots: Vec<_> = list_only
            .objective_packets("list")
            .into_iter()
            .filter_map(|packet| match packet {
                BedrockObjectivePacket::Display(display) => Some(display.display_slot_name),
                _ => None,
            })
            .collect();
        assert_eq!(slots, ["list"]);
    }
}
