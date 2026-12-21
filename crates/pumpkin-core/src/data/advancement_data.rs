use crate::data::datapack::resource_snapshot::ResourceSnapshot as AdvancementDefinitions;
use crate::entity::player::Player;
use crate::entity::player::advancement::{AdvancementDataError, PlayerAdvancement};
use arc_swap::ArcSwap;
use pumpkin_data::advancement_definition::AdvancementDefinition;
use pumpkin_util::identifier::Identifier;
use std::fs::create_dir_all;
use std::path::PathBuf;
use std::slice;
use std::sync::Arc;
use tracing::error;
use uuid::Uuid;

/// Manages player advancements, including data creation and saving.
pub struct AdvancementManager {
    pub advancement_path: PathBuf,
    pub enabled: bool,
    pub save_enabled: bool,
    pub definitions: Arc<ArcSwap<AdvancementDefinitions>>,
}

impl AdvancementManager {
    /// Creates a new instance of `AdvancementManager` using the player data path.
    pub fn new(
        player_data_path: impl Into<PathBuf>,
        enabled: bool,
        save_enabled: bool,
    ) -> Result<Self, String> {
        let definitions = crate::data::datapack::advancement_resources::prepare(
            std::path::Path::new("."),
            &["vanilla".to_owned()],
        )?;
        let path = player_data_path.into().join("advancements");
        if !path.exists()
            && let Err(e) = create_dir_all(&path)
        {
            error!(
                "Failed to create player data directory at {}: {e}",
                path.display()
            );
        }
        Ok(Self {
            advancement_path: path,
            enabled,
            save_enabled: enabled && save_enabled,
            definitions: Arc::new(ArcSwap::from(definitions)),
        })
    }

    /// Retrieves the list of all available advancements in the game.
    #[must_use]
    #[inline]
    pub fn get_advancements(&self) -> Vec<Identifier> {
        self.definitions
            .load()
            .definitions
            .keys()
            .cloned()
            .collect()
    }

    #[must_use]
    pub fn get(&self, id: &Identifier) -> Option<Arc<AdvancementDefinition>> {
        self.definitions.load().definitions.get(id).cloned()
    }

    /// Creates and returns a new instance of `PlayerAdvancement` with the configured path.
    #[inline]
    #[must_use]
    pub fn new_player_advancement(self: Arc<Self>, owner: Uuid) -> PlayerAdvancement {
        PlayerAdvancement::new(self, owner)
    }

    /// Saves the advancements of all provided players.
    pub async fn save_all_players(
        &self,
        players: &[Arc<Player>],
    ) -> Result<(), AdvancementDataError> {
        if !self.save_enabled {
            return Ok(());
        }
        let players: Vec<_> = players
            .iter()
            .filter(|player| player.client.should_persist_player_data())
            .cloned()
            .collect();
        if players.is_empty() {
            return Ok(());
        }

        tokio::task::spawn_blocking(move || {
            let mut first_error = None;
            for player in players {
                let guard = player
                    .advancements
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Err(error) = guard.save() {
                    error!(
                        "Couldn't save player advancements to {}: {error}",
                        guard.path.display()
                    );
                    first_error.get_or_insert(error);
                }
            }
            first_error.map_or(Ok(()), Err)
        })
        .await
        .map_err(|error| AdvancementDataError::Io(std::io::Error::other(error)))?
    }

    /// Saves the advancements of a specific player.
    pub async fn save_player(&self, player: &Arc<Player>) -> Result<(), AdvancementDataError> {
        self.save_all_players(slice::from_ref(player)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn advancement_manager_new() {
        let path = PathBuf::from("test_data");
        let manager = AdvancementManager::new(path, true, true).unwrap();
        assert_eq!(
            manager.advancement_path,
            PathBuf::from("test_data/advancements")
        );
    }

    #[test]
    fn get_advancement_path() {
        let path = PathBuf::from("world/playerdata");
        let manager = AdvancementManager::new(path, true, true).unwrap();
        let advancement_path = manager.advancement_path;
        assert!(advancement_path.ends_with("advancements"));
    }
}
