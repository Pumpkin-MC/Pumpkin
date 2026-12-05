use rustc_hash::FxHashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use pumpkin_data::scoreboard::ScoreboardDisplaySlot;
use pumpkin_protocol::{
    BClientPacket, ClientPacket, NumberFormat,
    bedrock::client::{
        remove_objective::CRemoveObjective as BRemoveObjective,
        set_display_objective::CSetDisplayObjective as BSetDisplayObjective,
        set_score::{CSetScore as BSetScore, ScoreEntry as BScoreEntry},
    },
    codec::var_int::VarInt,
    java::client::play::{
        CDisplayObjective, CResetScore, CSetPlayerTeam, CUpdateObjectives, CUpdateScore, Mode,
        RenderType, TeamMethod, TeamParameters,
    },
};
use pumpkin_util::text::{TextComponent, color::NamedColor};
use tracing::warn;

use super::World;
use crate::{
    entity::player::{CustomScoreboard, Player},
    net::{ClientPlatform, bedrock::BedrockClient},
    server::Server,
};

#[cfg(test)]
mod server_tests;

pub trait ScoreboardTarget: Send + Sync {
    fn send_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        je_packet: &J,
        be_packet: &B,
    );
    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J);
    /// Called once `players` have left a team of the scoreboard this target shows. It runs
    /// after the packet that takes them out, which a client has to get first.
    fn left_team(&self, _players: &[String]) {}
}

/// On Java clients, the team of the players that have no team while
/// `collisions.player_collisions` is off.
///
/// Its rule `pushOwnTeam` stops pushes between its members only: mobs and members of other
/// teams still push them. No [`Scoreboard`] holds it, so `/team list` does not show it and it
/// is never saved, and `/team` cannot name it because of the `:`.
pub const NO_COLLISION_TEAM: &str = "pumpkin:no_push";

/// Whether a scoreboard of the player's own has `name` in a team. On that player's client
/// `name` stays there.
fn in_own_team(custom: Option<&CustomScoreboard>, name: &str) -> bool {
    matches!(custom, Some(CustomScoreboard::Java(own)) if own.get_entity_team(name).is_some())
}

impl Server {
    /// With `collisions.player_collisions` off, sends a joining player's Java client
    /// [`NO_COLLISION_TEAM`] with the other players that have no team, and adds the player to
    /// it on every Java client if it has none.
    pub(crate) fn send_no_collision_team(&self, player: &Player) {
        if self.advanced_config.collisions.player_collisions {
            return;
        }
        let name = &player.gameprofile.name;
        if let ClientPlatform::Java(client) = player.client.as_ref() {
            // Named after itself, with no color, prefix or suffix. Friendly fire stays on and
            // seeFriendlyInvisibles off, so an invisible member stays invisible to the others,
            // as without a team.
            let display_name = TextComponent::text(NO_COLLISION_TEAM);
            let empty = TextComponent::empty();
            // Held until the packet is queued. A team of the player's own scoreboard keeps
            // its members on that client.
            let (custom, scoreboard) = self.lock_scoreboards(player);
            let members: Vec<String> = self
                .players
                .load()
                .iter()
                .map(|other| &other.gameprofile.name)
                .filter(|other| *other != name && scoreboard.get_entity_team(other).is_none())
                .filter(|other| !in_own_team(custom.as_ref(), other))
                .cloned()
                .collect();
            client.try_send_packet(&CSetPlayerTeam {
                team_name: NO_COLLISION_TEAM.to_string(),
                method: TeamMethod::Create,
                parameters: Some(TeamParameters {
                    display_name: &display_name,
                    options: Team::ALLOW_FRIENDLY_FIRE,
                    nametag_visibility: NameTagVisibility::Always.to_str(),
                    collision_rule: CollisionRule::PushOwnTeam.to_str(),
                    color: TeamParameters::RESET_COLOR,
                    player_prefix: &empty,
                    player_suffix: &empty,
                }),
                players: members.into(),
            });
        }
        self.add_to_no_collision_team(std::slice::from_ref(name));
    }

    /// Tells the Java clients that those of `names` who are players of the server and have
    /// no team are in [`NO_COLLISION_TEAM`].
    fn add_to_no_collision_team(&self, names: &[String]) {
        let players = self.players.load();
        // Mobs are in teams under their UUID. They stay out and keep colliding with players.
        let names: Vec<&String> = names
            .iter()
            .filter(|name| players.iter().any(|p| p.gameprofile.name == **name))
            .collect();
        if names.is_empty() {
            return;
        }
        for viewer in players.iter() {
            let ClientPlatform::Java(client) = viewer.client.as_ref() else {
                continue;
            };
            // Held until the packet is queued: a change to either scoreboard is then seen
            // here or sent after this packet. A team of the viewer's own scoreboard keeps its
            // members on that client.
            let (custom, scoreboard) = self.lock_scoreboards(viewer);
            let members: Vec<String> = names
                .iter()
                .copied()
                .filter(|name| scoreboard.get_entity_team(name).is_none())
                .filter(|name| !in_own_team(custom.as_ref(), name))
                .cloned()
                .collect();
            if !members.is_empty() {
                client.try_send_packet(&CSetPlayerTeam {
                    team_name: NO_COLLISION_TEAM.to_string(),
                    method: TeamMethod::AddPlayers,
                    parameters: None,
                    players: members.into(),
                });
            }
        }
    }

    /// Locks a player's own scoreboard, then the server's. Whoever holds both takes them in
    /// this order.
    fn lock_scoreboards<'a>(
        &'a self,
        player: &'a Player,
    ) -> (
        std::sync::MutexGuard<'a, Option<CustomScoreboard>>,
        std::sync::MutexGuard<'a, Scoreboard>,
    ) {
        let custom = player
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let scoreboard = self
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (custom, scoreboard)
    }
}

/// A world's scoreboard is the server's, so its changes go to the players of every world.
impl ScoreboardTarget for World {
    fn send_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        if let Some(server) = self.server.upgrade() {
            server.send_editioned(je_packet, be_packet);
        }
    }

    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        if let Some(server) = self.server.upgrade() {
            server.send_je(je_packet);
        }
    }

    fn left_team(&self, players: &[String]) {
        let Some(server) = self.server.upgrade() else {
            return;
        };
        if server.advanced_config.collisions.player_collisions {
            return;
        }
        // The caller holds the server's scoreboard, which is locked after a player's own, so
        // the players join the team from a task once it is free.
        let players = players.to_vec();
        let task_server = server.clone();
        server.spawn_task(async move { task_server.add_to_no_collision_team(&players) });
    }
}

impl<T: ScoreboardTarget + ?Sized> ScoreboardTarget for &T {
    fn send_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        (*self).send_editioned(je_packet, be_packet);
    }

    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        (*self).send_je(je_packet);
    }

    fn left_team(&self, players: &[String]) {
        (*self).left_team(players);
    }
}

impl ScoreboardTarget for std::sync::Arc<World> {
    fn send_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        (**self).send_editioned(je_packet, be_packet);
    }

    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        (**self).send_je(je_packet);
    }

    fn left_team(&self, players: &[String]) {
        (**self).left_team(players);
    }
}

impl ScoreboardTarget for Player {
    fn send_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        self.try_enqueue_packet_editioned(je_packet, be_packet);
    }

    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        self.try_send_client_packet(je_packet);
    }
}

impl ScoreboardTarget for std::sync::Arc<Player> {
    fn send_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        self.try_enqueue_packet_editioned(je_packet, be_packet);
    }

    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        self.try_send_client_packet(je_packet);
    }
}

pub struct NoTarget;

impl ScoreboardTarget for NoTarget {
    fn send_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        _je_packet: &J,
        _be_packet: &B,
    ) {
    }

    fn send_je<J: ClientPacket + Sync>(&self, _je_packet: &J) {}
}

/// Every player of the server, as vanilla's `ServerScoreboard` sends with
/// `PlayerList.broadcastAll`.
impl ScoreboardTarget for Server {
    fn send_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        let players = self.players.load();
        World::broadcast_java_players(je_packet, players.iter());
        World::broadcast_bedrock_grouped(
            be_packet,
            players.iter().filter_map(|player| player.client.bedrock()),
        );
    }

    fn send_je<J: ClientPacket + Sync>(&self, je_packet: &J) {
        World::broadcast_java_players(je_packet, self.players.load().iter());
    }

    fn left_team(&self, players: &[String]) {
        // The task needs an `Arc` of the server, which each world can upgrade to.
        if let Some(world) = self.worlds.load().first() {
            world.left_team(players);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Scoreboard {
    objectives: FxHashMap<String, ScoreboardObjective>,
    display_slots: FxHashMap<ScoreboardDisplaySlot, String>,
    scores: FxHashMap<String, FxHashMap<String, ScoreboardScore>>,
    teams: FxHashMap<String, Team>,
}

impl Scoreboard {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub const fn get_objectives(&self) -> &FxHashMap<String, ScoreboardObjective> {
        &self.objectives
    }

    #[must_use]
    pub fn get_objective(&self, name: &str) -> Option<&ScoreboardObjective> {
        self.objectives.get(name)
    }

    pub fn get_objective_mut(&mut self, name: &str) -> Option<&mut ScoreboardObjective> {
        self.objectives.get_mut(name)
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

    #[must_use]
    pub const fn get_teams(&self) -> &FxHashMap<String, Team> {
        &self.teams
    }

    #[must_use]
    pub fn get_team(&self, name: &str) -> Option<&Team> {
        self.teams.get(name)
    }

    pub fn get_team_mut(&mut self, name: &str) -> Option<&mut Team> {
        self.teams.get_mut(name)
    }

    #[must_use]
    pub fn get_entity_team(&self, entity_name: &str) -> Option<&Team> {
        self.teams
            .values()
            .find(|team| team.players.iter().any(|p| p == entity_name))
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

        let je_update = CUpdateObjectives::new(
            objective.name.clone(),
            Mode::Add,
            objective.display_name.clone(),
            objective.render_type,
            objective.number_format.clone(),
        );

        let be_update = BSetDisplayObjective {
            display_slot_name: "sidebar".to_string(), // Default to sidebar
            objective_name: objective.name.clone(),
            objective_display_name: objective.display_name.clone().get_text(),
            criteria_name: "dummy".to_string(),
            sort_order: VarInt(0),
        };

        target.send_editioned(&je_update, &be_update);

        self.objectives.insert(objective.name.clone(), objective);
    }

    pub fn update_objective(
        &mut self,
        target: &impl ScoreboardTarget,
        objective: ScoreboardObjective,
    ) {
        if !self.objectives.contains_key(&objective.name) {
            warn!(
                "Tried to update an objective which does not exist: {}",
                &objective.name
            );
            return;
        }

        let je_update = CUpdateObjectives::new(
            objective.name.clone(),
            Mode::Update,
            objective.display_name.clone(),
            objective.render_type,
            objective.number_format.clone(),
        );

        let be_update = BSetDisplayObjective {
            display_slot_name: "sidebar".to_string(),
            objective_name: objective.name.clone(),
            objective_display_name: objective.display_name.clone().get_text(),
            criteria_name: "dummy".to_string(),
            sort_order: VarInt(0),
        };

        target.send_editioned(&je_update, &be_update);

        self.objectives.insert(objective.name.clone(), objective);
    }

    pub fn set_display_objective(
        &mut self,
        target: &impl ScoreboardTarget,
        slot: ScoreboardDisplaySlot,
        objective_name: Option<&str>,
    ) {
        let slot_str = match slot {
            ScoreboardDisplaySlot::List => "list",
            ScoreboardDisplaySlot::BelowName => "belowname",
            _ => "sidebar",
        };

        let obj_name_str = objective_name.unwrap_or("");

        let display_name = objective_name
            .and_then(|name| self.objectives.get(name))
            .map_or_else(
                || obj_name_str.to_string(),
                |o| o.display_name.clone().get_text(),
            );

        let je_display = CDisplayObjective::new(slot, obj_name_str.to_string());
        let be_display = BSetDisplayObjective {
            display_slot_name: slot_str.to_string(),
            objective_name: obj_name_str.to_string(),
            objective_display_name: display_name,
            criteria_name: "dummy".to_string(),
            sort_order: VarInt(0),
        };

        target.send_editioned(&je_display, &be_display);

        if let Some(name) = objective_name {
            self.display_slots.insert(slot, name.to_string());
        } else {
            self.display_slots.remove(&slot);
        }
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

        let je_packet = CUpdateObjectives::new(
            name.to_string(),
            Mode::Remove,
            TextComponent::empty(),
            RenderType::Integer,
            None,
        );

        let be_packet = BRemoveObjective {
            objective_name: name.to_string(),
        };

        target.send_editioned(&je_packet, &be_packet);

        self.objectives.remove(name);
        self.scores.remove(name);
        self.display_slots.retain(|_, obj| obj != name);
    }

    pub fn update_score(&mut self, target: &impl ScoreboardTarget, score: ScoreboardScore) {
        if !self.objectives.contains_key(&score.objective_name) {
            warn!(
                "Tried to place a score into an objective which does not exist: {}",
                &score.objective_name
            );
            return;
        }

        let je_packet = CUpdateScore::new(
            score.entity_name.clone(),
            score.objective_name.clone(),
            score.value,
            score.display_name.clone(),
            score.number_format.clone(),
        );

        let be_packet = BSetScore {
            action: VarInt(0), // Change
            entries: vec![bedrock_score_entry(
                &score.entity_name,
                &score.objective_name,
                score.value.0,
            )],
        };

        target.send_editioned(&je_packet, &be_packet);

        self.scores
            .entry(score.objective_name.clone())
            .or_default()
            .insert(score.entity_name.clone(), score);
    }

    pub fn set_score_value(
        &mut self,
        target: &impl ScoreboardTarget,
        entity_name: impl Into<String>,
        objective_name: impl Into<String>,
        value: i32,
    ) {
        let entity_s = entity_name.into();
        let obj_s = objective_name.into();
        let existing = self.get_score(&entity_s, &obj_s).cloned();
        let score = ScoreboardScore {
            entity_name: entity_s,
            objective_name: obj_s,
            value: VarInt(value),
            display_name: existing.as_ref().and_then(|s| s.display_name.clone()),
            number_format: existing.as_ref().and_then(|s| s.number_format.clone()),
            locked: existing.as_ref().is_none_or(|s| s.locked),
        };
        self.update_score(target, score);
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
        let je_packet = CResetScore::new(entity_name.to_string(), Some(objective_name.to_string()));

        let be_packet = BSetScore {
            action: VarInt(1), // Remove
            entries: vec![bedrock_score_entry(entity_name, objective_name, 0)],
        };

        target.send_editioned(&je_packet, &be_packet);

        if let Some(objective_scores) = self.scores.get_mut(objective_name) {
            objective_scores.remove(entity_name);
        }
    }

    pub fn reset_scores_for_entity(&mut self, target: &impl ScoreboardTarget, entity_name: &str) {
        let je_packet = CResetScore::new(entity_name.to_string(), None);

        let mut be_entries = Vec::new();
        for (obj_name, obj_scores) in &self.scores {
            if obj_scores.contains_key(entity_name) {
                be_entries.push(bedrock_score_entry(entity_name, obj_name, 0));
            }
        }

        let be_packet = BSetScore {
            action: VarInt(1), // Remove
            entries: be_entries,
        };

        target.send_editioned(&je_packet, &be_packet);

        for obj_scores in self.scores.values_mut() {
            obj_scores.remove(entity_name);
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
            color: team.color as i32,
            player_prefix: &team.player_prefix,
            player_suffix: &team.player_suffix,
        };

        target.send_je(&CSetPlayerTeam {
            team_name: team.name.clone(),
            method: TeamMethod::Create,
            parameters: Some(parameters),
            players: team.players.clone().into(),
        });

        self.teams.insert(team.name.clone(), team);
    }

    pub fn create_team(&mut self, target: &impl ScoreboardTarget, team: Team) {
        self.add_team(target, team);
    }

    pub fn update_team(&mut self, target: &impl ScoreboardTarget, team: Team) {
        if !self.teams.contains_key(&team.name) {
            warn!("Tried to update Team which does not exist, {}", team.name);
            return;
        }

        let parameters = TeamParameters {
            display_name: &team.display_name,
            options: team.options,
            nametag_visibility: team.nametag_visibility.to_str(),
            collision_rule: team.collision_rule.to_str(),
            color: team.color as i32,
            player_prefix: &team.player_prefix,
            player_suffix: &team.player_suffix,
        };

        target.send_je(&CSetPlayerTeam {
            team_name: team.name.clone(),
            method: TeamMethod::Update,
            parameters: Some(parameters),
            players: Box::new([]),
        });

        self.teams.insert(team.name.clone(), team);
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
            target.left_team(&team.players);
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
            team.players.push(player.clone());
            target.send_je(&CSetPlayerTeam {
                team_name: team_name.to_string(),
                method: TeamMethod::AddPlayers,
                parameters: None,
                players: vec![player].into(),
            });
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
        target.left_team(&[player.to_string()]);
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
        target.left_team(&players_to_remove);
    }

    pub fn send_to_player(&self, player: &Player) {
        for objective in self.objectives.values() {
            let je_update = CUpdateObjectives::new(
                objective.name.clone(),
                Mode::Add,
                objective.display_name.clone(),
                objective.render_type,
                objective.number_format.clone(),
            );
            let be_update = BSetDisplayObjective {
                display_slot_name: "sidebar".to_string(),
                objective_name: objective.name.clone(),
                objective_display_name: objective.display_name.clone().get_text(),
                criteria_name: "dummy".to_string(),
                sort_order: VarInt(0),
            };
            player.try_enqueue_packet_editioned(&je_update, &be_update);
        }

        for (slot, objective_name) in &self.display_slots {
            let slot_str = match slot {
                ScoreboardDisplaySlot::List => "list",
                ScoreboardDisplaySlot::BelowName => "belowname",
                _ => "sidebar",
            };
            let display_name = self.objectives.get(objective_name).map_or_else(
                || objective_name.clone(),
                |o| o.display_name.clone().get_text(),
            );
            let je_display = CDisplayObjective::new(*slot, objective_name.clone());
            let be_display = BSetDisplayObjective {
                display_slot_name: slot_str.to_string(),
                objective_name: objective_name.clone(),
                objective_display_name: display_name,
                criteria_name: "dummy".to_string(),
                sort_order: VarInt(0),
            };
            player.try_enqueue_packet_editioned(&je_display, &be_display);
        }

        for objective_scores in self.scores.values() {
            for score in objective_scores.values() {
                let je_packet = CUpdateScore::new(
                    score.entity_name.clone(),
                    score.objective_name.clone(),
                    score.value,
                    score.display_name.clone(),
                    score.number_format.clone(),
                );
                let be_packet = BSetScore {
                    action: VarInt(0),
                    entries: vec![bedrock_score_entry(
                        &score.entity_name,
                        &score.objective_name,
                        score.value.0,
                    )],
                };
                player.try_enqueue_packet_editioned(&je_packet, &be_packet);
            }
        }

        for team in self.teams.values() {
            let parameters = TeamParameters {
                display_name: &team.display_name,
                options: team.options,
                nametag_visibility: team.nametag_visibility.to_str(),
                collision_rule: team.collision_rule.to_str(),
                color: team.color as i32,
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
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScoreboardObjective {
    pub name: String,
    pub display_name: TextComponent,
    pub render_type: RenderType,
    pub number_format: Option<NumberFormat>,
    pub criterion: String,
}

impl ScoreboardObjective {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        display_name: TextComponent,
        render_type: RenderType,
        number_format: Option<NumberFormat>,
        criterion: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            display_name,
            render_type,
            number_format,
            criterion: criterion.into(),
        }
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
    pub color: NamedColor,
    pub player_prefix: TextComponent,
    pub player_suffix: TextComponent,
    pub players: Vec<String>,
}

impl Team {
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

fn bedrock_score_entry(entity_name: &str, objective_name: &str, value: i32) -> BScoreEntry {
    // IDs must survive string reallocations, score changes and scoreboard replay.
    let mut hasher = DefaultHasher::new();
    (entity_name, objective_name).hash(&mut hasher);
    BScoreEntry {
        scoreboard_id: i64::from_ne_bytes(hasher.finish().to_ne_bytes()),
        objective_name: objective_name.to_owned(),
        score: VarInt(value),
        entry_type: VarInt(3), // Fake player / Literal
        entity_unique_id: 0,
        custom_name: entity_name.to_owned(),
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
            Self::Remove(packet) => client.try_enqueue_client_packet(packet),
            Self::Display(packet) => client.try_enqueue_client_packet(packet),
            Self::Scores(packet) => client.try_enqueue_client_packet(packet),
        }
    }
}

impl BedrockScoreboard {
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
                sort_order: VarInt(match objective.map(|objective| objective.sort_order) {
                    Some(BedrockSortOrder::Descending) => 1,
                    _ => 0,
                }),
            }));
        }
        packets.push(BedrockObjectivePacket::Scores(BSetScore {
            action: VarInt(0),
            entries: self
                .scores
                .iter()
                .filter(|((_, objective_name), _)| objective_name == name)
                .map(|((entity, objective), value)| bedrock_score_entry(entity, objective, *value))
                .collect(),
        }));
        packets
    }

    pub fn add_objective(&mut self, player: &Player, objective: BedrockObjective) {
        self.set_objective(player, objective, Mode::Add);
    }

    pub fn update_objective(&mut self, player: &Player, objective: BedrockObjective) {
        self.set_objective(player, objective, Mode::Update);
    }

    fn set_objective(&mut self, player: &Player, objective: BedrockObjective, mode: Mode) {
        player.try_send_client_packet(&CUpdateObjectives::new(
            objective.name.clone(),
            mode,
            TextComponent::text(objective.display_name.clone()),
            RenderType::Integer,
            None,
        ));
        let name = self.insert_objective(objective);
        if let Some(client) = player.client.bedrock() {
            for packet in self.objective_packets(&name) {
                packet.send(client);
            }
        }
    }

    pub fn remove_objective(&mut self, player: &Player, name: &str) {
        let be_remove = BRemoveObjective {
            objective_name: name.to_string(),
        };
        player.try_enqueue_packet_editioned(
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
        player.try_send_client_packet(&CDisplayObjective::new(
            match slot {
                BedrockDisplaySlot::PlayerList => ScoreboardDisplaySlot::List,
                BedrockDisplaySlot::Sidebar => ScoreboardDisplaySlot::Sidebar,
                BedrockDisplaySlot::BelowName => ScoreboardDisplaySlot::BelowName,
            },
            objective_name.unwrap_or("").to_owned(),
        ));

        self.set_display_slot(slot, objective_name);
        if let Some(name) = objective_name {
            if let Some(client) = player.client.bedrock() {
                for packet in self.objective_packets(name) {
                    packet.send(client);
                }
            }
        } else if let Some(client) = player.client.bedrock() {
            client.try_enqueue_client_packet(&BSetDisplayObjective {
                display_slot_name: slot.to_str().to_owned(),
                objective_name: String::new(),
                objective_display_name: String::new(),
                criteria_name: "dummy".to_owned(),
                sort_order: VarInt(0),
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
            action: VarInt(0),
            entries: vec![bedrock_score_entry(entity_name, objective_name, value)],
        };
        player.try_enqueue_packet_editioned(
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
            action: VarInt(1),
            entries: vec![bedrock_score_entry(entity_name, objective_name, 0)],
        };
        player.try_enqueue_packet_editioned(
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
            action: VarInt(1),
            entries: self
                .scores
                .iter()
                .filter(|((entity, _), _)| entity == entity_name)
                .map(|((entity, objective), value)| bedrock_score_entry(entity, objective, *value))
                .collect(),
        };
        player.try_enqueue_packet_editioned(
            &pumpkin_protocol::java::client::play::CResetScore::new(entity_name.to_string(), None),
            &be_score,
        );
        self.scores.retain(|(entity, _), _| entity != entity_name);
    }

    pub fn send_to_player(&self, player: &Player) {
        if let Some(client) = player.client.bedrock() {
            for name in self.objectives.keys() {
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
            "dummy",
        );
        self.scoreboard.objectives.insert(obj.name.clone(), obj);
        self
    }

    #[must_use]
    pub fn objective_with_render(
        mut self,
        name: impl Into<String>,
        display_name: TextComponent,
        render_type: RenderType,
    ) -> Self {
        let obj = ScoreboardObjective::new(name.into(), display_name, render_type, None, "dummy");
        self.scoreboard.objectives.insert(obj.name.clone(), obj);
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
        let score =
            ScoreboardScore::new(entity_s.clone(), obj_s.clone(), VarInt(value), None, None);
        self.scoreboard
            .scores
            .entry(entity_s)
            .or_default()
            .insert(obj_s, score);
        self
    }

    #[must_use]
    pub fn team(mut self, team: Team) -> Self {
        self.scoreboard.teams.insert(team.name.clone(), team);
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

    use super::*;

    #[test]
    fn bedrock_row_ids_survive_updates_and_distinguish_objectives() {
        let original = bedrock_score_entry("§fOnline players: 12", "voxel_board", 7);
        let name = String::from("§fOnline players: 12");
        let updated = bedrock_score_entry(&name, "voxel_board", 6);
        let removed = bedrock_score_entry(&name, "voxel_board", 0);
        assert_eq!(original.scoreboard_id, updated.scoreboard_id);
        assert_eq!(original.scoreboard_id, removed.scoreboard_id);
        assert_ne!(
            original.scoreboard_id,
            bedrock_score_entry(&name, "other_board", 7).scoreboard_id
        );
        assert_ne!(
            original.scoreboard_id,
            bedrock_score_entry("§fRank: None", "voxel_board", 7).scoreboard_id
        );
        assert_eq!(original.objective_name, "voxel_board");
        assert_eq!(original.custom_name, name);
        assert_eq!(original.score.0, 7);
        assert_eq!(original.entry_type.0, 3);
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
                assert_eq!(display.sort_order.0, 1);
            }
            assert_eq!(scores.action.0, 0);
            assert_eq!(scores.entries.len(), rows.len());
            let mut ids = FxHashMap::default();
            for entry in &scores.entries {
                assert_eq!(entry.objective_name, "voxel_board");
                let expected = rows
                    .iter()
                    .find(|(name, _)| *name == entry.custom_name)
                    .ok_or("Unexpected score row")?;
                assert_eq!(entry.score.0, expected.1);
                assert_eq!(entry.entry_type.0, 3);
                ids.insert(entry.custom_name.clone(), entry.scoreboard_id);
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
