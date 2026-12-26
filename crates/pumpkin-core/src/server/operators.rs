//! Operator changes update the stored entry and the online player's level under one lock.
use std::sync::{Arc, PoisonError};

use pumpkin_config::op::Op;
use pumpkin_util::PermissionLvl;
use uuid::Uuid;

use super::Server;
use crate::data::{SaveJSONConfiguration, op::OperatorConfig};

impl Server {
    pub(crate) fn operator_level(&self, config: &OperatorConfig, id: Uuid) -> PermissionLvl {
        let default = self.advanced_config.commands.default_op_level;
        config.get_entry(&id).map_or(default, |op| op.level)
    }

    /// Applies an edit and refreshes online players whose permission level changed.
    pub(crate) fn edit_operators<R, I: IntoIterator<Item = Uuid>>(
        self: &Arc<Self>,
        edit: impl FnOnce(&mut OperatorConfig) -> (R, I),
    ) -> R {
        let mut config = self
            .data
            .operator_config
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let (result, affected) = edit(&mut config);
        let mut players = Vec::new();
        for id in affected {
            // The server still tracks a player between dimensions.
            let online = self.get_player_by_uuid(id).or_else(|| {
                self.players
                    .load()
                    .iter()
                    .find(|p| p.gameprofile.id == id)
                    .cloned()
            });
            let Some(player) = online else { continue };
            // Reapplying an unchanged entry can reset a temporary permission override.
            let level = self.operator_level(&config, id);
            if player.permission_lvl.swap(level) != level {
                players.push(player);
            }
        }
        drop(config);

        // A command filter may change the operator list or disconnect a player.
        for player in players {
            if self.is_player_list_entry_current(&player) {
                player.refresh_permissions(self);
            }
        }
        result
    }

    /// Grants operator status or replaces the full entry, including the bypass flag.
    pub fn grant_operator(self: &Arc<Self>, entry: Op) {
        let id = entry.uuid;
        self.edit_operators(|config| {
            if config.set_entry(entry) {
                config.save();
            }
            ((), [id])
        });
    }

    /// Removes an operator entry and restores the online player's configured default level.
    /// Returns `false` if there was no entry.
    pub fn revoke_operator(self: &Arc<Self>, id: Uuid) -> bool {
        self.edit_operators(|config| {
            let removed = config.remove_entry(id);
            if removed {
                config.save();
            }
            (removed, removed.then_some(id))
        })
    }
}
