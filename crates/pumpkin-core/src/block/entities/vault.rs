use super::BlockEntity;
use crate::world::World;
use pumpkin_data::BlockId;
use pumpkin_data::block_properties::{VaultLikeProperties, VaultState};
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::world::WorldEvent;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;
use rustc_hash::FxHashSet;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// Number of ticks the vault stays in `Unlocking` state before starting to eject items.
/// Vanilla: `VaultBlock.UNLOCKING_TICKS = 14`.
const UNLOCKING_TICKS: i64 = 14;
/// Number of ticks between each item ejection during the `Ejecting` phase.
/// Vanilla: `VaultBlock.EJECTING_TICKS = 20` (1 second per stack).
const EJECTING_TICKS: i64 = 20;
/// Number of ticks the vault stays `Inactive` after the last ejection before
/// the proximity check can re-activate it. Vanilla: `VaultBlock.DEACTIVATION_TICKS = 20`.
const DEACTIVATION_TICKS: i64 = 20;

pub struct VaultBlockEntity {
    pub position: BlockPos,
    pub config: Mutex<Option<NbtCompound>>,
    pub server_data: Mutex<Option<NbtCompound>>,
    pub shared_data: Mutex<Option<NbtCompound>>,
    pub rewarded_players: Mutex<FxHashSet<Uuid>>,
    /// Timestamp (game time) until which state updates are paused, mirroring
    /// vanilla `VaultServerData.pauseStateUpdatingUntil`.
    pause_state_updating_until: Mutex<i64>,
    /// Queued item stacks to eject one-by-one during the `Ejecting` phase.
    eject_queue: Mutex<Vec<pumpkin_data::item_stack::ItemStack>>,
    /// Game time at which the next item should be ejected (only used in `Ejecting` state).
    next_eject_time: Mutex<i64>,
    /// Game time when the vault entered `Unlocking` state (used to compute when to transition to `Ejecting`).
    unlock_start_time: Mutex<i64>,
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
            // Eject queue is transient (mid-eject state is lost on restart, matching vanilla).
            eject_queue: Mutex::new(Vec::new()),
            next_eject_time: Mutex::new(0),
            unlock_start_time: Mutex::new(0),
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

    #[allow(clippy::too_many_lines)] // State machine: Unlocking → Ejecting → Inactive transitions are intertwined.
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
        let game_time = world.get_world_age();

        // --- Handle Unlocking -> Ejecting transition ---
        if props.vault_state == VaultState::Unlocking {
            let unlock_start = *self
                .unlock_start_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if game_time >= unlock_start + UNLOCKING_TICKS {
                // Transition to Ejecting and schedule the first ejection immediately.
                props.vault_state = VaultState::Ejecting;
                world.set_block_state(
                    &self.position,
                    props.to_state_id(block),
                    BlockFlags::NOTIFY_ALL,
                );
                *self
                    .next_eject_time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = game_time;
            }
            return;
        }

        // --- Handle Ejecting phase: drop one stack per EJECTING_TICKS ---
        if props.vault_state == VaultState::Ejecting {
            let next_time = *self
                .next_eject_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if game_time >= next_time {
                // Pop one stack from the queue and eject it.
                let stack = self
                    .eject_queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .first()
                    .cloned();
                if let Some(stack) = stack {
                    // Remove the ejected stack from the queue.
                    self.eject_queue
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(0);
                    world.drop_stack(&self.position, stack);
                    world.sync_world_event(WorldEvent::AnimationVaultEjectItem, self.position, 0);
                    world.play_sound(
                        Sound::BlockVaultEjectItem,
                        SoundCategory::Blocks,
                        &self.position.to_f64(),
                    );
                    *self
                        .next_eject_time
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        game_time + EJECTING_TICKS;
                } else {
                    // Queue is empty: transition to Inactive.
                    props.vault_state = VaultState::Inactive;
                    world.set_block_state(
                        &self.position,
                        props.to_state_id(block),
                        BlockFlags::NOTIFY_ALL,
                    );
                    *self
                        .pause_state_updating_until
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        game_time + DEACTIVATION_TICKS;
                }
            }
            return;
        }

        // --- Proximity-based activation/deactivation for Inactive/Active states ---

        // Vanilla pauses state updates after a transition for a short period
        // (`VaultServerData.pauseStateUpdatingUntil`, +20 ticks on most paths).
        if game_time
            < *self
                .pause_state_updating_until
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            return;
        }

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
            eject_queue: Mutex::new(Vec::new()),
            next_eject_time: Mutex::new(0),
            unlock_start_time: Mutex::new(0),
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

    /// Push loot stacks into the eject queue and transition the vault to `Unlocking`.
    /// The actual ejection happens in `tick()` one stack at a time.
    pub fn start_eject(&self, stacks: Vec<pumpkin_data::item_stack::ItemStack>, game_time: i64) {
        *self
            .eject_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stacks;
        *self
            .unlock_start_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = game_time;
    }
}
