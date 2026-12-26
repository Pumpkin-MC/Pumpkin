mod data;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pumpkin_data::attributes::Attributes;
use pumpkin_data::block_properties::{Facing, VaultLikeProperties, VaultState};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{Block, BlockId};
use pumpkin_inventory::Inventory;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::RandomImpl;
use pumpkin_world::world::BlockFlags;

use self::data::{VaultConfig, VaultData};
use super::{BlockEntity, BlockEntityChanges, trial_spawner::PlayerDetector};
use crate::block::UseWithItemArgs;
use crate::block::blocks::redstone::dispenser::DispenserBlock;
use crate::plugin::api::events::block::{BlockDispenseLootEvent, VaultDisplayItemEvent};
use crate::plugin::api::events::world::loot_generate::LootGenerateEvent;
use crate::world::World;
use crate::world::loot::{LootContextParameters, generate_loot_with_optional_seed};

const UNLOCKING_DELAY_TICKS: i64 = 14;
const DISPLAY_CYCLE_TICK_RATE: i64 = 20;
const INSERT_FAIL_SOUND_BUFFER_TICKS: i64 = 15;
const UPDATE_CONNECTED_PLAYERS_TICK_RATE: i64 = 20;
const DELAY_BEFORE_FIRST_EJECTION_TICKS: i64 = 20;
const DELAY_BETWEEN_EJECTIONS_TICKS: i64 = 20;

pub struct VaultBlockEntity {
    pub position: BlockPos,
    config: VaultConfig,
    data: Mutex<VaultData>,
    changes: BlockEntityChanges,
}

impl BlockEntity for VaultBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        let state = world.get_block_state_id(&self.position);
        if state.to_block().id != BlockId::VAULT || !self.is_current(world) {
            return;
        }
        let props = VaultLikeProperties::from_state_id(state);
        let now = world.get_world_age();
        if props.vault_state == VaultState::Active && now % DISPLAY_CYCLE_TICK_RATE == 0 {
            self.cycle_display_item(world);
            if !self.is_current(world) || world.get_block_state_id(&self.position) != state {
                return;
            }
        }
        if now >= self.data().state_updating_resumes_at {
            let next = self.tick_and_get_next(world, props.vault_state, now);
            if next != props.vault_state {
                self.set_vault_state(world, props, next, || {});
            }
        }
        if std::mem::take(&mut self.data().shared_dirty) {
            world.register_block_change(self.position, world.get_block_state_id(&self.position));
        }
    }

    fn changes(&self) -> Option<&BlockEntityChanges> {
        Some(&self.changes)
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self {
            position,
            config: VaultConfig::from_nbt(nbt),
            data: Mutex::new(VaultData::from_nbt(nbt)),
            changes: BlockEntityChanges::new(),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.config.write_nbt(nbt);
        self.data().write_nbt(nbt);
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.data().write_shared(&mut nbt);
        Some(nbt)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl VaultBlockEntity {
    pub const ID: &'static str = "minecraft:vault";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            config: VaultConfig::default(),
            data: Mutex::new(VaultData::default()),
            changes: BlockEntityChanges::new(),
        }
    }

    fn data(&self) -> MutexGuard<'_, VaultData> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_display_item(&self, item: ItemStack) {
        if self.data().set_display_item(item) {
            self.changes.mark_changed();
        }
    }

    fn is_current(&self, world: &World) -> bool {
        world
            .get_live_block_entity(&self.position)
            .is_some_and(|live| std::ptr::addr_eq(live.as_ref(), self))
    }

    fn play_sound(&self, world: &World, sound: Sound) {
        world.play_block_sound(sound, SoundCategory::Blocks, self.position);
    }

    pub(crate) fn try_insert_key(&self, args: UseWithItemArgs<'_>, props: VaultLikeProperties) {
        let key = &self.config.key_item;
        if key.is_empty() {
            return;
        }
        let world = args.world;
        let now = world.get_world_age();
        let mut data = self.data();
        let failure = if !self.config.is_valid_to_insert(args.item_stack) {
            Some(Sound::BlockVaultInsertItemFail)
        } else if data.rewarded_players.contains(&args.player.gameprofile.id) {
            Some(Sound::BlockVaultRejectRewardedPlayer)
        } else {
            None
        };
        if let Some(sound) = failure {
            if now
                >= data
                    .last_insert_fail_timestamp
                    .wrapping_add(INSERT_FAIL_SOUND_BUFFER_TICKS)
            {
                data.last_insert_fail_timestamp = now;
                drop(data);
                self.play_sound(world, sound);
            }
            return;
        }
        // Player packet queues run in parallel. Claim the roll without locking out NBT reads.
        if data.inserting {
            return;
        }
        data.inserting = true;
        drop(data);
        if self.is_current(world)
            && world.get_block_state_id(&self.position) == props.to_state_id(&Block::VAULT)
        {
            self.unlock(args, props, now);
        }
        self.data().inserting = false;
    }

    fn unlock(&self, args: UseWithItemArgs<'_>, props: VaultLikeProperties, now: i64) {
        let world = args.world;
        let player = args.player;
        let stack = args.item_stack;
        let inventory = player.inventory();
        let slot = inventory.equipment_slot_index(args.equipment_slot);
        // Loot, display and statistic handlers can replace the vault or change the hand.
        let still_valid = || {
            self.is_current(world)
                && world.get_block_state_id(&self.position) == props.to_state_id(&Block::VAULT)
                && Arc::ptr_eq(&player.world(), world)
                && slot == inventory.equipment_slot_index(args.equipment_slot)
                && slot.is_some_and(|index| inventory.get_stack(index).are_equal(stack))
        };
        let table_key = &self.config.loot_table;
        if world.cancelled_by_plugin(|| LootGenerateEvent::new(table_key.clone())) || !still_valid()
        {
            return;
        }
        let Some(table) = world.get_loot_table(table_key) else {
            return;
        };
        let params = LootContextParameters {
            world: Some(world),
            position: Some(self.position.to_centered_f64()),
            this_entity: Some(player.as_ref()),
            tool: Some(stack.clone()),
            luck: player.living_entity.get_attribute_value(&Attributes::LUCK) as f32,
            world_time: world.get_time_of_day() as u64,
            ..Default::default()
        };
        let items = generate_loot_with_optional_seed(world, table_key, &table, 0, &params, false);
        if items.is_empty() {
            return;
        }
        let event = BlockDispenseLootEvent::new(self.position, world.clone(), items);
        let Some(event) = world.fire_block_event(&self.position, &Block::VAULT, event) else {
            return;
        };
        let Some(next) = event.items.last() else {
            return;
        };
        if !still_valid() {
            return;
        }
        let display = self.should_display(world, next);
        if !still_valid() {
            return;
        }
        player.increment_stat(StatisticCategory::Used, i32::from(stack.item.id), 1);
        if !still_valid() {
            return;
        }
        let display_item = display.then(|| next.clone());
        if !self.set_vault_state(world, props, VaultState::Unlocking, || {
            // Retain the item id at zero so hand sync treats a damageable key as transferred.
            if player.gamemode.load() != GameMode::Creative {
                stack.decrement(self.config.key_item.item_count);
            }
            let mut data = self.data();
            if let Some(item) = display_item {
                data.set_display_item(item);
            }
            data.total_ejections_needed = event.items.len() as i32;
            data.items_to_eject = event.items;
            data.pause_until(now.wrapping_add(UNLOCKING_DELAY_TICKS));
            data.add_to_rewarded_players(player.gameprofile.id);
            self.changes.mark_changed();
        }) {
            return;
        }
        self.update_connected_players(world, self.config.deactivation_range);
    }

    fn tick_and_get_next(&self, world: &Arc<World>, state: VaultState, now: i64) -> VaultState {
        let mut data = self.data();
        // Every branch pauses. A save waits for the data lock, so it can't miss the new time.
        self.changes.mark_changed();
        match state {
            VaultState::Unlocking => {
                data.pause_until(now.wrapping_add(DELAY_BEFORE_FIRST_EJECTION_TICKS));
                return VaultState::Ejecting;
            }
            VaultState::Ejecting => {
                let progress = data.ejection_progress();
                if let Some(item) = data.items_to_eject.pop() {
                    data.pause_until(now.wrapping_add(DELAY_BETWEEN_EJECTIONS_TICKS));
                    drop(data);
                    self.eject_result_item(world, item, progress);
                    self.display_next_item(world);
                    return VaultState::Ejecting;
                }
                data.total_ejections_needed = 0;
            }
            VaultState::Active | VaultState::Inactive => {}
        }
        data.pause_until(now.wrapping_add(UPDATE_CONNECTED_PLAYERS_TICK_RATE));
        drop(data);
        let range = if state == VaultState::Inactive {
            self.config.activation_range
        } else {
            self.config.deactivation_range
        };
        self.update_connected_players(world, range);
        if self.data().connected_players.is_empty() {
            VaultState::Inactive
        } else {
            VaultState::Active
        }
    }

    fn update_connected_players(&self, world: &World, range: f64) {
        let mut players = PlayerDetector::IncludingCreativePlayers.detect_players(
            world,
            self.position,
            range,
            false,
        );
        let mut data = self.data();
        players.retain(|id| !data.rewarded_players.contains(id));
        if players.len() != data.connected_players.len()
            || players
                .iter()
                .any(|id| !data.connected_players.contains(id))
        {
            data.connected_players = players;
            data.shared_dirty = true;
            self.changes.mark_changed();
        }
    }

    fn set_vault_state(
        &self,
        world: &Arc<World>,
        mut props: VaultLikeProperties,
        next: VaultState,
        commit: impl FnOnce(),
    ) -> bool {
        let expected = props.to_state_id(&Block::VAULT);
        let previous = props.vault_state;
        props.vault_state = next;
        let changed = world.set_block_state_if(
            &self.position,
            props.to_state_id(&Block::VAULT),
            BlockFlags::NOTIFY_ALL,
            |state| {
                if state != expected {
                    return false;
                }
                let Some(live) = world.block_entities.get(&self.position.chunk_position()) else {
                    return false;
                };
                if !live
                    .get(&self.position)
                    .is_some_and(|entity| std::ptr::addr_eq(entity.as_ref(), self))
                {
                    return false;
                }
                // Commit under the block write lock, before neighbour callbacks or a save.
                commit();
                true
            },
        );
        if changed.is_none() {
            return false;
        }
        if previous == VaultState::Ejecting {
            self.play_sound(world, Sound::BlockVaultCloseShutter);
        }
        match next {
            VaultState::Inactive => {
                self.set_display_item(ItemStack::EMPTY.clone());
                world.sync_world_event(
                    WorldEvent::AnimationVaultDeactivate,
                    self.position,
                    i32::from(props.ominous),
                );
            }
            VaultState::Active => {
                if self.data().display_item.is_empty() {
                    self.cycle_display_item(world);
                    if !self.is_current(world)
                        || world.get_block_state_id(&self.position)
                            != props.to_state_id(&Block::VAULT)
                    {
                        return true;
                    }
                }
                world.sync_world_event(
                    WorldEvent::AnimationVaultActivate,
                    self.position,
                    i32::from(props.ominous),
                );
            }
            VaultState::Unlocking => self.play_sound(world, Sound::BlockVaultInsertItem),
            VaultState::Ejecting => self.play_sound(world, Sound::BlockVaultOpenShutter),
        }
        true
    }

    fn display_next_item(&self, world: &Arc<World>) {
        let next = self
            .data()
            .items_to_eject
            .last()
            .unwrap_or(ItemStack::EMPTY)
            .clone();
        if self.should_display(world, &next) {
            self.set_display_item(next);
        }
    }

    fn should_display(&self, world: &Arc<World>, item: &ItemStack) -> bool {
        if item.is_empty() {
            return true;
        }
        if self.data().display_item.are_equal(item) {
            return false;
        }
        let event = VaultDisplayItemEvent::new(self.position, world.clone(), item.clone());
        world
            .fire_block_event(&self.position, &Block::VAULT, event)
            .is_some()
    }

    fn cycle_display_item(&self, world: &Arc<World>) {
        let table_key = self
            .config
            .override_loot_table_to_display
            .as_ref()
            .unwrap_or(&self.config.loot_table);
        let mut item = ItemStack::EMPTY.clone();
        if !self.config.key_item.is_empty()
            && let Some(table) = world.get_loot_table(table_key)
        {
            let params = LootContextParameters {
                world: Some(world),
                position: Some(self.position.to_centered_f64()),
                world_time: world.get_time_of_day() as u64,
                ..Default::default()
            };
            let mut random = world.random.lock().unwrap_or_else(PoisonError::into_inner);
            let mut items = table.generate_loot_with_random(&mut *random, &params);
            if !items.is_empty() {
                let index = random.next_bounded_i32(items.len() as i32);
                item = items.swap_remove(index as usize);
            }
        }
        if self.should_display(world, &item) {
            self.set_display_item(item);
        }
    }

    fn eject_result_item(&self, world: &Arc<World>, item: ItemStack, progress: f32) {
        let position = self.position.to_centered_f64().add_raw(0.0, 0.7, 0.0);
        DispenserBlock::spawn_item(
            world,
            item,
            2.0,
            Facing::Up,
            position,
            0,
            |entity, stack| world.fire_item_spawn_event(entity, stack),
        );
        world.sync_world_event(WorldEvent::AnimationVaultEjectItem, self.position, 0);
        world.play_sound_fine(
            Sound::BlockVaultEjectItem,
            SoundCategory::Blocks,
            &self.position.to_centered_f64(),
            1.0,
            0.8 + 0.4 * progress,
        );
    }
}

impl VaultData {
    /// Returns whether the item changed.
    fn set_display_item(&mut self, item: ItemStack) -> bool {
        let changed = !self.display_item.are_equal(&item);
        if changed {
            self.display_item = item;
            self.shared_dirty = true;
        }
        changed
    }

    const fn pause_until(&mut self, time: i64) {
        self.state_updating_resumes_at = time;
    }

    fn ejection_progress(&self) -> f32 {
        if self.total_ejections_needed == 1 {
            1.0
        } else {
            1.0 - (self.items_to_eject.len() as f32 - 1.0)
                / (self.total_ejections_needed as f32 - 1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestWorld;
    use pumpkin_world::chunk::ChunkData;

    #[tokio::test]
    async fn vault_changes_are_saved_by_the_flush() -> Result<(), &'static str> {
        let world = TestWorld::new();
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(&pos, Block::VAULT.default_state.id, BlockFlags::NOTIFY_ALL);
        world.flush_block_entities();
        let entity = world.get_block_entity(&pos).ok_or("missing vault")?;
        let vault = entity
            .as_any()
            .downcast_ref::<VaultBlockEntity>()
            .ok_or("wrong entity")?;
        assert!(!vault.is_dirty() && !vault.is_comparator_dirty());

        vault.tick_and_get_next(&world, VaultState::Unlocking, 100);
        assert!(vault.is_dirty() && vault.is_comparator_dirty());
        world.flush_block_entities();
        assert!(!vault.is_dirty() && !vault.is_comparator_dirty());
        let resumes_at = world
            .level
            .read_chunk_sync(&pos.chunk_position(), |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&pos)?
                    .get_compound("server_data")?
                    .get_long("state_updating_resumes_at")
            })
            .flatten();
        assert_eq!(resumes_at, Some(100 + DELAY_BEFORE_FIRST_EJECTION_TICKS));

        vault.set_display_item(ItemStack::EMPTY.clone());
        assert!(!vault.is_dirty(), "an equal display item is no change");
        vault.set_display_item(ItemStack::new(1, &pumpkin_data::item::Item::DIAMOND));
        assert!(vault.is_dirty() && vault.is_comparator_dirty());
        Ok(())
    }

    #[tokio::test]
    async fn stale_vault_unlock_cannot_commit() -> Result<(), &'static str> {
        let world = TestWorld::new();
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let mut props = VaultLikeProperties::default(&Block::VAULT);
        props.vault_state = VaultState::Active;
        let active = props.to_state_id(&Block::VAULT);
        world.set_block_state(&pos, active, BlockFlags::NOTIFY_ALL);
        let entity = world.get_block_entity(&pos).ok_or("missing vault")?;
        let vault = entity
            .as_any()
            .downcast_ref::<VaultBlockEntity>()
            .ok_or("wrong entity")?;
        let try_unlock = || {
            let mut committed = false;
            assert!(
                !vault.set_vault_state(&world, props, VaultState::Unlocking, || committed = true)
            );
            assert!(!committed);
        };

        let mut edited = props;
        edited.ominous = !props.ominous;
        world.set_block_state(
            &pos,
            edited.to_state_id(&Block::VAULT),
            BlockFlags::NOTIFY_ALL,
        );
        try_unlock();
        world.set_block_state(&pos, active, BlockFlags::NOTIFY_ALL);
        world.add_block_entity(Arc::new(VaultBlockEntity::new(pos)));
        try_unlock();
        assert_eq!(world.get_block_state_id(&pos), active);
        Ok(())
    }
}
