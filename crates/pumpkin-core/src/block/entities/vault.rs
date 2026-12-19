use super::BlockEntity;
use crate::world::World;
use pumpkin_data::BlockId;
use pumpkin_data::block_properties::{VaultLikeProperties, VaultState};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;
use rustc_hash::FxHashSet;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub struct VaultBlockEntity {
    pub position: BlockPos,
    pub config: Mutex<Option<NbtCompound>>,
    pub server_data: Mutex<Option<NbtCompound>>,
    pub shared_data: Mutex<Option<NbtCompound>>,
    pub rewarded_players: Mutex<FxHashSet<Uuid>>,
    /// Timestamp (game time) until which state updates are paused, mirroring
    /// vanilla `VaultServerData.pauseStateUpdatingUntil`.
    pause_state_updating_until: Mutex<i64>,
}

impl BlockEntity for VaultBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let pause_state_updating_until = nbt.get_long("state_updating_resumes_at").unwrap_or(0);
        Self {
            position,
            config: Mutex::new(nbt.get_compound("config").cloned()),
            server_data: Mutex::new(nbt.get_compound("server_data").cloned()),
            shared_data: Mutex::new(nbt.get_compound("shared_data").cloned()),
            rewarded_players: Mutex::new(FxHashSet::default()),
            pause_state_updating_until: Mutex::new(pause_state_updating_until),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Ok(cfg) = self.config.lock()
            && let Some(cfg) = cfg.as_ref()
        {
            nbt.put_compound("config", cfg.clone());
        }
        if let Ok(data) = self.server_data.lock()
            && let Some(data) = data.as_ref()
        {
            nbt.put_compound("server_data", data.clone());
        }
        if let Ok(shared) = self.shared_data.lock()
            && let Some(shared) = shared.as_ref()
        {
            nbt.put_compound("shared_data", shared.clone());
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        if let Ok(shared) = self.shared_data.try_lock()
            && let Some(ref shared) = *shared
        {
            nbt.put_compound("shared_data", shared.clone());
        }
        Some(nbt)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn tick(&self, world: &Arc<World>) {
        // Constants must come before any statements (clippy: items_after_statements).
        const ACTIVATION_RANGE_SQ: f64 = 16.0;
        const DEACTIVATION_RANGE_SQ: f64 = 20.25;

        let block = world.get_block(&self.position);
        if block.id != BlockId::VAULT {
            return;
        }

        let block_state_id = world.get_block_state_id(&self.position);
        let mut props = VaultLikeProperties::from_state_id(block_state_id);

        // Vanilla pauses state updates after a transition for a short period
        // (`VaultServerData.pauseStateUpdatingUntil`, +20 ticks on most paths).
        let game_time = world.get_world_age();
        if game_time
            < *self
                .pause_state_updating_until
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            return;
        }

        // Vanilla uses the vault config ranges: activationRange 4.0 for
        // Inactive -> Active, and the larger deactivationRange 4.5 for
        // Active -> Inactive (squared: 16.0 and 20.25).
        let center = self.position.to_centered_f64();
        let mut has_connected_players = false;
        for player in world.players.load().iter() {
            if player.living_entity.entity.removal_reason.load().is_some() {
                continue;
            }
            if player.gamemode.load() == GameMode::Spectator {
                continue;
            }
            let distance_sq = player.position().squared_distance_to_vec(&center);
            let in_range = match props.vault_state {
                VaultState::Inactive => distance_sq <= ACTIVATION_RANGE_SQ,
                VaultState::Active => distance_sq <= DEACTIVATION_RANGE_SQ,
                _ => false,
            };
            if in_range {
                has_connected_players = true;
                break;
            }
        }

        let next_state = match props.vault_state {
            VaultState::Inactive | VaultState::Active => {
                if has_connected_players {
                    VaultState::Active
                } else {
                    VaultState::Inactive
                }
            }
            _ => return,
        };

        if props.vault_state != next_state {
            props.vault_state = next_state;
            world.set_block_state(
                &self.position,
                props.to_state_id(block),
                BlockFlags::NOTIFY_ALL,
            );
            *self
                .pause_state_updating_until
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = game_time + 20;
        }
    }
}

impl VaultBlockEntity {
    pub const ID: &'static str = "minecraft:vault";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            config: Mutex::new(None),
            server_data: Mutex::new(None),
            shared_data: Mutex::new(None),
            rewarded_players: Mutex::new(FxHashSet::default()),
            pause_state_updating_until: Mutex::new(0),
        }
    }

    pub fn has_rewarded(&self, player_id: &Uuid) -> bool {
        self.rewarded_players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(player_id)
    }

    pub fn mark_rewarded(&self, player_id: Uuid) {
        self.rewarded_players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(player_id);
    }
}
