use crate::HostResult;
use pumpkin_core::{
    entity::player::{CustomScoreboard, Player},
    world::{
        World,
        scoreboard::{self as board, ScoreboardTarget, Team},
    },
};
use pumpkin_macros::api;
use pumpkin_protocol::{BClientPacket, ClientPacket};
use ref_cast::RefCast;
use std::sync::{Arc, PoisonError};

pub const API_SINCE: &str = "0.1.0";

const ALLOW_FRIENDLY_FIRE: i8 = 0x01;
const SEE_FRIENDLY_INVISIBLES: i8 = 0x02;

#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;
#[api(import = "common", name = "named-color")]
pub type NamedColor = crate::text::NamedColor;

/// How the client draws an objective score.
#[api(mirror = "pumpkin_protocol::java::client::play::RenderType")]
#[derive(Clone, Copy)]
pub enum RenderType {
    Integer,
    Hearts,
}

/// Overrides the displayed score without changing its numeric value.
#[api]
pub enum NumberFormat {
    /// Hide the numeric value.
    Blank,
    /// Show the supplied text instead of the value.
    Fixed(TextComponent),
}

impl From<NumberFormat> for pumpkin_protocol::NumberFormat {
    fn from(value: NumberFormat) -> Self {
        match value {
            NumberFormat::Blank => Self::Blank,
            NumberFormat::Fixed(text) => Self::Fixed(text),
        }
    }
}

/// Display location, including sidebars visible only to a team color.
#[api]
#[derive(Clone, Copy)]
pub enum DisplaySlot {
    PlayerList,
    Sidebar,
    BelowName,
    SidebarTeamBlack,
    SidebarTeamDarkBlue,
    SidebarTeamDarkGreen,
    SidebarTeamDarkAqua,
    SidebarTeamDarkRed,
    SidebarTeamDarkPurple,
    SidebarTeamGold,
    SidebarTeamGray,
    SidebarTeamDarkGray,
    SidebarTeamBlue,
    SidebarTeamGreen,
    SidebarTeamAqua,
    SidebarTeamRed,
    SidebarTeamLightPurple,
    SidebarTeamYellow,
    SidebarTeamWhite,
}

impl From<DisplaySlot> for pumpkin_data::scoreboard::ScoreboardDisplaySlot {
    fn from(value: DisplaySlot) -> Self {
        match value {
            DisplaySlot::PlayerList => Self::List,
            DisplaySlot::Sidebar => Self::Sidebar,
            DisplaySlot::BelowName => Self::BelowName,
            DisplaySlot::SidebarTeamBlack => Self::TeamBlack,
            DisplaySlot::SidebarTeamDarkBlue => Self::TeamDarkBlue,
            DisplaySlot::SidebarTeamDarkGreen => Self::TeamDarkGreen,
            DisplaySlot::SidebarTeamDarkAqua => Self::TeamDarkAqua,
            DisplaySlot::SidebarTeamDarkRed => Self::TeamDarkRed,
            DisplaySlot::SidebarTeamDarkPurple => Self::TeamDarkPurple,
            DisplaySlot::SidebarTeamGold => Self::TeamGold,
            DisplaySlot::SidebarTeamGray => Self::TeamGray,
            DisplaySlot::SidebarTeamDarkGray => Self::TeamDarkGray,
            DisplaySlot::SidebarTeamBlue => Self::TeamBlue,
            DisplaySlot::SidebarTeamGreen => Self::TeamGreen,
            DisplaySlot::SidebarTeamAqua => Self::TeamAqua,
            DisplaySlot::SidebarTeamRed => Self::TeamRed,
            DisplaySlot::SidebarTeamLightPurple => Self::TeamLightPurple,
            DisplaySlot::SidebarTeamYellow => Self::TeamYellow,
            DisplaySlot::SidebarTeamWhite => Self::TeamWhite,
        }
    }
}

/// Which players see team members' name tags.
#[api(structural)]
pub type NametagVisibility = board::NameTagVisibility;

/// Which players team members can push.
#[api(structural)]
pub type CollisionRule = board::CollisionRule;

/// Team presentation and interaction rules. Membership is managed separately.
#[api]
pub struct TeamSettings {
    pub display_name: TextComponent,
    pub friendly_fire: bool,
    pub see_friendly_invisibles: bool,
    pub nametag_visibility: NametagVisibility,
    pub collision_rule: CollisionRule,
    pub color: NamedColor,
    pub prefix: TextComponent,
    pub suffix: TextComponent,
}

impl TeamSettings {
    fn into_team(self, name: String) -> Team {
        Team {
            name,
            players: Vec::new(),
            display_name: self.display_name,
            options: (i8::from(self.friendly_fire) * ALLOW_FRIENDLY_FIRE)
                | (i8::from(self.see_friendly_invisibles) * SEE_FRIENDLY_INVISIBLES),
            nametag_visibility: self.nametag_visibility,
            collision_rule: self.collision_rule,
            color: Some(self.color),
            death_message_visibility: NametagVisibility::Always,
            player_prefix: self.prefix,
            player_suffix: self.suffix,
        }
    }
}

impl From<&Team> for TeamSettings {
    fn from(team: &Team) -> Self {
        Self {
            display_name: team.display_name.clone(),
            friendly_fire: team.is_allow_friendly_fire(),
            see_friendly_invisibles: team.can_see_friendly_invisibles(),
            nametag_visibility: team.nametag_visibility,
            collision_rule: team.collision_rule,
            color: team.color.unwrap_or(NamedColor::White),
            prefix: team.player_prefix.clone(),
            suffix: team.player_suffix.clone(),
        }
    }
}

/// Ordering of scores on a Bedrock objective.
#[api(structural)]
pub type BedrockSortOrder = board::BedrockSortOrder;

/// Display locations supported by Bedrock.
#[api(structural)]
pub type BedrockDisplaySlot = board::BedrockDisplaySlot;

#[derive(Clone)]
pub enum ScoreboardProvider {
    World(Arc<World>),
    Player(Arc<Player>),
}

impl ScoreboardTarget for ScoreboardProvider {
    fn send_je<J: ClientPacket + Sync>(&self, packet: &J) {
        match self {
            Self::World(world) => world.send_je(packet),
            Self::Player(player) => player.send_je(packet),
        }
    }

    fn send_bedrock<B: BClientPacket + Sync>(&self, packet: &B) {
        match self {
            Self::World(world) => world.send_bedrock(packet),
            Self::Player(player) => player.send_bedrock(packet),
        }
    }
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct Scoreboard(pub ScoreboardProvider);

impl<'a> From<&'a ScoreboardProvider> for &'a Scoreboard {
    fn from(source: &'a ScoreboardProvider) -> Self {
        Scoreboard::ref_cast(source)
    }
}

impl Scoreboard {
    // A read or removal must not detach a player from the shared scoreboard.
    fn existing<T: Default>(&self, apply: impl FnOnce(&mut board::Scoreboard) -> T) -> T {
        match &self.0 {
            ScoreboardProvider::World(world) => apply(
                &mut world
                    .scoreboard
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            ),
            ScoreboardProvider::Player(player) => {
                let mut guard = player
                    .custom_scoreboard
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                match guard.as_mut() {
                    Some(CustomScoreboard::Java(sb)) => apply(sb),
                    _ => T::default(),
                }
            }
        }
    }

    fn ensure(&self, apply: impl FnOnce(&mut board::Scoreboard)) -> HostResult<()> {
        match &self.0 {
            ScoreboardProvider::World(world) => apply(
                &mut world
                    .scoreboard
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            ),
            ScoreboardProvider::Player(player) => {
                let mut guard = player.lock_or_create_java_scoreboard();
                let Some(CustomScoreboard::Java(sb)) = guard.as_mut() else {
                    return Err("Invalid scoreboard state");
                };
                apply(sb);
            }
        }
        Ok(())
    }
}

#[api(resource, mapped)]
impl Scoreboard {
    /// Creates a manually scored (dummy) objective. A player handle activates a private board.
    pub fn add_objective(
        &self,
        name: String,
        display_name: TextComponent,
        render_type: RenderType,
        number_format: Option<NumberFormat>,
    ) -> HostResult<()> {
        let objective = board::ScoreboardObjective::new(
            name,
            display_name,
            render_type.into(),
            number_format.map(Into::into),
            board::ObjectiveCriterion::Dummy,
        );
        self.ensure(|sb| sb.add_objective(&self.0, objective))
    }

    /// Updates an objective's display settings.
    pub fn update_objective(
        &self,
        name: &str,
        display_name: TextComponent,
        render_type: RenderType,
        number_format: Option<NumberFormat>,
    ) {
        self.existing(|sb| {
            if let Some(mut objective) = sb.get_objective(name).cloned() {
                objective.display_name = display_name;
                objective.render_type = render_type.into();
                objective.number_format = number_format.map(Into::into);
                sb.update_objective(&self.0, objective);
            }
        });
    }

    /// Removes an objective and its scores.
    pub fn remove_objective(&self, name: &str) {
        self.existing(|sb| sb.remove_objective(&self.0, name));
    }

    /// Shows an objective in the requested display slot.
    pub fn set_display_slot(&self, slot: DisplaySlot, objective_name: &str) -> HostResult<()> {
        self.ensure(|sb| sb.set_display_objective(&self.0, slot.into(), Some(objective_name)))
    }

    /// Hides the objective in this slot without deleting it.
    pub fn clear_display_slot(&self, slot: DisplaySlot) {
        self.existing(|sb| sb.clear_display_objective(&self.0, slot.into()));
    }

    /// Sets a score and its optional display override on an existing board.
    pub fn update_score(
        &self,
        entity_name: String,
        objective_name: String,
        value: i32,
        number_format: Option<NumberFormat>,
    ) {
        let score = board::ScoreboardScore::new(
            entity_name,
            objective_name,
            value.into(),
            None,
            number_format.map(Into::into),
        );
        self.existing(|sb| sb.update_score(&self.0, score));
    }

    /// Adds a delta and returns the new score. A player handle without a private board returns the delta unchanged.
    #[must_use]
    pub fn add_score(&self, entity_name: String, objective_name: String, delta: i32) -> i32 {
        self.existing(|sb| Some(sb.add_score(&self.0, entity_name, objective_name, delta)))
            .unwrap_or(delta)
    }

    /// Returns none if the entry has no score for this objective.
    #[must_use]
    pub fn get_score(&self, entity_name: &str, objective_name: &str) -> Option<i32> {
        self.existing(|sb| sb.get_score_value(entity_name, objective_name))
    }

    /// Lists objective names and scores for one entry.
    #[must_use]
    pub fn get_scores(&self, entity_name: &str) -> Vec<(String, i32)> {
        self.existing(|sb| {
            sb.get_scores_for_entity(entity_name)
                .into_iter()
                .map(|(name, score)| (name, score.value.0))
                .collect()
        })
    }

    /// Lists entry names and scores for one objective.
    #[must_use]
    pub fn get_objective_scores(&self, objective_name: &str) -> Vec<(String, i32)> {
        self.existing(|sb| {
            sb.get_scores_for_objective(objective_name)
                .into_iter()
                .flatten()
                .map(|(name, score)| (name.clone(), score.value.0))
                .collect()
        })
    }

    /// Removes one score without affecting the other objectives.
    pub fn remove_score(&self, entity_name: &str, objective_name: &str) {
        self.existing(|sb| sb.remove_score(&self.0, entity_name, objective_name));
    }

    /// Removes this entry from every objective.
    pub fn reset_entity_scores(&self, entity_name: &str) {
        self.existing(|sb| sb.reset_scores_for_entity(&self.0, entity_name));
    }

    /// Lists all objective names, including hidden objectives.
    #[must_use]
    pub fn get_objectives(&self) -> Vec<String> {
        self.existing(|sb| sb.get_objectives().keys().cloned().collect())
    }

    /// Checks whether an objective exists, regardless of its visibility.
    #[must_use]
    pub fn has_objective(&self, name: &str) -> bool {
        self.existing(|sb| sb.get_objective(name).is_some())
    }

    /// Returns the name currently assigned to this display slot.
    #[must_use]
    pub fn get_objective_at_slot(&self, slot: DisplaySlot) -> Option<String> {
        self.existing(|sb| sb.get_display_objective(slot.into()).map(str::to_owned))
    }

    /// Creates an empty team and activates the private board on a player handle.
    pub fn create_team(&self, name: String, settings: TeamSettings) -> HostResult<()> {
        let team = settings.into_team(name);
        self.ensure(|sb| sb.add_team(&self.0, team))
    }

    /// Removes the team and its membership.
    pub fn remove_team(&self, name: &str) {
        self.existing(|sb| sb.remove_team(&self.0, name));
    }

    /// Updates a team's presentation and interaction settings.
    pub fn update_team(&self, name: String, settings: TeamSettings) {
        let mut team = settings.into_team(name);
        self.existing(|sb| {
            if let Some(existing) = sb.get_team(&team.name) {
                team.death_message_visibility = existing.death_message_visibility;
            }
            sb.update_team(&self.0, team);
        });
    }

    /// Adds a player by name to an existing team.
    pub fn add_player_to_team(&self, team_name: &str, player_name: String) {
        self.existing(|sb| sb.add_player_to_team(&self.0, team_name, player_name));
    }

    /// Removes one player from the named team.
    pub fn remove_player_from_team(&self, team_name: &str, player_name: &str) {
        self.existing(|sb| sb.remove_player_from_team(&self.0, team_name, player_name));
    }

    /// Removes all members while keeping the team.
    pub fn clear_team_players(&self, team_name: &str) {
        self.existing(|sb| sb.clear_team_players(&self.0, team_name));
    }

    /// Lists team names on this board.
    #[must_use]
    pub fn get_teams(&self) -> Vec<String> {
        self.existing(|sb| sb.get_teams().keys().cloned().collect())
    }

    /// Copies settings, including independent display name, prefix and suffix handles.
    #[must_use]
    pub fn get_team(&self, name: &str) -> Option<TeamSettings> {
        self.existing(|sb| sb.get_team(name).map(Into::into))
    }

    /// Lists team members or returns an empty list for an unknown team.
    #[must_use]
    pub fn get_team_players(&self, team_name: &str) -> Vec<String> {
        self.existing(|sb| {
            sb.get_team(team_name)
                .map(|team| team.players.clone())
                .unwrap_or_default()
        })
    }

    /// Returns the team name for a player, if assigned.
    #[must_use]
    pub fn get_player_team(&self, player_name: &str) -> Option<String> {
        self.existing(|sb| {
            sb.get_entity_team(player_name)
                .map(|team| team.name.clone())
        })
    }
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct BedrockScoreboard(pub Arc<Player>);

impl<'a> From<&'a Arc<Player>> for &'a BedrockScoreboard {
    fn from(player: &'a Arc<Player>) -> Self {
        BedrockScoreboard::ref_cast(player)
    }
}

impl BedrockScoreboard {
    fn existing<T: Default>(&self, apply: impl FnOnce(&mut board::BedrockScoreboard) -> T) -> T {
        let mut guard = self
            .0
            .custom_scoreboard
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match guard.as_mut() {
            Some(CustomScoreboard::Bedrock(sb)) => apply(sb),
            _ => T::default(),
        }
    }

    fn ensure<T>(&self, apply: impl FnOnce(&mut board::BedrockScoreboard) -> T) -> HostResult<T> {
        let mut guard = self.0.lock_or_create_bedrock_scoreboard();
        let Some(CustomScoreboard::Bedrock(sb)) = guard.as_mut() else {
            return Err("Invalid scoreboard state");
        };
        Ok(apply(sb))
    }
}

#[api(resource, mapped)]
impl BedrockScoreboard {
    /// Creates a private objective with the specified score ordering.
    pub fn add_objective(
        &self,
        name: String,
        display_name: String,
        sort_order: BedrockSortOrder,
    ) -> HostResult<()> {
        self.ensure(|sb| {
            sb.add_objective(
                &self.0,
                board::BedrockObjective {
                    name,
                    display_name,
                    sort_order,
                },
            );
        })
    }

    /// Updates the objective title and score ordering.
    pub fn update_objective(
        &self,
        name: String,
        display_name: String,
        sort_order: BedrockSortOrder,
    ) -> HostResult<()> {
        self.ensure(|sb| {
            sb.update_objective(
                &self.0,
                board::BedrockObjective {
                    name,
                    display_name,
                    sort_order,
                },
            );
        })
    }

    /// Removes the objective and its scores.
    pub fn remove_objective(&self, name: &str) {
        self.existing(|sb| sb.remove_objective(&self.0, name));
    }

    /// Shows an objective in a Bedrock display slot.
    pub fn set_display_slot(
        &self,
        slot: BedrockDisplaySlot,
        objective_name: &str,
    ) -> HostResult<()> {
        self.ensure(|sb| sb.set_display_objective(&self.0, slot, Some(objective_name)))
    }

    /// Hides the objective in this slot without deleting it.
    pub fn clear_display_slot(&self, slot: BedrockDisplaySlot) {
        self.existing(|sb| sb.clear_display_objective(&self.0, slot));
    }

    /// Sets an entry's score, activating the private board if needed.
    pub fn update_score(
        &self,
        entity_name: &str,
        objective_name: &str,
        value: i32,
    ) -> HostResult<()> {
        self.ensure(|sb| sb.update_score(&self.0, entity_name, objective_name, value))
    }

    /// Adds a delta and returns the new score.
    pub fn add_score(
        &self,
        entity_name: String,
        objective_name: String,
        delta: i32,
    ) -> HostResult<i32> {
        self.ensure(|sb| sb.add_score(&self.0, entity_name, objective_name, delta))
    }

    /// Returns none for a missing score.
    #[must_use]
    pub fn get_score(&self, entity_name: String, objective_name: String) -> Option<i32> {
        self.existing(|sb| sb.scores.get(&(entity_name, objective_name)).copied())
    }

    /// Lists objective names and scores for one entry.
    #[must_use]
    pub fn get_scores(&self, entity_name: &str) -> Vec<(String, i32)> {
        self.existing(|sb| {
            sb.scores
                .iter()
                .filter(|((name, _), _)| name == entity_name)
                .map(|((_, obj), value)| (obj.clone(), *value))
                .collect()
        })
    }

    /// Lists entry names and scores for one objective.
    #[must_use]
    pub fn get_objective_scores(&self, objective_name: &str) -> Vec<(String, i32)> {
        self.existing(|sb| {
            sb.scores
                .iter()
                .filter(|((_, obj), _)| obj == objective_name)
                .map(|((name, _), value)| (name.clone(), *value))
                .collect()
        })
    }

    /// Removes a single score from this player's private board.
    pub fn remove_score(&self, entity_name: &str, objective_name: &str) {
        self.existing(|sb| sb.remove_score(&self.0, entity_name, objective_name));
    }

    /// Removes this entry from every objective.
    pub fn reset_entity_scores(&self, entity_name: &str) {
        self.existing(|sb| sb.reset_scores_for_entity(&self.0, entity_name));
    }

    /// Lists objective names without creating a private board.
    #[must_use]
    pub fn get_objectives(&self) -> Vec<String> {
        self.existing(|sb| sb.objectives.keys().cloned().collect())
    }

    /// Checks whether an objective exists on this player's private board.
    #[must_use]
    pub fn has_objective(&self, name: &str) -> bool {
        self.existing(|sb| sb.objectives.contains_key(name))
    }
}
