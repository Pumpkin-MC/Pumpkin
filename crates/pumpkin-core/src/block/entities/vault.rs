use super::BlockEntity;
use crate::block::blocks::redstone::dispenser::DispenserBlock;
use crate::entity::EntityBase;
use crate::world::loot::{LootContextParameters, generate_loot_from_handle};
use pumpkin_data::Block;
use pumpkin_data::block_properties::{VaultLikeProperties, VaultState};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::world::WorldEvent;
use pumpkin_nbt::Nbt;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::CBlockEntityData;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;
use rand::seq::IndexedRandom;
use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub struct VaultBlockEntity {
    pub position: BlockPos,
    pub config: Mutex<Option<NbtCompound>>,
    pub server_data: Mutex<Option<NbtCompound>>,
    pub shared_data: Mutex<Option<NbtCompound>>,
    /// Vanilla `VaultServerData.rewardedPlayers`: insertion ordered and capped at 128.
    pub rewarded_players: Mutex<Vec<Uuid>>,
    items_to_eject: Mutex<Vec<ItemStack>>,
    total_ejections_needed: AtomicI32,
    state_updating_resumes_at: AtomicI64,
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
        let server_data = nbt.get_compound("server_data").cloned();
        let rewarded_players = server_data
            .as_ref()
            .and_then(|data| data.get_list("rewarded_players"))
            .map(|list| list.iter().filter_map(rewarded_player_from_nbt).collect())
            .unwrap_or_default();
        let state_updating_resumes_at = server_data
            .as_ref()
            .and_then(|data| data.get_long("state_updating_resumes_at"))
            .unwrap_or(0);
        let items_to_eject = server_data
            .as_ref()
            .and_then(|data| data.get_list("items_to_eject"))
            .map(|list| {
                list.iter()
                    .filter_map(|tag| match tag {
                        NbtTag::Compound(compound) => ItemStack::read_item_stack(compound),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let total_ejections_needed = server_data
            .as_ref()
            .and_then(|data| data.get_int("total_ejections_needed"))
            .unwrap_or(0);
        Self {
            position,
            config: Mutex::new(nbt.get_compound("config").cloned()),
            server_data: Mutex::new(server_data),
            shared_data: Mutex::new(nbt.get_compound("shared_data").cloned()),
            rewarded_players: Mutex::new(rewarded_players),
            items_to_eject: Mutex::new(items_to_eject),
            total_ejections_needed: AtomicI32::new(total_ejections_needed),
            state_updating_resumes_at: AtomicI64::new(state_updating_resumes_at),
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

    fn tick(&self, world: &Arc<crate::world::World>) {
        let now = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age;
        if now < self.state_updating_resumes_at.load(Ordering::Relaxed) {
            return;
        }

        let (block, state) = world.get_block_and_state(&self.position);
        if block != &Block::VAULT {
            return;
        }
        let props = VaultLikeProperties::from_state_id(state.id);
        match props.vault_state {
            VaultState::Unlocking => {
                self.set_state_updating_resumes_at(now + 20);
                self.apply_state(world, block, props, VaultState::Ejecting);
                return;
            }
            VaultState::Ejecting => {
                self.tick_ejecting(world, block, props, now);
                return;
            }
            VaultState::Inactive | VaultState::Active => {}
        }

        let range = if props.vault_state == VaultState::Inactive {
            self.config_double("activation_range", 4.0)
        } else {
            self.config_double("deactivation_range", 4.5)
        };
        let connected_players = self.connected_players_in_range(world, range);
        let next_state = if connected_players.is_empty() {
            VaultState::Inactive
        } else {
            VaultState::Active
        };
        let transitioned = next_state != props.vault_state;

        if transitioned {
            self.apply_state(world, block, props, next_state);
        }
        if self.set_connected_players(&connected_players) {
            self.send_shared_data(world);
        }

        if next_state == VaultState::Active && !transitioned && now % 20 == 0 {
            self.cycle_display_item(world, props.ominous);
        }

        self.set_state_updating_resumes_at(now + 20);
    }
}

impl VaultBlockEntity {
    pub const ID: &'static str = "minecraft:vault";
    /// Vanilla `VaultServerData.MAX_REWARD_PLAYERS`.
    const MAX_REWARD_PLAYERS: usize = 128;

    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            config: Mutex::new(None),
            server_data: Mutex::new(None),
            shared_data: Mutex::new(None),
            rewarded_players: Mutex::new(Vec::new()),
            items_to_eject: Mutex::new(Vec::new()),
            total_ejections_needed: AtomicI32::new(0),
            state_updating_resumes_at: AtomicI64::new(0),
        }
    }

    pub fn has_rewarded(&self, player_id: &Uuid) -> bool {
        self.rewarded_players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(player_id)
    }

    pub fn mark_rewarded(&self, player_id: Uuid) {
        let mut players = self
            .rewarded_players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if players.contains(&player_id) {
            return;
        }
        players.push(player_id);
        if players.len() > Self::MAX_REWARD_PLAYERS {
            players.remove(0);
        }

        let mut server_data = self
            .server_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let data = server_data.get_or_insert_with(NbtCompound::new);
        let rewarded: Vec<NbtTag> = players
            .iter()
            .map(|id| NbtTag::IntArray(rewarded_player_to_nbt(*id).to_vec()))
            .collect();
        data.put("rewarded_players", NbtTag::List(rewarded));
    }

    fn config_double(&self, key: &str, default: f64) -> f64 {
        self.config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|config| config.get_double(key))
            .unwrap_or(default)
    }

    fn set_state_updating_resumes_at(&self, game_time: i64) {
        self.state_updating_resumes_at
            .store(game_time, Ordering::Relaxed);
        let mut server_data = self
            .server_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let data = server_data.get_or_insert_with(NbtCompound::new);
        data.put_long("state_updating_resumes_at", game_time);
    }

    fn has_player_in_range(&self, world: &Arc<crate::world::World>, range: f64) -> bool {
        !self.connected_players_in_range(world, range).is_empty()
    }

    fn connected_players_in_range(
        &self,
        world: &Arc<crate::world::World>,
        range: f64,
    ) -> Vec<Uuid> {
        let range_squared = range * range;
        let mut players = Vec::new();
        for player in world.players.load().iter() {
            if player.gamemode.load() == GameMode::Spectator
                || self.has_rewarded(&player.gameprofile.id)
            {
                continue;
            }
            let player_pos = player.get_entity().block_pos.load();
            let dx = f64::from(player_pos.0.x - self.position.0.x);
            let dy = f64::from(player_pos.0.y - self.position.0.y);
            let dz = f64::from(player_pos.0.z - self.position.0.z);
            if dx * dx + dy * dy + dz * dz < range_squared {
                players.push(player.gameprofile.id);
            }
        }
        players
    }

    fn has_display_item(&self) -> bool {
        self.shared_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|data| data.get_compound("display_item"))
            .and_then(ItemStack::read_item_stack)
            .is_some_and(|stack| !stack.is_empty())
    }

    fn set_connected_players(&self, players: &[Uuid]) -> bool {
        let mut shared_data = self
            .shared_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let data = shared_data.get_or_insert_with(NbtCompound::new);
        let current: Vec<Uuid> = data
            .get_list("connected_players")
            .map(|list| list.iter().filter_map(rewarded_player_from_nbt).collect())
            .unwrap_or_default();
        if current.len() == players.len() && players.iter().all(|id| current.contains(id)) {
            return false;
        }
        let connected: Vec<NbtTag> = players
            .iter()
            .map(|id| NbtTag::IntArray(rewarded_player_to_nbt(*id).to_vec()))
            .collect();
        data.put("connected_players", NbtTag::List(connected));
        true
    }

    fn apply_state(
        &self,
        world: &Arc<crate::world::World>,
        block: &'static Block,
        from: VaultLikeProperties,
        next: VaultState,
    ) {
        let mut props = from;
        props.vault_state = next;
        world.set_block_state(
            &self.position,
            props.to_state_id(block),
            BlockFlags::NOTIFY_ALL,
        );

        match next {
            VaultState::Unlocking => world.play_sound(
                Sound::BlockVaultInsertItem,
                SoundCategory::Blocks,
                &self.position.to_f64(),
            ),
            VaultState::Ejecting => world.play_sound(
                Sound::BlockVaultOpenShutter,
                SoundCategory::Blocks,
                &self.position.to_f64(),
            ),
            VaultState::Active => {
                world.sync_world_event(
                    WorldEvent::AnimationVaultActivate,
                    self.position,
                    i32::from(props.ominous),
                );
                if !self.has_display_item() {
                    self.cycle_display_item(world, props.ominous);
                }
            }
            VaultState::Inactive => {
                if self.set_display_item(ItemStack::EMPTY) {
                    self.send_shared_data(world);
                }
                world.sync_world_event(
                    WorldEvent::AnimationVaultDeactivate,
                    self.position,
                    i32::from(props.ominous),
                );
            }
        }

        if from.vault_state == VaultState::Ejecting && next != VaultState::Ejecting {
            world.play_sound(
                Sound::BlockVaultCloseShutter,
                SoundCategory::Blocks,
                &self.position.to_f64(),
            );
        }
    }

    fn tick_ejecting(
        &self,
        world: &Arc<crate::world::World>,
        block: &'static Block,
        props: VaultLikeProperties,
        now: i64,
    ) {
        if let Some(stack) = self.pop_next_item() {
            let progress = self.ejection_progress();
            DispenserBlock::spawn_item(
                world,
                stack,
                2.0,
                pumpkin_data::block_properties::Facing::Up,
                self.position
                    .to_centered_f64()
                    .add(&Vector3::new(0.0, 1.2, 0.0)),
                0,
                |_, _| true,
            );
            world.sync_world_event(WorldEvent::AnimationVaultEjectItem, self.position, 0);
            world.play_sound_fine(
                Sound::BlockVaultEjectItem,
                SoundCategory::Blocks,
                &self.position.to_centered_f64(),
                1.0,
                0.8 + 0.4 * progress,
            );
            let next = self
                .items_to_eject
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .last()
                .cloned();
            self.set_display_item(next.as_ref().unwrap_or(ItemStack::EMPTY));
            self.send_shared_data(world);
            self.set_state_updating_resumes_at(now + 20);
        } else {
            self.finish_ejection();
            self.set_state_updating_resumes_at(now + 20);
            let range = self.config_double("deactivation_range", 4.5);
            let next = if self.has_player_in_range(world, range) {
                VaultState::Active
            } else {
                VaultState::Inactive
            };
            self.apply_state(world, block, props, next);
        }
    }

    /// Starts the vanilla `UNLOCKING` state and queues the resolved rewards.
    pub(crate) fn begin_unlocking(&self, items: Vec<ItemStack>, game_time: i64) {
        self.set_items_to_eject(items);
        if let Some(next) = self
            .items_to_eject
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last()
            .cloned()
        {
            self.set_display_item(&next);
        }
        self.set_state_updating_resumes_at(game_time + 14);
    }

    fn set_items_to_eject(&self, items: Vec<ItemStack>) {
        self.total_ejections_needed
            .store(items.len() as i32, Ordering::Relaxed);
        *self
            .items_to_eject
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = items;
        self.store_items_to_eject();
    }

    fn pop_next_item(&self) -> Option<ItemStack> {
        let item = self
            .items_to_eject
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop();
        self.store_items_to_eject();
        item
    }

    fn finish_ejection(&self) {
        self.total_ejections_needed.store(0, Ordering::Relaxed);
        self.items_to_eject
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.store_items_to_eject();
    }

    fn ejection_progress(&self) -> f32 {
        let total = self.total_ejections_needed.load(Ordering::Relaxed);
        let remaining = self
            .items_to_eject
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len() as f32;
        if total == 1 {
            1.0
        } else {
            1.0 - (remaining - 1.0) / (total as f32 - 1.0)
        }
    }

    fn store_items_to_eject(&self) {
        let items = self
            .items_to_eject
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let list: Vec<NbtTag> = items
            .iter()
            .filter_map(|stack| stack.to_nbt().map(NbtTag::Compound))
            .collect();
        let mut server_data = self
            .server_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let data = server_data.get_or_insert_with(NbtCompound::new);
        data.put("items_to_eject", NbtTag::List(list));
        data.put_int(
            "total_ejections_needed",
            self.total_ejections_needed.load(Ordering::Relaxed),
        );
    }

    fn loot_table_key(&self, ominous: bool) -> String {
        self.config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|config| {
                config
                    .get_string("override_loot_table_to_display")
                    .or_else(|| config.get_string("loot_table"))
            })
            .map_or_else(
                || {
                    if ominous {
                        "minecraft:chests/trial_chambers/reward_ominous".to_string()
                    } else {
                        "minecraft:chests/trial_chambers/reward".to_string()
                    }
                },
                str::to_owned,
            )
    }

    fn cycle_display_item(&self, world: &Arc<crate::world::World>, ominous: bool) {
        let loot_table_key = self.loot_table_key(ominous);
        let display_item = world
            .get_loot_table(&loot_table_key)
            .and_then(|handle| {
                let params = LootContextParameters {
                    world: Some(world),
                    position: Some(self.position.to_centered_f64()),
                    ..Default::default()
                };
                generate_loot_from_handle(&handle, rand::random(), &params)
                    .choose(&mut rand::rng())
                    .cloned()
            })
            .unwrap_or_else(|| ItemStack::EMPTY.clone());

        if self.set_display_item(&display_item) {
            self.send_shared_data(world);
        }
    }

    fn set_display_item(&self, stack: &ItemStack) -> bool {
        let mut shared_data = self
            .shared_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let data = shared_data.get_or_insert_with(NbtCompound::new);
        let current = data
            .get_compound("display_item")
            .and_then(ItemStack::read_item_stack)
            .unwrap_or_else(|| ItemStack::EMPTY.clone());
        if current.are_equal(stack) {
            return false;
        }

        if stack.is_empty() {
            data.child_tags.remove("display_item");
        } else if let Some(nbt) = stack.to_nbt() {
            data.put_compound("display_item", nbt);
        }
        true
    }

    fn send_shared_data(&self, world: &Arc<crate::world::World>) {
        let Some(shared_data) = self.chunk_data_nbt() else {
            return;
        };
        let bytes = Nbt::from(shared_data).write_unnamed();
        world.broadcast_to_chunk(
            self.position.chunk_position(),
            &CBlockEntityData::new(
                self.position,
                VarInt(self.get_id() as i32),
                bytes.as_ref().into(),
            ),
        );
    }
}

const fn rewarded_player_to_nbt(id: Uuid) -> [i32; 4] {
    let raw = id.as_u128();
    let msb = (raw >> 64) as u64;
    let lsb = raw as u64;
    [
        (msb >> 32) as i32,
        msb as i32,
        (lsb >> 32) as i32,
        lsb as i32,
    ]
}

fn rewarded_player_from_nbt(tag: &NbtTag) -> Option<Uuid> {
    let NbtTag::IntArray(array) = tag else {
        return None;
    };
    let [a, b, c, d] = <[i32; 4]>::try_from(array.as_slice()).ok()?;
    let msb = (u64::from(a as u32) << 32) | u64::from(b as u32);
    let lsb = (u64::from(c as u32) << 32) | u64::from(d as u32);
    Some(Uuid::from_u128((u128::from(msb) << 64) | u128::from(lsb)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewarded_players_round_trip_through_server_data() {
        let vault = VaultBlockEntity::new(BlockPos::new(1, 2, 3));
        let first = Uuid::from_u128(0x1234_5678_9abc_def0_8012_3456_789a_bcde);
        let second = Uuid::from_u128(0xfedc_ba98_7654_3210_0fed_cba9_8765_4321);
        vault.mark_rewarded(first);
        vault.mark_rewarded(second);

        let mut nbt = NbtCompound::new();
        vault.write_nbt(&mut nbt);
        let restored = VaultBlockEntity::from_nbt(&nbt, BlockPos::new(1, 2, 3));

        assert!(restored.has_rewarded(&first));
        assert!(restored.has_rewarded(&second));
        assert!(!restored.has_rewarded(&Uuid::from_u128(1)));
    }

    #[test]
    fn rewarded_players_keep_the_newest_128() {
        let vault = VaultBlockEntity::new(BlockPos::new(0, 0, 0));
        for id in 0..129u128 {
            vault.mark_rewarded(Uuid::from_u128(id));
        }

        assert!(!vault.has_rewarded(&Uuid::from_u128(0)));
        assert!(vault.has_rewarded(&Uuid::from_u128(128)));
        assert_eq!(
            vault
                .rewarded_players
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            VaultBlockEntity::MAX_REWARD_PLAYERS
        );
    }

    #[test]
    fn state_resume_round_trips_through_server_data() {
        let vault = VaultBlockEntity::new(BlockPos::new(0, 0, 0));
        vault.set_state_updating_resumes_at(1234);

        let mut nbt = NbtCompound::new();
        vault.write_nbt(&mut nbt);
        let restored = VaultBlockEntity::from_nbt(&nbt, BlockPos::new(0, 0, 0));

        assert_eq!(
            restored.state_updating_resumes_at.load(Ordering::Relaxed),
            1234
        );
    }

    #[test]
    fn display_item_is_stored_and_cleared_once() {
        use pumpkin_data::item::Item;

        let vault = VaultBlockEntity::new(BlockPos::new(0, 0, 0));
        assert!(vault.set_display_item(&ItemStack::new(1, &Item::TRIAL_KEY)));
        assert!(!vault.set_display_item(&ItemStack::new(1, &Item::TRIAL_KEY)));
        assert!(vault.set_display_item(ItemStack::EMPTY));
        assert!(!vault.set_display_item(ItemStack::EMPTY));
    }

    #[test]
    fn connected_players_are_stored_once() {
        let vault = VaultBlockEntity::new(BlockPos::new(0, 0, 0));
        let first = Uuid::from_u128(1);
        let second = Uuid::from_u128(2);

        assert!(vault.set_connected_players(&[first, second]));
        assert!(!vault.set_connected_players(&[second, first]));
        assert!(vault.set_connected_players(&[first]));
        assert!(vault.set_connected_players(&[]));
    }

    #[test]
    fn eject_queue_round_trips_and_reports_progress() {
        use pumpkin_data::item::Item;

        let vault = VaultBlockEntity::new(BlockPos::new(0, 0, 0));
        vault.set_items_to_eject(vec![
            ItemStack::new(1, &Item::TRIAL_KEY),
            ItemStack::new(2, &Item::EMERALD),
        ]);
        assert_eq!(vault.ejection_progress(), 0.0);

        let mut nbt = NbtCompound::new();
        vault.write_nbt(&mut nbt);
        let restored = VaultBlockEntity::from_nbt(&nbt, BlockPos::new(0, 0, 0));
        assert_eq!(
            restored
                .items_to_eject
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            2
        );
        assert_eq!(restored.total_ejections_needed.load(Ordering::Relaxed), 2);

        restored.pop_next_item();
        assert_eq!(restored.ejection_progress(), 1.0);
        restored.finish_ejection();
        assert_eq!(restored.total_ejections_needed.load(Ordering::Relaxed), 0);
    }
}
