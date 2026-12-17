#[allow(clippy::wildcard_imports)]
use super::*;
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
        state.pending = false;
        state.incomplete = true;
    }
}

async fn respawn_once(player: &Arc<Player>) -> bool {
    let alive = player.living_entity.health.load() > 0.0;
    let checkpoint = if alive {
        player.respawn_checkpoint()
    } else {
        None
    };
    if let Some(checkpoint) = checkpoint {
        if !Arc::ptr_eq(&checkpoint.world, &player.world()) {
            player.clear_respawn_recovery();
            return true;
        }
        let completed = checkpoint
            .world
            .finish_respawn_player(
                player,
                checkpoint.position,
                checkpoint.yaw,
                checkpoint.pitch,
            )
            .await;
        if !completed
            && (!Arc::ptr_eq(&checkpoint.world, &player.world())
                || !player.has_respawn_checkpoint())
        {
            player.clear_respawn_recovery();
            return true;
        }
        completed
    } else if alive {
        player.clear_respawn_recovery();
        true
    } else {
        player.world().clone().respawn_player(player, false).await
    }
}

impl JavaClient {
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
                    drop(state);
                    return;
                }
                if player.living_entity.health.load() > 0.0 && !state.incomplete {
                    drop(state);
                    return;
                }
                state.in_progress = true;
                state.incomplete = false;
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
                server.spawn_task(async move {
                    let completed = loop {
                        let completed = respawn_once(&player_c).await;
                        let mut state = player_c
                            .respawn_state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if state.pending {
                            state.pending = false;
                            if !completed || player_c.living_entity.health.load() <= 0.0 {
                                continue;
                            }
                        }
                        state.in_progress = false;
                        state.incomplete = !completed;
                        guard.disarm();
                        break completed;
                    };
                    drop(guard);
                    if hardcore {
                        player_c.set_gamemode(GameMode::Spectator);
                    }
                    if !completed {
                        return;
                    }

                    {
                        let screen_handler = player_c
                            .current_screen_handler
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let mut screen_handler = screen_handler
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        screen_handler.sync_state();
                    };

                    // Restore abilities based on gamemode after respawn
                    {
                        let mut abilities = player_c
                            .abilities
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        abilities.set_for_gamemode(player_c.gamemode.load());
                    };
                    player_c.send_abilities_update();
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
