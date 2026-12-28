use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::identifier::Identifier;
use rustc_hash::FxHashSet;
use uuid::Uuid;

const TRIAL_CHAMBERS_REWARD: &str = "minecraft:chests/trial_chambers/reward";
const DEFAULT_ACTIVATION_RANGE: f64 = 4.0;
const DEFAULT_DEACTIVATION_RANGE: f64 = 4.5;
const MAX_REWARD_PLAYERS: usize = 128;

pub(super) struct VaultConfig {
    pub(super) loot_table: String,
    pub(super) activation_range: f64,
    pub(super) deactivation_range: f64,
    pub(super) key_item: ItemStack,
    pub(super) override_loot_table_to_display: Option<String>,
}

impl Default for VaultConfig {
    fn default() -> Self {
        Self {
            loot_table: TRIAL_CHAMBERS_REWARD.to_owned(),
            activation_range: DEFAULT_ACTIVATION_RANGE,
            deactivation_range: DEFAULT_DEACTIVATION_RANGE,
            key_item: ItemStack::new(1, &Item::TRIAL_KEY),
            override_loot_table_to_display: None,
        }
    }
}

impl VaultConfig {
    pub(super) fn from_nbt(nbt: &NbtCompound) -> Self {
        let Some(config) = nbt.get_compound("config") else {
            return Self::default();
        };
        let activation_range = config
            .get_numeric_double("activation_range")
            .unwrap_or(DEFAULT_ACTIVATION_RANGE);
        let deactivation_range = config
            .get_numeric_double("deactivation_range")
            .unwrap_or(DEFAULT_DEACTIVATION_RANGE);
        if activation_range > deactivation_range {
            return Self::default();
        }
        let table = |key| {
            Identifier::parse(config.get_string(key)?)
                .ok()
                .map(|id| id.to_string())
        };
        Self {
            loot_table: table("loot_table").unwrap_or_else(|| TRIAL_CHAMBERS_REWARD.to_owned()),
            activation_range,
            deactivation_range,
            // Only an absent or invalid config defaults to a trial key.
            key_item: read_optional_stack(config, "key_item"),
            override_loot_table_to_display: table("override_loot_table_to_display"),
        }
    }

    pub(super) fn is_valid_to_insert(&self, stack: &ItemStack) -> bool {
        let key = &self.key_item;
        if stack.item != key.item || stack.item_count < key.item_count {
            return false;
        }
        // The item supplies the same defaults on both sides. Only patched IDs can differ.
        key.patch.iter().chain(&stack.patch).all(|(id, _)| {
            match (
                key.get_data_component_by_id(*id),
                stack.get_data_component_by_id(*id),
            ) {
                (Some(a), Some(b)) => a.equal(b),
                (None, None) => true,
                _ => false,
            }
        })
    }

    pub(super) fn write_nbt(&self, nbt: &mut NbtCompound) {
        let mut config = NbtCompound::new();
        if self.loot_table != TRIAL_CHAMBERS_REWARD {
            config.put_string("loot_table", self.loot_table.clone());
        }
        if self.activation_range != DEFAULT_ACTIVATION_RANGE {
            config.put_double("activation_range", self.activation_range);
        }
        if self.deactivation_range != DEFAULT_DEACTIVATION_RANGE {
            config.put_double("deactivation_range", self.deactivation_range);
        }
        if let Some(key) = self.key_item.to_nbt() {
            config.put_compound("key_item", key);
        }
        if let Some(table) = &self.override_loot_table_to_display {
            config.put_string("override_loot_table_to_display", table.clone());
        }
        nbt.put_compound("config", config);
    }
}

fn read_optional_stack(nbt: &NbtCompound, key: &str) -> ItemStack {
    nbt.get_compound(key)
        .and_then(ItemStack::read_item_stack)
        .unwrap_or_else(|| ItemStack::EMPTY.clone())
}

fn read_players(nbt: &NbtCompound, key: &str) -> Vec<Uuid> {
    let mut players = nbt
        .get_list(key)
        .unwrap_or_default()
        .iter()
        .map(NbtTag::extract_uuid)
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    let mut seen = FxHashSet::default();
    players.retain(|player| seen.insert(*player));
    players
}

fn write_players(nbt: &mut NbtCompound, key: &str, players: &[Uuid]) {
    if !players.is_empty() {
        nbt.put_list(key, players.iter().copied().map(NbtTag::uuid).collect());
    }
}

pub(super) struct VaultData {
    pub(super) rewarded_players: Vec<Uuid>,
    pub(super) state_updating_resumes_at: i64,
    pub(super) items_to_eject: Vec<ItemStack>,
    pub(super) total_ejections_needed: i32,
    pub(super) last_insert_fail_timestamp: i64,
    pub(super) inserting: bool,
    pub(super) server_dirty: bool,
    pub(super) display_item: ItemStack,
    pub(super) connected_players: Vec<Uuid>,
    pub(super) connected_particles_range: f64,
    pub(super) shared_dirty: bool,
}

impl Default for VaultData {
    fn default() -> Self {
        Self {
            rewarded_players: Vec::new(),
            state_updating_resumes_at: 0,
            items_to_eject: Vec::new(),
            total_ejections_needed: 0,
            last_insert_fail_timestamp: 0,
            inserting: false,
            server_dirty: false,
            display_item: ItemStack::EMPTY.clone(),
            connected_players: Vec::new(),
            connected_particles_range: DEFAULT_DEACTIVATION_RANGE,
            shared_dirty: false,
        }
    }
}

impl VaultData {
    pub(super) fn add_to_rewarded_players(&mut self, player: Uuid) {
        if !self.rewarded_players.contains(&player) {
            self.rewarded_players.push(player);
        }
        if self.rewarded_players.len() > MAX_REWARD_PLAYERS {
            self.rewarded_players.remove(0);
        }
        self.server_dirty = true;
    }

    pub(super) fn from_nbt(nbt: &NbtCompound) -> Self {
        let mut data = Self::default();
        if let Some(server) = nbt.get_compound("server_data") {
            data.rewarded_players = read_players(server, "rewarded_players");
            data.state_updating_resumes_at = server
                .get_numeric_long("state_updating_resumes_at")
                .unwrap_or_default();
            data.items_to_eject = server
                .get_list("items_to_eject")
                .unwrap_or_default()
                .iter()
                .map(|tag| ItemStack::read_item_stack(tag.extract_compound()?))
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default();
            // VaultServerData.set skips total_ejections_needed on load.
        }
        if let Some(shared) = nbt.get_compound("shared_data") {
            data.display_item = read_optional_stack(shared, "display_item");
            data.connected_players = read_players(shared, "connected_players");
            data.connected_particles_range = shared
                .get_numeric_double("connected_particles_range")
                .unwrap_or(DEFAULT_DEACTIVATION_RANGE);
        }
        data
    }

    pub(super) fn write_shared(&self, nbt: &mut NbtCompound) {
        let mut shared = NbtCompound::new();
        if let Some(stack) = self.display_item.to_nbt() {
            shared.put_compound("display_item", stack);
        }
        write_players(&mut shared, "connected_players", &self.connected_players);
        if self.connected_particles_range != DEFAULT_DEACTIVATION_RANGE {
            shared.put_double("connected_particles_range", self.connected_particles_range);
        }
        nbt.put_compound("shared_data", shared);
    }

    pub(super) fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_shared(nbt);
        let mut server = NbtCompound::new();
        write_players(&mut server, "rewarded_players", &self.rewarded_players);
        if self.state_updating_resumes_at != 0 {
            server.put_long("state_updating_resumes_at", self.state_updating_resumes_at);
        }
        if !self.items_to_eject.is_empty() {
            let items = self
                .items_to_eject
                .iter()
                .filter_map(ItemStack::to_nbt)
                .map(NbtTag::Compound)
                .collect();
            server.put_list("items_to_eject", items);
        }
        if self.total_ejections_needed != 0 {
            server.put_int("total_ejections_needed", self.total_ejections_needed);
        }
        nbt.put_compound("server_data", server);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_key_and_invalid_config_have_different_defaults() {
        let mut nbt = NbtCompound::new();
        assert_eq!(
            VaultConfig::from_nbt(&nbt).key_item.item.id,
            Item::TRIAL_KEY.id
        );
        let mut config = NbtCompound::new();
        config.put_int("activation_range", 5);
        config.put_float("deactivation_range", 5.0);
        nbt.put_compound("config", config.clone());
        let loaded = VaultConfig::from_nbt(&nbt);
        assert!(loaded.key_item.is_empty());
        assert_eq!(loaded.activation_range, 5.0);
        config.put_byte("activation_range", 6);
        nbt.put_compound("config", config);
        assert_eq!(
            VaultConfig::from_nbt(&nbt).key_item.item.id,
            Item::TRIAL_KEY.id
        );
    }

    #[test]
    fn vault_key_compares_effective_components() {
        use pumpkin_data::data_component_impl::MaxStackSizeImpl;

        let mut components = NbtCompound::new();
        components.put_int("minecraft:max_stack_size", 64);
        let mut key = NbtCompound::new();
        key.put_string("id", "minecraft:trial_key".into());
        key.put_compound("components", components);
        let mut config = NbtCompound::new();
        config.put_compound("key_item", key);
        let mut nbt = NbtCompound::new();
        nbt.put_compound("config", config);
        let config = VaultConfig::from_nbt(&nbt);
        let mut held = ItemStack::new(1, &Item::TRIAL_KEY);
        assert!(config.is_valid_to_insert(&held));
        held.set_data_component(MaxStackSizeImpl { size: 16 });
        assert!(!config.is_valid_to_insert(&held));
        assert!(!VaultConfig::default().is_valid_to_insert(&held));
    }

    #[test]
    fn reload_preserves_order_but_resets_progress() -> Result<(), &'static str> {
        let mut data = VaultData {
            items_to_eject: vec![
                ItemStack::new(2, &Item::EMERALD),
                ItemStack::new(1, &Item::DIAMOND),
            ],
            total_ejections_needed: 2,
            state_updating_resumes_at: 123,
            last_insert_fail_timestamp: 87,
            ..VaultData::default()
        };
        for id in 1..=128 {
            data.add_to_rewarded_players(Uuid::from_u128(id));
        }
        let mut nbt = NbtCompound::new();
        data.write_nbt(&mut nbt);
        let server = nbt.get_compound("server_data").ok_or("server data")?;
        assert_eq!(server.get_int("total_ejections_needed"), Some(2));
        let mut loaded = VaultData::from_nbt(&nbt);
        assert_eq!(loaded.total_ejections_needed, 0);
        assert_eq!(loaded.last_insert_fail_timestamp, 0);
        assert_eq!(loaded.state_updating_resumes_at, 123);
        assert_eq!(
            loaded.items_to_eject.pop().ok_or("last item")?.item.id,
            Item::DIAMOND.id
        );
        assert_eq!(
            loaded.items_to_eject.pop().ok_or("first item")?.item_count,
            2
        );
        loaded.add_to_rewarded_players(Uuid::from_u128(129));
        assert_eq!(loaded.rewarded_players.len(), 128);
        assert_eq!(loaded.rewarded_players.first(), Some(&Uuid::from_u128(2)));
        Ok(())
    }
}
