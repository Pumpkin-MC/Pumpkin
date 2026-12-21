#[allow(clippy::wildcard_imports)]
use super::*;
use crate::world::FinishRespawn;
use futures::FutureExt;
use pumpkin_data::game_rules::GameRule;
use pumpkin_protocol::java::client::play::CGameRuleValues;

/// Clears the respawn state when the respawn task ends or is dropped.
struct RespawnGuard {
    player: Arc<Player>,
    armed: bool,
}

impl RespawnGuard {
    const fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RespawnGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut state = self
            .player
            .respawn_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.in_progress = false;
        state.incomplete = true;
    }
}

impl JavaClient {
    #[allow(clippy::too_many_lines)]
    pub fn handle_client_status(&self, player: &Arc<Player>, client_status: &SClientCommand) {
        player.update_last_action_time();
        match client_status.action_id.0 {
            SClientCommand::PERFORM_RESPAWN => {
                // Vanilla `wonGame`: the credits ended, so the player leaves the End.
                if player.finish_end_credits() {
                    return;
                }
                // Perform respawn
                let mut state = player
                    .respawn_state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.in_progress {
                    state.pending = true;
                    state.pending_death = state.death_generation;
                    drop(state);
                    return;
                }
                if player.living_entity.health.load() > 0.0 && !state.incomplete {
                    drop(state);
                    return;
                }
                state.in_progress = true;
                state.incomplete = false;
                let mut attempt_generation = state.death_generation;
                drop(state);
                let player_c = player.clone();
                let mut guard = RespawnGuard {
                    player: player.clone(),
                    armed: true,
                };
                let Some(server) = player.world().server.upgrade() else {
                    return;
                };
                let hardcore = server.basic_config.hardcore;
                let server_c = server.clone();
                server.spawn_task(async move {
                    let mut refresh_updates = true;
                    let _completed = loop {
                        let attempt = std::panic::AssertUnwindSafe(
                            player_c.respawn_attempt_for_generation(attempt_generation),
                        )
                        .catch_unwind()
                        .await;
                        let (outcome, unwound) =
                            attempt.map_or((None, true), |outcome| (outcome, false));
                        let mut state = player_c
                            .respawn_state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if let Some(outcome) = outcome {
                            if matches!(outcome, FinishRespawn::Superseded) {
                                if state.pending && state.pending_death == state.death_generation {
                                    let pending_death = state.pending_death;
                                    state.pending = false;
                                    attempt_generation = pending_death;
                                    drop(state);
                                    continue;
                                }
                                refresh_updates = false;
                                state.in_progress = false;
                                state.pending = false;
                                drop(state);
                                guard.disarm();
                                break true;
                            }
                            let completed = matches!(outcome, FinishRespawn::Complete);
                            if state.pending {
                                let pending_same_death =
                                    state.pending_death == state.death_generation;
                                let pending_death = state.pending_death;
                                state.pending = false;
                                if pending_same_death
                                    && (!completed || player_c.living_entity.health.load() <= 0.0)
                                {
                                    attempt_generation = pending_death;
                                    drop(state);
                                    continue;
                                }
                            }
                            state.in_progress = false;
                            drop(state);
                            guard.disarm();
                            break completed;
                        }
                        if unwound {
                            state.incomplete = true;
                            if state.death_generation == attempt_generation {
                                state.awaiting_center_chunk = None;
                            }
                            let pending_same_death =
                                state.pending && state.pending_death == state.death_generation;
                            let session_open =
                                !player_c.client.is_closed() && !server_c.stop_token.is_cancelled();
                            if pending_same_death && session_open {
                                attempt_generation = state.pending_death;
                                state.pending = false;
                                drop(state);
                                continue;
                            }
                            state.in_progress = false;
                            state.pending = false;
                            drop(state);
                            guard.disarm();
                            break false;
                        }
                        if state.pending {
                            let pending_same_death = state.pending_death == state.death_generation;
                            let pending_death = state.pending_death;
                            state.pending = false;
                            if pending_same_death && pending_death == state.death_generation {
                                attempt_generation = pending_death;
                                drop(state);
                                continue;
                            }
                        }
                        state.in_progress = false;
                        state.pending = false;
                        drop(state);
                        guard.disarm();
                        break false;
                    };
                    drop(guard);
                    if hardcore {
                        player_c.set_gamemode(GameMode::Spectator);
                    }
                    if refresh_updates {
                        player_c.send_respawn_client_updates();
                    }
                });
            }
            SClientCommand::REQUEST_STATS => {
                // Request stats
                player.send_stats();
            }
            SClientCommand::REQUEST_GAMERULE_VALUES => {
                self.send_game_rule_values(player);
            }
            _ => {
                self.try_kick(&TextComponent::text("Invalid client status"));
            }
        }
    }

    pub fn send_game_rule_values(&self, player: &Player) {
        if player.permission_lvl.load() < PermissionLvl::Two {
            warn!(
                "Player {} tried to request game rule values without required permissions",
                player.gameprofile.name
            );
            return;
        }

        let world = player.world();
        let level_info = world.level_info.load();
        let minecart_improvements_enabled = world
            .level_info
            .load()
            .enabled_features
            .iter()
            .any(|feature| feature == "minecraft:minecart_improvements");

        let rules: Vec<(String, String)> = GameRule::all()
            .iter()
            .filter(|rule| match rule {
                GameRule::MaxMinecartSpeed => minecart_improvements_enabled,
                _ => true,
            })
            .map(|rule| {
                (
                    rule.to_string(),
                    level_info.game_rules.get(rule).to_string(),
                )
            })
            .collect();
        let rules_ref: Vec<(&str, &str)> = rules
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        self.try_send_packet(&CGameRuleValues::new(&rules_ref));
    }
}
