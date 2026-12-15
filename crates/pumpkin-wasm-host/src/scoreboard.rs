use crate::LockIgnorePoison;
use pumpkin_core::entity::player::CustomScoreboard;

use wasmtime::component::Resource;

use crate::pumpkin::{
    self,
    plugin::scoreboard::{
        self, CollisionRule, DisplaySlot, HostBedrockScoreboard, NametagVisibility, RenderType,
        TeamSettings,
    },
};
use crate::state::{PluginHostState, ScoreboardProvider};
use pumpkin_core::world::scoreboard::{
    ObjectiveCriterion, ScoreboardObjective, ScoreboardScore, Team,
};
use pumpkin_protocol::NumberFormat;
use pumpkin_protocol::codec::var_int::VarInt;

fn map_number_format(
    nf: Option<scoreboard::NumberFormat>,
    state: &mut PluginHostState,
) -> wasmtime::Result<Option<NumberFormat>> {
    match nf {
        None => Ok(None),
        Some(scoreboard::NumberFormat::Blank) => Ok(Some(NumberFormat::Blank)),
        Some(scoreboard::NumberFormat::Fixed(tc)) => {
            let text = state.take(tc)?;
            Ok(Some(NumberFormat::Fixed(text)))
        }
    }
}

fn java_scoreboard(
    custom_scoreboard: &mut Option<CustomScoreboard>,
) -> wasmtime::Result<&mut pumpkin_core::world::scoreboard::Scoreboard> {
    match custom_scoreboard {
        Some(CustomScoreboard::Java(sb)) => Ok(sb),
        _ => Err(wasmtime::Error::msg("Invalid scoreboard state")),
    }
}

fn bedrock_scoreboard(
    custom_scoreboard: &mut Option<CustomScoreboard>,
) -> wasmtime::Result<&mut pumpkin_core::world::scoreboard::BedrockScoreboard> {
    match custom_scoreboard {
        Some(CustomScoreboard::Bedrock(sb)) => Ok(sb),
        _ => Err(wasmtime::Error::msg("Invalid scoreboard state")),
    }
}

impl scoreboard::Host for PluginHostState {}

impl scoreboard::HostScoreboard for PluginHostState {
    fn add_objective(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        name: String,
        display_name: Resource<pumpkin::plugin::text::TextComponent>,
        render_type: RenderType,
        number_format: Option<scoreboard::NumberFormat>,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        let display_name = self.take(display_name)?;
        let nf = map_number_format(number_format, self)?;

        let rt = match render_type {
            RenderType::Integer => pumpkin_protocol::java::client::play::RenderType::Integer,
            RenderType::Hearts => pumpkin_protocol::java::client::play::RenderType::Hearts,
        };

        let objective =
            ScoreboardObjective::new(name, display_name, rt, nf, ObjectiveCriterion::Dummy);

        match provider {
            ScoreboardProvider::World(world) => {
                world
                    .scoreboard
                    .lock_ignore_poison()
                    .add_objective(world.as_ref(), objective);
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.lock_or_create_java_scoreboard();
                let sb = java_scoreboard(&mut custom_guard)?;
                sb.add_objective(player.as_ref(), objective);
            }
        }
        Ok(())
    }

    fn update_objective(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        name: String,
        display_name: Resource<pumpkin::plugin::text::TextComponent>,
        render_type: RenderType,
        number_format: Option<scoreboard::NumberFormat>,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        let display_name = self.take(display_name)?;
        let nf = map_number_format(number_format, self)?;

        let rt = match render_type {
            RenderType::Integer => pumpkin_protocol::java::client::play::RenderType::Integer,
            RenderType::Hearts => pumpkin_protocol::java::client::play::RenderType::Hearts,
        };

        // Plugins only set the presentation, the criterion and the rest stay as they are.
        let update = |board: &pumpkin_core::world::scoreboard::Scoreboard| {
            let mut objective = board.get_objective(&name)?.clone();
            objective.display_name = display_name;
            objective.render_type = rt;
            objective.number_format = nf;
            Some(objective)
        };

        match provider {
            ScoreboardProvider::World(world) => {
                let mut board = world.scoreboard.lock_ignore_poison();
                if let Some(objective) = update(&board) {
                    board.update_objective(world.as_ref(), objective);
                }
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(CustomScoreboard::Java(sb)) = custom_guard.as_mut()
                    && let Some(objective) = update(sb)
                {
                    sb.update_objective(player.as_ref(), objective);
                }
            }
        }
        Ok(())
    }

    fn remove_objective(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        name: String,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        match provider {
            ScoreboardProvider::World(world) => {
                world
                    .scoreboard
                    .lock_ignore_poison()
                    .remove_objective(world.as_ref(), &name);
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_mut()
                {
                    sb.remove_objective(player.as_ref(), &name);
                }
            }
        }
        Ok(())
    }

    fn set_display_slot(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        slot: DisplaySlot,
        objective_name: String,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        let slot = map_display_slot(slot);

        match provider {
            ScoreboardProvider::World(world) => {
                world.scoreboard.lock_ignore_poison().set_display_objective(
                    world.as_ref(),
                    slot,
                    Some(&objective_name),
                );
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.lock_or_create_java_scoreboard();
                let sb = java_scoreboard(&mut custom_guard)?;
                sb.set_display_objective(player.as_ref(), slot, Some(&objective_name));
            }
        }
        Ok(())
    }

    fn clear_display_slot(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        slot: DisplaySlot,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        let slot = map_display_slot(slot);

        match provider {
            ScoreboardProvider::World(world) => {
                world
                    .scoreboard
                    .lock_ignore_poison()
                    .clear_display_objective(world.as_ref(), slot);
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_mut()
                {
                    sb.clear_display_objective(player.as_ref(), slot);
                }
            }
        }
        Ok(())
    }

    fn update_score(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        entity_name: String,
        objective_name: String,
        value: i32,
        number_format: Option<scoreboard::NumberFormat>,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        let nf = map_number_format(number_format, self)?;
        let score = ScoreboardScore::new(entity_name, objective_name, VarInt(value), None, nf);
        match provider {
            ScoreboardProvider::World(world) => {
                world
                    .scoreboard
                    .lock_ignore_poison()
                    .update_score(world.as_ref(), score);
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(CustomScoreboard::Java(sb)) = custom_guard.as_mut() {
                    sb.update_score(player.as_ref(), score);
                }
            }
        }
        Ok(())
    }

    fn add_score(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        entity_name: String,
        objective_name: String,
        delta: i32,
    ) -> wasmtime::Result<i32> {
        let provider = self.get(&res)?.clone();
        let new_val =
            match provider {
                ScoreboardProvider::World(world) => world
                    .scoreboard
                    .lock_ignore_poison()
                    .add_score(world.as_ref(), entity_name, objective_name, delta),
                ScoreboardProvider::Player(player) => {
                    let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                    if let Some(CustomScoreboard::Java(sb)) = custom_guard.as_mut() {
                        sb.add_score(player.as_ref(), entity_name, objective_name, delta)
                    } else {
                        delta
                    }
                }
            };
        Ok(new_val)
    }

    fn get_score(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        entity_name: String,
        objective_name: String,
    ) -> wasmtime::Result<Option<i32>> {
        let provider = self.get(&res)?.clone();
        let val = match provider {
            ScoreboardProvider::World(world) => world
                .scoreboard
                .lock_ignore_poison()
                .get_score_value(&entity_name, &objective_name),
            ScoreboardProvider::Player(player) => {
                let custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_ref()
                {
                    sb.get_score_value(&entity_name, &objective_name)
                } else {
                    None
                }
            }
        };
        Ok(val)
    }

    fn get_scores(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        entity_name: String,
    ) -> wasmtime::Result<Vec<(String, i32)>> {
        let provider = self.get(&res)?.clone();
        let scores = match provider {
            ScoreboardProvider::World(world) => world
                .scoreboard
                .lock_ignore_poison()
                .get_scores_for_entity(&entity_name)
                .into_iter()
                .map(|(obj, score)| (obj, score.value.0))
                .collect(),
            ScoreboardProvider::Player(player) => {
                let custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_ref()
                {
                    sb.get_scores_for_entity(&entity_name)
                        .into_iter()
                        .map(|(obj, score)| (obj, score.value.0))
                        .collect()
                } else {
                    Vec::new()
                }
            }
        };
        Ok(scores)
    }

    fn get_objective_scores(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        objective_name: String,
    ) -> wasmtime::Result<Vec<(String, i32)>> {
        let provider = self.get(&res)?.clone();
        let scores = match provider {
            ScoreboardProvider::World(world) => world
                .scoreboard
                .lock_ignore_poison()
                .get_scores_for_objective(&objective_name)
                .map(|map| {
                    map.iter()
                        .map(|(entity, score)| (entity.clone(), score.value.0))
                        .collect()
                })
                .unwrap_or_default(),
            ScoreboardProvider::Player(player) => {
                let custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_ref()
                {
                    sb.get_scores_for_objective(&objective_name)
                        .map(|map| {
                            map.iter()
                                .map(|(entity, score)| (entity.clone(), score.value.0))
                                .collect()
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                }
            }
        };
        Ok(scores)
    }

    fn remove_score(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        entity_name: String,
        objective_name: String,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        match provider {
            ScoreboardProvider::World(world) => {
                world.scoreboard.lock_ignore_poison().remove_score(
                    world.as_ref(),
                    &entity_name,
                    &objective_name,
                );
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_mut()
                {
                    sb.remove_score(player.as_ref(), &entity_name, &objective_name);
                }
            }
        }
        Ok(())
    }

    fn reset_entity_scores(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        entity_name: String,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        match provider {
            ScoreboardProvider::World(world) => {
                world
                    .scoreboard
                    .lock_ignore_poison()
                    .reset_scores_for_entity(world.as_ref(), &entity_name);
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_mut()
                {
                    sb.reset_scores_for_entity(player.as_ref(), &entity_name);
                }
            }
        }
        Ok(())
    }

    fn get_objectives(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
    ) -> wasmtime::Result<Vec<String>> {
        let provider = self.get(&res)?.clone();
        let objectives = match provider {
            ScoreboardProvider::World(world) => world
                .scoreboard
                .lock_ignore_poison()
                .get_objectives()
                .keys()
                .cloned()
                .collect(),
            ScoreboardProvider::Player(player) => {
                let custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_ref()
                {
                    sb.get_objectives().keys().cloned().collect()
                } else {
                    Vec::new()
                }
            }
        };
        Ok(objectives)
    }

    fn has_objective(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        name: String,
    ) -> wasmtime::Result<bool> {
        let provider = self.get(&res)?.clone();
        let exists = match provider {
            ScoreboardProvider::World(world) => world
                .scoreboard
                .lock_ignore_poison()
                .get_objective(&name)
                .is_some(),
            ScoreboardProvider::Player(player) => {
                let custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_ref()
                {
                    sb.get_objective(&name).is_some()
                } else {
                    false
                }
            }
        };
        Ok(exists)
    }

    fn get_objective_at_slot(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        slot: DisplaySlot,
    ) -> wasmtime::Result<Option<String>> {
        let provider = self.get(&res)?.clone();
        let slot = map_display_slot(slot);
        let obj = match provider {
            ScoreboardProvider::World(world) => world
                .scoreboard
                .lock_ignore_poison()
                .get_display_objective(slot)
                .map(str::to_string),
            ScoreboardProvider::Player(player) => {
                let custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_ref()
                {
                    sb.get_display_objective(slot).map(str::to_string)
                } else {
                    None
                }
            }
        };
        Ok(obj)
    }

    fn create_team(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        name: String,
        settings: TeamSettings,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        let team = map_team_settings(name, settings, self)?;
        match provider {
            ScoreboardProvider::World(world) => {
                world
                    .scoreboard
                    .lock_ignore_poison()
                    .add_team(world.as_ref(), team);
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.lock_or_create_java_scoreboard();
                let sb = java_scoreboard(&mut custom_guard)?;
                sb.add_team(player.as_ref(), team);
            }
        }
        Ok(())
    }

    fn remove_team(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        name: String,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        match provider {
            ScoreboardProvider::World(world) => {
                world
                    .scoreboard
                    .lock_ignore_poison()
                    .remove_team(world.as_ref(), &name);
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_mut()
                {
                    sb.remove_team(player.as_ref(), &name);
                }
            }
        }
        Ok(())
    }

    fn update_team(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        name: String,
        settings: TeamSettings,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        let mut team = map_team_settings(name, settings, self)?;
        match provider {
            ScoreboardProvider::World(world) => {
                let mut scoreboard = world.scoreboard.lock_ignore_poison();
                if let Some(existing) = scoreboard.get_team(&team.name) {
                    team.death_message_visibility = existing.death_message_visibility;
                    team.players.clone_from(&existing.players);
                }
                scoreboard.update_team(world.as_ref(), team);
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_mut()
                {
                    if let Some(existing) = sb.get_team(&team.name) {
                        team.death_message_visibility = existing.death_message_visibility;
                        team.players.clone_from(&existing.players);
                    }
                    sb.update_team(player.as_ref(), team);
                }
            }
        }
        Ok(())
    }

    fn add_player_to_team(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        team_name: String,
        player_name: String,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        match provider {
            ScoreboardProvider::World(world) => {
                world.scoreboard.lock_ignore_poison().add_player_to_team(
                    world.as_ref(),
                    &team_name,
                    player_name,
                );
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_mut()
                {
                    sb.add_player_to_team(player.as_ref(), &team_name, player_name);
                }
            }
        }
        Ok(())
    }

    fn remove_player_from_team(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        team_name: String,
        player_name: String,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        match provider {
            ScoreboardProvider::World(world) => {
                world
                    .scoreboard
                    .lock_ignore_poison()
                    .remove_player_from_team(world.as_ref(), &team_name, &player_name);
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_mut()
                {
                    sb.remove_player_from_team(player.as_ref(), &team_name, &player_name);
                }
            }
        }
        Ok(())
    }

    fn clear_team_players(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        team_name: String,
    ) -> wasmtime::Result<()> {
        let provider = self.get(&res)?.clone();
        match provider {
            ScoreboardProvider::World(world) => {
                world
                    .scoreboard
                    .lock_ignore_poison()
                    .clear_team_players(world.as_ref(), &team_name);
            }
            ScoreboardProvider::Player(player) => {
                let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_mut()
                {
                    sb.clear_team_players(player.as_ref(), &team_name);
                }
            }
        }
        Ok(())
    }

    fn get_teams(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
    ) -> wasmtime::Result<Vec<String>> {
        let provider = self.get(&res)?.clone();
        let teams = match provider {
            ScoreboardProvider::World(world) => world
                .scoreboard
                .lock_ignore_poison()
                .get_teams()
                .keys()
                .cloned()
                .collect(),
            ScoreboardProvider::Player(player) => {
                let custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_ref()
                {
                    sb.get_teams().keys().cloned().collect()
                } else {
                    Vec::new()
                }
            }
        };
        Ok(teams)
    }

    fn get_team(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        name: String,
    ) -> wasmtime::Result<Option<TeamSettings>> {
        let provider = self.get(&res)?.clone();
        let team_opt = match provider {
            ScoreboardProvider::World(world) => world
                .scoreboard
                .lock_ignore_poison()
                .get_team(&name)
                .cloned(),
            ScoreboardProvider::Player(player) => {
                let custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_ref()
                {
                    sb.get_team(&name).cloned()
                } else {
                    None
                }
            }
        };

        if let Some(team) = team_opt {
            Ok(Some(map_team_to_settings(&team, self)?))
        } else {
            Ok(None)
        }
    }

    fn get_team_players(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        team_name: String,
    ) -> wasmtime::Result<Vec<String>> {
        let provider = self.get(&res)?.clone();
        let players = match provider {
            ScoreboardProvider::World(world) => world
                .scoreboard
                .lock_ignore_poison()
                .get_team(&team_name)
                .map(|t| t.players.clone())
                .unwrap_or_default(),
            ScoreboardProvider::Player(player) => {
                let custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_ref()
                {
                    sb.get_team(&team_name)
                        .map(|t| t.players.clone())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                }
            }
        };
        Ok(players)
    }

    fn get_player_team(
        &mut self,
        res: Resource<scoreboard::Scoreboard>,
        player_name: String,
    ) -> wasmtime::Result<Option<String>> {
        let provider = self.get(&res)?.clone();
        let team_name = match provider {
            ScoreboardProvider::World(world) => world
                .scoreboard
                .lock_ignore_poison()
                .get_entity_team(&player_name)
                .map(|t| t.name.clone()),
            ScoreboardProvider::Player(player) => {
                let custom_guard = player.custom_scoreboard.lock_ignore_poison();
                if let Some(pumpkin_core::entity::player::CustomScoreboard::Java(sb)) =
                    custom_guard.as_ref()
                {
                    sb.get_entity_team(&player_name).map(|t| t.name.clone())
                } else {
                    None
                }
            }
        };
        Ok(team_name)
    }

    fn drop(&mut self, rep: Resource<scoreboard::Scoreboard>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}

const fn map_display_slot(slot: DisplaySlot) -> pumpkin_data::scoreboard::ScoreboardDisplaySlot {
    match slot {
        DisplaySlot::PlayerList => pumpkin_data::scoreboard::ScoreboardDisplaySlot::List,
        DisplaySlot::Sidebar => pumpkin_data::scoreboard::ScoreboardDisplaySlot::Sidebar,
        DisplaySlot::BelowName => pumpkin_data::scoreboard::ScoreboardDisplaySlot::BelowName,
        DisplaySlot::SidebarTeamBlack => pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamBlack,
        DisplaySlot::SidebarTeamDarkBlue => {
            pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamDarkBlue
        }
        DisplaySlot::SidebarTeamDarkGreen => {
            pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamDarkGreen
        }
        DisplaySlot::SidebarTeamDarkAqua => {
            pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamDarkAqua
        }
        DisplaySlot::SidebarTeamDarkRed => {
            pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamDarkRed
        }
        DisplaySlot::SidebarTeamDarkPurple => {
            pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamDarkPurple
        }
        DisplaySlot::SidebarTeamGold => pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamGold,
        DisplaySlot::SidebarTeamGray => pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamGray,
        DisplaySlot::SidebarTeamDarkGray => {
            pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamDarkGray
        }
        DisplaySlot::SidebarTeamBlue => pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamBlue,
        DisplaySlot::SidebarTeamGreen => pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamGreen,
        DisplaySlot::SidebarTeamAqua => pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamAqua,
        DisplaySlot::SidebarTeamRed => pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamRed,
        DisplaySlot::SidebarTeamLightPurple => {
            pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamLightPurple
        }
        DisplaySlot::SidebarTeamYellow => {
            pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamYellow
        }
        DisplaySlot::SidebarTeamWhite => pumpkin_data::scoreboard::ScoreboardDisplaySlot::TeamWhite,
    }
}

fn map_team_settings(
    name: String,
    settings: TeamSettings,
    state: &mut PluginHostState,
) -> wasmtime::Result<Team> {
    let display_name = state.take(settings.display_name)?;
    let player_prefix = state.take(settings.prefix)?;
    let player_suffix = state.take(settings.suffix)?;

    let mut options = 0;
    if settings.friendly_fire {
        options |= 0x01;
    }
    if settings.see_friendly_invisibles {
        options |= 0x02;
    }

    Ok(Team {
        name,
        display_name,
        options,
        nametag_visibility: match settings.nametag_visibility {
            NametagVisibility::Always => pumpkin_core::world::scoreboard::NameTagVisibility::Always,
            NametagVisibility::Never => pumpkin_core::world::scoreboard::NameTagVisibility::Never,
            NametagVisibility::HideForOtherTeams => {
                pumpkin_core::world::scoreboard::NameTagVisibility::HideForOtherTeams
            }
            NametagVisibility::HideForOwnTeam => {
                pumpkin_core::world::scoreboard::NameTagVisibility::HideForOwnTeam
            }
        },
        collision_rule: match settings.collision_rule {
            CollisionRule::Always => pumpkin_core::world::scoreboard::CollisionRule::Always,
            CollisionRule::Never => pumpkin_core::world::scoreboard::CollisionRule::Never,
            CollisionRule::PushOtherTeams => {
                pumpkin_core::world::scoreboard::CollisionRule::PushOtherTeams
            }
            CollisionRule::PushOwnTeam => {
                pumpkin_core::world::scoreboard::CollisionRule::PushOwnTeam
            }
        },
        color: Some(map_named_color(settings.color)),
        death_message_visibility: pumpkin_core::world::scoreboard::NameTagVisibility::Always,
        player_prefix,
        player_suffix,
        players: Vec::new(),
    })
}

const fn map_named_color(
    color: pumpkin::plugin::common::NamedColor,
) -> pumpkin_util::text::color::NamedColor {
    match color {
        pumpkin::plugin::common::NamedColor::Black => pumpkin_util::text::color::NamedColor::Black,
        pumpkin::plugin::common::NamedColor::DarkBlue => {
            pumpkin_util::text::color::NamedColor::DarkBlue
        }
        pumpkin::plugin::common::NamedColor::DarkGreen => {
            pumpkin_util::text::color::NamedColor::DarkGreen
        }
        pumpkin::plugin::common::NamedColor::DarkAqua => {
            pumpkin_util::text::color::NamedColor::DarkAqua
        }
        pumpkin::plugin::common::NamedColor::DarkRed => {
            pumpkin_util::text::color::NamedColor::DarkRed
        }
        pumpkin::plugin::common::NamedColor::DarkPurple => {
            pumpkin_util::text::color::NamedColor::DarkPurple
        }
        pumpkin::plugin::common::NamedColor::Gold => pumpkin_util::text::color::NamedColor::Gold,
        pumpkin::plugin::common::NamedColor::Gray => pumpkin_util::text::color::NamedColor::Gray,
        pumpkin::plugin::common::NamedColor::DarkGray => {
            pumpkin_util::text::color::NamedColor::DarkGray
        }
        pumpkin::plugin::common::NamedColor::Blue => pumpkin_util::text::color::NamedColor::Blue,
        pumpkin::plugin::common::NamedColor::Green => pumpkin_util::text::color::NamedColor::Green,
        pumpkin::plugin::common::NamedColor::Aqua => pumpkin_util::text::color::NamedColor::Aqua,
        pumpkin::plugin::common::NamedColor::Red => pumpkin_util::text::color::NamedColor::Red,
        pumpkin::plugin::common::NamedColor::LightPurple => {
            pumpkin_util::text::color::NamedColor::LightPurple
        }
        pumpkin::plugin::common::NamedColor::Yellow => {
            pumpkin_util::text::color::NamedColor::Yellow
        }
        pumpkin::plugin::common::NamedColor::White => pumpkin_util::text::color::NamedColor::White,
    }
}

fn map_team_to_settings(
    team: &Team,
    state: &mut PluginHostState,
) -> wasmtime::Result<TeamSettings> {
    let display_name = state.add(team.display_name.clone())?;
    let prefix = state.add(team.player_prefix.clone())?;
    let suffix = state.add(team.player_suffix.clone())?;

    let friendly_fire = (team.options & 0x01) != 0;
    let see_friendly_invisibles = (team.options & 0x02) != 0;

    let nametag_visibility = match team.nametag_visibility {
        pumpkin_core::world::scoreboard::NameTagVisibility::Always => NametagVisibility::Always,
        pumpkin_core::world::scoreboard::NameTagVisibility::Never => NametagVisibility::Never,
        pumpkin_core::world::scoreboard::NameTagVisibility::HideForOtherTeams => {
            NametagVisibility::HideForOtherTeams
        }
        pumpkin_core::world::scoreboard::NameTagVisibility::HideForOwnTeam => {
            NametagVisibility::HideForOwnTeam
        }
    };

    let collision_rule = match team.collision_rule {
        pumpkin_core::world::scoreboard::CollisionRule::Always => CollisionRule::Always,
        pumpkin_core::world::scoreboard::CollisionRule::Never => CollisionRule::Never,
        pumpkin_core::world::scoreboard::CollisionRule::PushOtherTeams => {
            CollisionRule::PushOtherTeams
        }
        pumpkin_core::world::scoreboard::CollisionRule::PushOwnTeam => CollisionRule::PushOwnTeam,
    };

    let color = map_named_color_rev(
        team.color
            .unwrap_or(pumpkin_util::text::color::NamedColor::White),
    );

    Ok(TeamSettings {
        display_name,
        friendly_fire,
        see_friendly_invisibles,
        nametag_visibility,
        collision_rule,
        color,
        prefix,
        suffix,
    })
}

const fn map_named_color_rev(
    color: pumpkin_util::text::color::NamedColor,
) -> pumpkin::plugin::common::NamedColor {
    match color {
        pumpkin_util::text::color::NamedColor::Black => pumpkin::plugin::common::NamedColor::Black,
        pumpkin_util::text::color::NamedColor::DarkBlue => {
            pumpkin::plugin::common::NamedColor::DarkBlue
        }
        pumpkin_util::text::color::NamedColor::DarkGreen => {
            pumpkin::plugin::common::NamedColor::DarkGreen
        }
        pumpkin_util::text::color::NamedColor::DarkAqua => {
            pumpkin::plugin::common::NamedColor::DarkAqua
        }
        pumpkin_util::text::color::NamedColor::DarkRed => {
            pumpkin::plugin::common::NamedColor::DarkRed
        }
        pumpkin_util::text::color::NamedColor::DarkPurple => {
            pumpkin::plugin::common::NamedColor::DarkPurple
        }
        pumpkin_util::text::color::NamedColor::Gold => pumpkin::plugin::common::NamedColor::Gold,
        pumpkin_util::text::color::NamedColor::Gray => pumpkin::plugin::common::NamedColor::Gray,
        pumpkin_util::text::color::NamedColor::DarkGray => {
            pumpkin::plugin::common::NamedColor::DarkGray
        }
        pumpkin_util::text::color::NamedColor::Blue => pumpkin::plugin::common::NamedColor::Blue,
        pumpkin_util::text::color::NamedColor::Green => pumpkin::plugin::common::NamedColor::Green,
        pumpkin_util::text::color::NamedColor::Aqua => pumpkin::plugin::common::NamedColor::Aqua,
        pumpkin_util::text::color::NamedColor::Red => pumpkin::plugin::common::NamedColor::Red,
        pumpkin_util::text::color::NamedColor::LightPurple => {
            pumpkin::plugin::common::NamedColor::LightPurple
        }
        pumpkin_util::text::color::NamedColor::Yellow => {
            pumpkin::plugin::common::NamedColor::Yellow
        }
        pumpkin_util::text::color::NamedColor::White => pumpkin::plugin::common::NamedColor::White,
    }
}

impl HostBedrockScoreboard for PluginHostState {
    fn add_objective(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        name: String,
        display_name: String,
        sort_order: scoreboard::BedrockSortOrder,
    ) -> wasmtime::Result<()> {
        let player = self.get(&res)?.clone();
        let mut custom_guard = player.lock_or_create_bedrock_scoreboard();
        let sb = bedrock_scoreboard(&mut custom_guard)?;
        sb.add_objective(
            player.as_ref(),
            pumpkin_core::world::scoreboard::BedrockObjective {
                name,
                display_name,
                sort_order: match sort_order {
                    scoreboard::BedrockSortOrder::Ascending => {
                        pumpkin_core::world::scoreboard::BedrockSortOrder::Ascending
                    }
                    scoreboard::BedrockSortOrder::Descending => {
                        pumpkin_core::world::scoreboard::BedrockSortOrder::Descending
                    }
                },
            },
        );
        Ok(())
    }

    fn update_objective(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        name: String,
        display_name: String,
        sort_order: scoreboard::BedrockSortOrder,
    ) -> wasmtime::Result<()> {
        let player = self.get(&res)?.clone();
        let mut custom_guard = player.lock_or_create_bedrock_scoreboard();
        let sb = bedrock_scoreboard(&mut custom_guard)?;
        sb.update_objective(
            player.as_ref(),
            pumpkin_core::world::scoreboard::BedrockObjective {
                name,
                display_name,
                sort_order: match sort_order {
                    scoreboard::BedrockSortOrder::Ascending => {
                        pumpkin_core::world::scoreboard::BedrockSortOrder::Ascending
                    }
                    scoreboard::BedrockSortOrder::Descending => {
                        pumpkin_core::world::scoreboard::BedrockSortOrder::Descending
                    }
                },
            },
        );
        Ok(())
    }

    fn remove_objective(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        name: String,
    ) -> wasmtime::Result<()> {
        let player = self.get(&res)?.clone();
        let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
        if let Some(pumpkin_core::entity::player::CustomScoreboard::Bedrock(sb)) =
            custom_guard.as_mut()
        {
            sb.remove_objective(player.as_ref(), &name);
        }
        Ok(())
    }

    fn set_display_slot(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        slot: scoreboard::BedrockDisplaySlot,
        objective_name: String,
    ) -> wasmtime::Result<()> {
        let player = self.get(&res)?.clone();
        let mut custom_guard = player.lock_or_create_bedrock_scoreboard();
        let sb = bedrock_scoreboard(&mut custom_guard)?;
        let b_slot = match slot {
            scoreboard::BedrockDisplaySlot::PlayerList => {
                pumpkin_core::world::scoreboard::BedrockDisplaySlot::PlayerList
            }
            scoreboard::BedrockDisplaySlot::Sidebar => {
                pumpkin_core::world::scoreboard::BedrockDisplaySlot::Sidebar
            }
            scoreboard::BedrockDisplaySlot::BelowName => {
                pumpkin_core::world::scoreboard::BedrockDisplaySlot::BelowName
            }
        };
        sb.set_display_objective(player.as_ref(), b_slot, Some(&objective_name));
        Ok(())
    }

    fn clear_display_slot(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        slot: scoreboard::BedrockDisplaySlot,
    ) -> wasmtime::Result<()> {
        let player = self.get(&res)?.clone();
        let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
        if let Some(pumpkin_core::entity::player::CustomScoreboard::Bedrock(sb)) =
            custom_guard.as_mut()
        {
            let b_slot = match slot {
                scoreboard::BedrockDisplaySlot::PlayerList => {
                    pumpkin_core::world::scoreboard::BedrockDisplaySlot::PlayerList
                }
                scoreboard::BedrockDisplaySlot::Sidebar => {
                    pumpkin_core::world::scoreboard::BedrockDisplaySlot::Sidebar
                }
                scoreboard::BedrockDisplaySlot::BelowName => {
                    pumpkin_core::world::scoreboard::BedrockDisplaySlot::BelowName
                }
            };
            sb.clear_display_objective(player.as_ref(), b_slot);
        }
        Ok(())
    }

    fn update_score(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        entity_name: String,
        objective_name: String,
        value: i32,
    ) -> wasmtime::Result<()> {
        let player = self.get(&res)?.clone();
        let mut custom_guard = player.lock_or_create_bedrock_scoreboard();
        let sb = bedrock_scoreboard(&mut custom_guard)?;
        sb.update_score(player.as_ref(), &entity_name, &objective_name, value);
        Ok(())
    }

    fn add_score(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        entity_name: String,
        objective_name: String,
        delta: i32,
    ) -> wasmtime::Result<i32> {
        let player = self.get(&res)?.clone();
        let mut custom_guard = player.lock_or_create_bedrock_scoreboard();
        let sb = bedrock_scoreboard(&mut custom_guard)?;
        let new_val = sb.add_score(player.as_ref(), entity_name, objective_name, delta);
        Ok(new_val)
    }

    fn get_score(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        entity_name: String,
        objective_name: String,
    ) -> wasmtime::Result<Option<i32>> {
        let player = self.get(&res)?.clone();
        let custom_guard = player.custom_scoreboard.lock_ignore_poison();
        if let Some(pumpkin_core::entity::player::CustomScoreboard::Bedrock(sb)) =
            custom_guard.as_ref()
        {
            Ok(sb.scores.get(&(entity_name, objective_name)).copied())
        } else {
            Ok(None)
        }
    }

    fn get_scores(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        entity_name: String,
    ) -> wasmtime::Result<Vec<(String, i32)>> {
        let player = self.get(&res)?.clone();
        let custom_guard = player.custom_scoreboard.lock_ignore_poison();
        if let Some(pumpkin_core::entity::player::CustomScoreboard::Bedrock(sb)) =
            custom_guard.as_ref()
        {
            Ok(sb
                .scores
                .iter()
                .filter(|((ent, _), _)| ent == &entity_name)
                .map(|((_, obj), val)| (obj.clone(), *val))
                .collect())
        } else {
            Ok(Vec::new())
        }
    }

    fn get_objective_scores(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        objective_name: String,
    ) -> wasmtime::Result<Vec<(String, i32)>> {
        let player = self.get(&res)?.clone();
        let custom_guard = player.custom_scoreboard.lock_ignore_poison();
        if let Some(pumpkin_core::entity::player::CustomScoreboard::Bedrock(sb)) =
            custom_guard.as_ref()
        {
            Ok(sb
                .scores
                .iter()
                .filter(|((_, obj), _)| obj == &objective_name)
                .map(|((ent, _), val)| (ent.clone(), *val))
                .collect())
        } else {
            Ok(Vec::new())
        }
    }

    fn remove_score(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        entity_name: String,
        objective_name: String,
    ) -> wasmtime::Result<()> {
        let player = self.get(&res)?.clone();
        let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
        if let Some(pumpkin_core::entity::player::CustomScoreboard::Bedrock(sb)) =
            custom_guard.as_mut()
        {
            sb.remove_score(player.as_ref(), &entity_name, &objective_name);
        }
        Ok(())
    }

    fn reset_entity_scores(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        entity_name: String,
    ) -> wasmtime::Result<()> {
        let player = self.get(&res)?.clone();
        let mut custom_guard = player.custom_scoreboard.lock_ignore_poison();
        if let Some(pumpkin_core::entity::player::CustomScoreboard::Bedrock(sb)) =
            custom_guard.as_mut()
        {
            sb.reset_scores_for_entity(player.as_ref(), &entity_name);
        }
        Ok(())
    }

    fn get_objectives(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
    ) -> wasmtime::Result<Vec<String>> {
        let player = self.get(&res)?.clone();
        let custom_guard = player.custom_scoreboard.lock_ignore_poison();
        if let Some(pumpkin_core::entity::player::CustomScoreboard::Bedrock(sb)) =
            custom_guard.as_ref()
        {
            Ok(sb.objectives.keys().cloned().collect())
        } else {
            Ok(Vec::new())
        }
    }

    fn has_objective(
        &mut self,
        res: Resource<scoreboard::BedrockScoreboard>,
        name: String,
    ) -> wasmtime::Result<bool> {
        let player = self.get(&res)?.clone();
        let custom_guard = player.custom_scoreboard.lock_ignore_poison();
        if let Some(pumpkin_core::entity::player::CustomScoreboard::Bedrock(sb)) =
            custom_guard.as_ref()
        {
            Ok(sb.objectives.contains_key(&name))
        } else {
            Ok(false)
        }
    }

    fn drop(&mut self, res: Resource<scoreboard::BedrockScoreboard>) -> wasmtime::Result<()> {
        self.drop(res)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_util::text::TextComponent;

    #[test]
    fn fixed_number_format_consumes_its_text_component() {
        let mut state = PluginHostState::new();
        let text = state
            .add(TextComponent::text("fixed"))
            .expect("text component resource should be inserted");
        let text_rep = text.rep();

        let number_format =
            map_number_format(Some(scoreboard::NumberFormat::Fixed(text)), &mut state)
                .expect("fixed number format should map");

        assert_eq!(
            number_format,
            Some(NumberFormat::Fixed(TextComponent::text("fixed")))
        );
        assert!(
            state
                .resource_table
                .get::<TextComponent>(&Resource::new_own(text_rep))
                .is_err()
        );
    }
}
