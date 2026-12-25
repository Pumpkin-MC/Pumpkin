use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::entity::player::Player;
use crate::world::World;
use pumpkin_data::translation;
use pumpkin_util::text::TextComponent;

/// Counts of active and sleeping players in a world, mirroring vanilla `SleepStatus`.
#[derive(Default)]
pub struct SleepStatus {
    active_players: i64,
    sleeping_players: i64,
}

/// Players ignored for sleeping by a plugin count as neither active nor sleeping.
fn counts_for_sleep(player: &Player) -> bool {
    !player.sleeping_ignored.load(Ordering::Relaxed)
}

impl SleepStatus {
    #[must_use]
    pub fn are_enough_sleeping(&self, sleep_percentage_needed: i64) -> bool {
        self.sleeping_players >= self.sleepers_needed(sleep_percentage_needed)
    }

    #[must_use]
    pub fn are_enough_deep_sleeping(
        &self,
        sleep_percentage_needed: i64,
        players: &[Arc<Player>],
    ) -> bool {
        let deep_sleepers = players
            .iter()
            .filter(|player| counts_for_sleep(player) && player.is_sleeping_long_enough())
            .count() as i64;
        deep_sleepers >= self.sleepers_needed(sleep_percentage_needed)
    }

    #[must_use]
    pub fn sleepers_needed(&self, sleep_percentage_needed: i64) -> i64 {
        let needed = (self.active_players * sleep_percentage_needed) as f32 / 100.0;
        (needed.ceil() as i64).max(1)
    }

    pub const fn remove_all_sleepers(&mut self) {
        self.sleeping_players = 0;
    }

    #[must_use]
    pub const fn amount_sleeping(&self) -> i64 {
        self.sleeping_players
    }

    /// Recounts `players` and returns whether the sleep status should be announced.
    pub fn update(&mut self, players: &[Arc<Player>]) -> bool {
        let old_active_players = self.active_players;
        let old_sleeping_players = self.sleeping_players;
        self.active_players = 0;
        self.sleeping_players = 0;

        for player in players {
            if !player.is_spectator() && counts_for_sleep(player) {
                self.active_players += 1;
                if player.is_sleeping() {
                    self.sleeping_players += 1;
                }
            }
        }

        (old_sleeping_players > 0 || self.sleeping_players > 0)
            && (old_active_players != self.active_players
                || old_sleeping_players != self.sleeping_players)
    }
}

impl World {
    /// Returns true if enough players are sleeping and we should skip the night.
    pub fn should_skip_night(&self) -> bool {
        let percentage = self.players_sleeping_percentage();
        let status = self
            .sleep_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        status.are_enough_sleeping(percentage)
            && status.are_enough_deep_sleeping(percentage, &self.players.load())
    }

    fn players_sleeping_percentage(&self) -> i64 {
        self.level_info
            .load()
            .game_rules
            .players_sleeping_percentage
    }

    /// Vanilla `ServerLevel.wakeUpAllPlayers`.
    pub(in crate::world) fn wake_up_all_players(&self) {
        self.sleep_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove_all_sleepers();
        for player in self.players.load().iter() {
            if player.is_sleeping() {
                player.stop_sleep_in_bed(false, false);
            }
        }
    }

    #[must_use]
    pub fn can_sleep_through_nights(&self) -> bool {
        self.players_sleeping_percentage() <= 100
    }

    /// Recounts sleeping players and announces the change, as vanilla
    /// `ServerLevel.updateSleepingPlayerList` does.
    pub fn update_sleeping_player_list(&self) {
        let players = self.players.load();
        if players.is_empty() {
            return;
        }
        let percentage = self.players_sleeping_percentage();
        let message = {
            let mut status = self
                .sleep_status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !status.update(&players) || !self.can_sleep_through_nights() {
                return;
            }
            if status.are_enough_sleeping(percentage) {
                TextComponent::translate(translation::java::SLEEP_SKIPPING_NIGHT, [])
            } else {
                TextComponent::translate(
                    translation::java::SLEEP_PLAYERS_SLEEPING,
                    [
                        TextComponent::text(status.amount_sleeping().to_string()),
                        TextComponent::text(status.sleepers_needed(percentage).to_string()),
                    ],
                )
            }
        };
        for player in players.iter() {
            player.send_system_message_raw(&message, true);
        }
    }
}
