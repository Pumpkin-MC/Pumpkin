use crate::{
    HostContext, HostResult,
    common::GameMode,
    permission::{Permission, PermissionLevel},
    player::{CommandFailure, parse_ban_expiry},
    uuid::Uuid,
    world_chunks::GeneratorPhases,
};
use pumpkin_config::{op::Op, whitelist::WhitelistEntry as CoreWhitelistEntry};
use pumpkin_core::{
    command::CommandSender as CoreCommandSender,
    data::{
        SaveJSONConfiguration,
        banlist_serializer::{
            BannedIpEntry as CoreBannedIpEntry, BannedPlayerEntry as CoreBannedPlayerEntry,
        },
        datapack::dynamic_registry_manager::RegisterEntryError,
    },
    net::DisconnectReason,
    plugin::permissions,
    server::Server as CoreServer,
};
use pumpkin_data::dimension::Dimension as CoreDimension;
use pumpkin_macros::api;
use pumpkin_nbt::{Nbt, compound::NbtCompound};
use pumpkin_protocol::java::client::play::CDeleteChat;
use pumpkin_util::{PermissionLvl, identifier::Identifier};
use pumpkin_world::generation::generator::{
    HybridChunkGenerator, VanillaGenerator, WorldGenerator,
};
use ref_cast::RefCast;
use std::{
    net::IpAddr,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak,
        atomic::Ordering,
    },
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub const API_SINCE: &str = "0.1.0";
pub const API_REEXPORTS: &[&str] = &[
    "player.known-server-link",
    "player.server-link-label",
    "datapack.datapack-info",
];

#[api(import = "player")]
pub type Player = Arc<pumpkin_core::entity::player::Player>;
#[api(import = "world")]
pub type World = Arc<pumpkin_core::world::World>;
#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;
#[api(import = "recipe")]
pub type RecipeManager = Arc<pumpkin_core::server::RecipeManager>;
#[api(import = "enchantments")]
pub type EnchantmentManager = Arc<pumpkin_core::server::enchantment::EnchantmentManager>;
#[api(import = "datapack")]
pub type DatapackManager = Arc<CoreServer>;

#[api(import = "player", mapped)]
pub type BanPlayerOptions = crate::player::BanPlayerOptions;

#[api(import = "player", mapped)]
pub type BanIpOptions = crate::player::BanIpOptions;

#[api(import = "player", mapped)]
pub type ServerLink = crate::player::ServerLink;

#[api(import = "enchantments", mapped)]
pub type CustomEnchantment = crate::enchantments::CustomEnchantment;

#[api(import = "advancement", mapped)]
pub type AdvancementInfo = crate::advancement::AdvancementInfo;

/// Configuration for registering a custom biome in `minecraft:worldgen/biome`.
#[api(since = "0.2.1")]
pub struct CustomBiomeConfig {
    /// Namespaced biome identifier outside the `"minecraft"` namespace (e.g. `"myplugin:crimson_highlands"`).
    pub id: String,
    pub has_precipitation: bool,
    pub temperature: f32,
    pub downfall: f32,
    /// RGB hex color (`0xRRGGBB`) for the sky.
    pub sky_color: u32,
    /// Optional RGB hex color (`0xRRGGBB`) for atmospheric fog.
    pub fog_color: Option<u32>,
    /// RGB hex color (`0xRRGGBB`) for water.
    pub water_color: u32,
    /// Optional RGB hex color (`0xRRGGBB`) for underwater fog.
    pub water_fog_color: Option<u32>,
    /// Optional RGB hex color (`0xRRGGBB`) overriding grass tint.
    pub grass_color: Option<u32>,
    /// Optional RGB hex color (`0xRRGGBB`) overriding foliage tint.
    pub foliage_color: Option<u32>,
}

/// Represents an operator entry in the ops configuration.
#[api]
pub struct OpEntry {
    pub uuid: Uuid,
    pub name: String,
    pub level: PermissionLevel,
    pub bypasses_player_limit: bool,
}

/// Represents a banned player entry in the ban list.
#[api]
pub struct BannedPlayerEntry {
    pub uuid: Uuid,
    pub name: String,
    pub created: String,
    pub source: String,
    pub expires: Option<String>,
    pub reason: String,
}

/// Represents a banned IP entry in the IP ban list.
#[api]
pub struct BannedIpEntry {
    pub ip: String,
    pub created: String,
    pub source: String,
    pub expires: Option<String>,
    pub reason: String,
}

/// Represents a player entry in the server whitelist.
#[api]
pub struct WhitelistEntry {
    pub uuid: Uuid,
    pub name: String,
}

/// Represents the difficulty setting of a Minecraft server.
#[api(structural)]
pub type Difficulty = pumpkin_util::Difficulty;

/// Represents the three main Minecraft dimensions.
#[api]
#[derive(Clone, Copy)]
pub enum Dimension {
    Overworld,
    Nether,
    End,
}

#[api]
pub struct SysInfo {
    pub cpu_count: Option<u32>,
    pub total_memory: Option<u64>,
    pub used_memory: Option<u64>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub pumpkin_version: String,
}

/// Snapshot of server tick timing and tick-rate state.
#[api]
pub struct ServerTickInfo {
    pub tick_rate: f32,
    pub is_frozen: bool,
    pub is_sprinting: bool,
    pub is_stepping: bool,
    pub average_tick_time: f64,
    pub tick_count: i32,
    pub tick_times_nanos: Vec<i64>,
}

/// A vanilla sound registry entry with its numerical ID and resource name.
#[api]
pub struct SoundEntry {
    pub id: u32,
    pub name: String,
}

#[api]
pub enum CommandSender {
    Console,
    Player(Player),
}

impl From<CommandSender> for CoreCommandSender {
    fn from(sender: CommandSender) -> Self {
        match sender {
            CommandSender::Console => Self::Console,
            CommandSender::Player(player) => Self::Player(player),
        }
    }
}

/// A visible command and its usage for a specific sender.
#[api(since = "0.3.0")]
pub struct CommandInfo {
    pub name: String,
    pub description: String,
    pub usage: String,
    pub owner: Option<String>,
    pub aliases: Vec<String>,
}

/// Interface for querying and managing server operators.
#[repr(transparent)]
#[derive(RefCast)]
pub struct OpManager(pub Arc<CoreServer>);

impl<'a> From<&'a Arc<CoreServer>> for &'a OpManager {
    fn from(server: &'a Arc<CoreServer>) -> Self {
        OpManager::ref_cast(server)
    }
}

#[api(resource, mapped)]
impl OpManager {
    /// Checks if a player UUID is currently an operator.
    #[must_use]
    pub fn is_op(&self, id: Uuid) -> bool {
        let uuid = uuid::Uuid::from(id);
        let ops = read_ignore_poison(&self.0.data.operator_config);
        ops.get_entry(&uuid).is_some()
    }

    /// Retrieves the operator entry for a player UUID, if present.
    #[must_use]
    pub fn get_op(&self, id: Uuid) -> Option<OpEntry> {
        let uuid = uuid::Uuid::from(id);
        let ops = read_ignore_poison(&self.0.data.operator_config);
        ops.get_entry(&uuid).map(OpEntry::from)
    }

    /// Gets the effective permission level for a player UUID (returns zero if not op).
    #[must_use]
    pub fn get_permission_level(&self, id: Uuid) -> PermissionLevel {
        let uuid = uuid::Uuid::from(id);
        let ops = read_ignore_poison(&self.0.data.operator_config);
        ops.get_entry(&uuid)
            .map_or(PermissionLevel::Zero, |entry| entry.level.into())
    }

    /// Grants operator status to a player (online or offline) with the specified level and bypass setting.
    #[api(blocking)]
    pub fn op_player(
        &self,
        name: String,
        id: Uuid,
        level: PermissionLevel,
        bypasses_player_limit: bool,
    ) {
        let uuid = uuid::Uuid::from(id);
        let internal_level: PermissionLvl = level.into();

        let mut config = write_ignore_poison(&self.0.data.operator_config);
        if let Some(existing) = config.ops.iter_mut().find(|o| o.uuid == uuid) {
            existing.level = internal_level;
            existing.name = name;
            existing.bypasses_player_limit = bypasses_player_limit;
        } else {
            config
                .ops
                .push(Op::new(uuid, name, internal_level, bypasses_player_limit));
        }
        let player = self.0.get_player_by_uuid(uuid);
        if let Some(player) = &player {
            player.permission_lvl.store(internal_level);
        }
        config.save();
        drop(config);

        if let Some(player) = player {
            player.sync_permissions(&self.0, &self.0.command_dispatcher.load());
        }
    }

    /// Revokes operator status from a player (online or offline). Returns true if the player was previously op.
    #[api(blocking)]
    #[must_use]
    pub fn deop_player(&self, id: Uuid) -> bool {
        let uuid = uuid::Uuid::from(id);
        let mut config = write_ignore_poison(&self.0.data.operator_config);
        let Some(index) = config.ops.iter().position(|o| o.uuid == uuid) else {
            return false;
        };
        config.ops.remove(index);
        let player = self.0.get_player_by_uuid(uuid);
        if let Some(player) = &player {
            player.permission_lvl.store(PermissionLvl::Zero);
        }
        config.save();
        drop(config);

        if let Some(player) = player {
            player.sync_permissions(&self.0, &self.0.command_dispatcher.load());
        }
        true
    }

    /// Returns a list of all operator entries on the server.
    #[must_use]
    pub fn list_ops(&self) -> Vec<OpEntry> {
        let config = read_ignore_poison(&self.0.data.operator_config);
        config.ops.iter().map(OpEntry::from).collect()
    }
}

/// Global manager for player and IP bans.
#[repr(transparent)]
#[derive(RefCast)]
pub struct BanManager(pub Arc<CoreServer>);

impl<'a> From<&'a Arc<CoreServer>> for &'a BanManager {
    fn from(server: &'a Arc<CoreServer>) -> Self {
        BanManager::ref_cast(server)
    }
}

#[api(resource, mapped)]
impl BanManager {
    /// Checks if a player UUID is currently banned.
    #[must_use]
    pub fn is_player_banned(&self, id: Uuid) -> bool {
        let uuid = uuid::Uuid::from(id);
        let now = OffsetDateTime::now_utc();
        let mut list = write_ignore_poison(&self.0.data.banned_player_list);
        list.banned_players
            .retain(|entry| entry.expires.is_none_or(|expires| expires > now));
        list.save();
        list.banned_players.iter().any(|e| e.uuid == uuid)
    }

    /// Retrieves the ban entry for a player UUID, if banned.
    #[must_use]
    pub fn get_player_ban(&self, id: Uuid) -> Option<BannedPlayerEntry> {
        let uuid = uuid::Uuid::from(id);
        let now = OffsetDateTime::now_utc();
        let mut list = write_ignore_poison(&self.0.data.banned_player_list);
        list.banned_players
            .retain(|entry| entry.expires.is_none_or(|expires| expires > now));
        list.save();
        list.banned_players
            .iter()
            .find(|e| e.uuid == uuid)
            .map(BannedPlayerEntry::from)
    }

    /// Bans a player by name and UUID with the specified options (works for online and offline players).
    #[api(blocking)]
    pub fn ban_player(&self, name: &str, id: Uuid, options: BanPlayerOptions) {
        let uuid = uuid::Uuid::from(id);
        let reason_text = options.reason.map_or_else(
            || "Banned by plugin.".to_string(),
            TextComponent::to_pretty_console,
        );
        let source_name = options.source.unwrap_or_else(|| "Plugin".to_string());
        let expires = parse_ban_expiry(options.expires_at_utc.as_deref(), options.duration_seconds);

        let mut list = write_ignore_poison(&self.0.data.banned_player_list);
        if let Some(existing) = list.banned_players.iter_mut().find(|e| e.uuid == uuid) {
            existing.name = name.to_string();
            existing.source = source_name;
            existing.expires = expires;
            existing.reason.clone_from(&reason_text);
        } else {
            let entry = CoreBannedPlayerEntry {
                uuid,
                name: name.to_string(),
                created: OffsetDateTime::now_utc(),
                source: source_name,
                expires,
                reason: reason_text.clone(),
            };
            list.banned_players.push(entry);
        }
        list.save();
        drop(list);

        if options.kick_if_online
            && let Some(player) = self.0.get_player_by_uuid(uuid)
        {
            player.kick(
                DisconnectReason::Kicked,
                &TextComponent::text(reason_text.clone()),
            );
        }

        if options.log_to_console {
            tracing::info!("Banned player {name} ({uuid}): {reason_text}");
        }
    }

    /// Removes a player ban by UUID. Returns true if the player was banned.
    #[must_use]
    pub fn unban_player(&self, id: Uuid) -> bool {
        let uuid = uuid::Uuid::from(id);
        let mut list = write_ignore_poison(&self.0.data.banned_player_list);
        let pos = list.banned_players.iter().position(|e| e.uuid == uuid);
        pos.is_some_and(|pos| {
            list.banned_players.remove(pos);
            list.save();
            true
        })
    }

    /// Returns all currently active player bans.
    #[must_use]
    pub fn list_player_bans(&self) -> Vec<BannedPlayerEntry> {
        let now = OffsetDateTime::now_utc();
        let mut list = write_ignore_poison(&self.0.data.banned_player_list);
        list.banned_players
            .retain(|entry| entry.expires.is_none_or(|expires| expires > now));
        list.save();
        list.banned_players
            .iter()
            .map(BannedPlayerEntry::from)
            .collect()
    }

    /// Checks if an IP address is currently banned.
    pub fn is_ip_banned(&self, ip: &str) -> HostResult<bool> {
        let ip_addr: IpAddr = ip.parse().map_err(|_| "Invalid IP address")?;
        let now = OffsetDateTime::now_utc();
        let mut list = write_ignore_poison(&self.0.data.banned_ip_list);
        list.banned_ips
            .retain(|entry| entry.expires.is_none_or(|expires| expires > now));
        list.save();
        Ok(list.banned_ips.iter().any(|e| e.ip == ip_addr))
    }

    /// Retrieves the ban entry for an IP address, if banned.
    pub fn get_ip_ban(&self, ip: &str) -> HostResult<Option<BannedIpEntry>> {
        let ip_addr: IpAddr = ip.parse().map_err(|_| "Invalid IP address")?;
        let now = OffsetDateTime::now_utc();
        let mut list = write_ignore_poison(&self.0.data.banned_ip_list);
        list.banned_ips
            .retain(|entry| entry.expires.is_none_or(|expires| expires > now));
        list.save();
        Ok(list
            .banned_ips
            .iter()
            .find(|e| e.ip == ip_addr)
            .map(BannedIpEntry::from))
    }

    /// Bans an IP address with the specified options.
    #[api(blocking)]
    pub fn ban_ip(&self, ip: &str, options: BanIpOptions) -> HostResult<()> {
        let ip_addr: IpAddr = ip.parse().map_err(|_| "Invalid IP address")?;
        let reason_text = options.reason.map_or_else(
            || "Banned by plugin.".to_string(),
            TextComponent::to_pretty_console,
        );
        let source_name = options.source.unwrap_or_else(|| "Plugin".to_string());
        let expires = parse_ban_expiry(options.expires_at_utc.as_deref(), options.duration_seconds);

        let mut list = write_ignore_poison(&self.0.data.banned_ip_list);
        if let Some(existing) = list.banned_ips.iter_mut().find(|e| e.ip == ip_addr) {
            existing.source = source_name;
            existing.expires = expires;
            existing.reason.clone_from(&reason_text);
        } else {
            let entry = CoreBannedIpEntry {
                ip: ip_addr,
                created: OffsetDateTime::now_utc(),
                source: source_name,
                expires,
                reason: reason_text.clone(),
            };
            list.banned_ips.push(entry);
        }
        list.save();
        drop(list);

        if options.kick_matching_players {
            for player in self.0.get_all_players() {
                if player.client.address().ip() == ip_addr {
                    player.kick(
                        DisconnectReason::Kicked,
                        &TextComponent::text(reason_text.clone()),
                    );
                }
            }
        }

        if options.log_to_console {
            tracing::info!("Banned IP {ip_addr}: {reason_text}");
        }
        Ok(())
    }

    /// Removes an IP ban. Returns true if the IP was banned.
    pub fn unban_ip(&self, ip: &str) -> HostResult<bool> {
        let ip_addr: IpAddr = ip.parse().map_err(|_| "Invalid IP address")?;
        let mut list = write_ignore_poison(&self.0.data.banned_ip_list);
        let pos = list.banned_ips.iter().position(|e| e.ip == ip_addr);
        Ok(pos.is_some_and(|pos| {
            list.banned_ips.remove(pos);
            list.save();
            true
        }))
    }

    /// Returns all currently active IP bans.
    #[must_use]
    pub fn list_ip_bans(&self) -> Vec<BannedIpEntry> {
        let now = OffsetDateTime::now_utc();
        let mut list = write_ignore_poison(&self.0.data.banned_ip_list);
        list.banned_ips
            .retain(|entry| entry.expires.is_none_or(|expires| expires > now));
        list.save();
        list.banned_ips.iter().map(BannedIpEntry::from).collect()
    }
}

/// Global manager for the server whitelist.
#[repr(transparent)]
#[derive(RefCast)]
pub struct WhitelistManager(pub Arc<CoreServer>);

impl<'a> From<&'a Arc<CoreServer>> for &'a WhitelistManager {
    fn from(server: &'a Arc<CoreServer>) -> Self {
        WhitelistManager::ref_cast(server)
    }
}

#[api(resource, mapped)]
impl WhitelistManager {
    /// Returns whether the whitelist is currently enabled.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.0.white_list.load(Ordering::Relaxed)
    }

    /// Enables or disables the server whitelist. If enabled and `enforce-whitelist` is set, kicks non-whitelisted players.
    #[api(blocking)]
    pub fn set_enabled(&self, enabled: bool) {
        self.0.white_list.store(enabled, Ordering::Relaxed);
        if enabled && self.0.basic_config.enforce_whitelist {
            let to_kick: Vec<_> = {
                let whitelist = read_ignore_poison(&self.0.data.whitelist_config);
                self.0
                    .get_all_players()
                    .into_iter()
                    .filter(|player| !whitelist.is_whitelisted(&player.gameprofile))
                    .collect()
            };
            for player in to_kick {
                player.kick(
                    DisconnectReason::Kicked,
                    &pumpkin_macros::translate_cross!(
                        pumpkin_data::translation::java::MULTIPLAYER_DISCONNECT_NOT_WHITELISTED,
                        pumpkin_data::translation::bedrock::DISCONNECT_KICKED
                    ),
                );
            }
        }
    }

    /// Checks if a player UUID is on the whitelist.
    #[must_use]
    pub fn is_whitelisted(&self, id: Uuid) -> bool {
        let uuid = uuid::Uuid::from(id);
        let whitelist = read_ignore_poison(&self.0.data.whitelist_config);
        whitelist.whitelist.iter().any(|e| e.uuid == uuid)
    }

    /// Adds a player to the whitelist (online or offline). Returns true if newly added.
    #[must_use]
    pub fn add_player(&self, name: String, id: Uuid) -> bool {
        let uuid = uuid::Uuid::from(id);
        let mut config = write_ignore_poison(&self.0.data.whitelist_config);
        if config.whitelist.iter().any(|e| e.uuid == uuid) {
            false
        } else {
            config.whitelist.push(CoreWhitelistEntry::new(uuid, name));
            config.save();
            true
        }
    }

    /// Removes a player from the whitelist. Returns true if the player was on the whitelist.
    #[must_use]
    pub fn remove_player(&self, id: Uuid) -> bool {
        let uuid = uuid::Uuid::from(id);
        let mut config = write_ignore_poison(&self.0.data.whitelist_config);
        let pos = config.whitelist.iter().position(|e| e.uuid == uuid);
        pos.is_some_and(|pos| {
            config.whitelist.remove(pos);
            config.save();
            true
        })
    }

    /// Returns all whitelisted player entries.
    #[must_use]
    pub fn list_entries(&self) -> Vec<WhitelistEntry> {
        let config = read_ignore_poison(&self.0.data.whitelist_config);
        config
            .whitelist
            .iter()
            .map(|e| WhitelistEntry {
                uuid: e.uuid.into(),
                name: e.name.clone(),
            })
            .collect()
    }
}

/// Represents the global server instance.
#[repr(transparent)]
#[derive(RefCast)]
pub struct Server(pub Arc<CoreServer>);

impl<'a> From<&'a Arc<CoreServer>> for &'a Server {
    fn from(server: &'a Arc<CoreServer>) -> Self {
        Server::ref_cast(server)
    }
}

#[api(resource, mapped)]
impl Server {
    /// Returns system information (CPU, Memory, OS).
    /// Fields are returned only if the plugin has the corresponding permissions.
    #[must_use]
    pub fn get_sys_info(&self, ctx: &HostContext<'_>) -> SysInfo {
        let has_perm = |p: &str| ctx.permissions.iter().any(|perm| perm == p);
        let sys = sysinfo::System::new_all().ok();

        let cpu_count = if has_perm(permissions::SYS_INFO) || has_perm(permissions::SYS_INFO_CPU) {
            sys.as_ref().map(|s| s.cpus().len() as u32)
        } else {
            None
        };

        let (total_memory, used_memory) =
            if has_perm(permissions::SYS_INFO) || has_perm(permissions::SYS_INFO_RAM) {
                (
                    sys.as_ref().map(sysinfo::System::total_memory),
                    sys.as_ref().map(sysinfo::System::used_memory),
                )
            } else {
                (None, None)
            };

        let (os_name, os_version) =
            if has_perm(permissions::SYS_INFO) || has_perm(permissions::SYS_INFO_OS) {
                (
                    sysinfo::System::name().ok(),
                    sysinfo::System::os_version().ok(),
                )
            } else {
                (None, None)
            };

        SysInfo {
            cpu_count,
            total_memory,
            used_memory,
            os_name,
            os_version,
            pumpkin_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    /// Returns the current difficulty level of the server.
    #[must_use]
    pub fn get_difficulty(&self) -> Difficulty {
        self.0.get_difficulty()
    }

    /// Sets the difficulty level of the server and broadcasts the change to all worlds.
    #[api(blocking)]
    pub fn set_difficulty(&self, difficulty: Difficulty) {
        self.0.set_difficulty(difficulty, true);
    }

    /// Returns whether the server's difficulty is locked.
    #[must_use]
    pub fn is_difficulty_locked(&self) -> bool {
        self.0.level_info.load().difficulty_locked
    }

    /// Sets whether the server's difficulty is locked.
    #[api(blocking)]
    pub fn set_difficulty_locked(&self, locked: bool) {
        self.0.set_difficulty_locked(locked);
    }

    /// Returns the total number of players currently connected to the server.
    #[must_use]
    pub fn get_player_count(&self) -> u32 {
        self.0.get_player_count() as u32
    }

    /// Returns the rolling average Milliseconds Per Tick (MSPT).
    /// A value below 50.0 is required for a stable 20 TPS.
    #[must_use]
    pub fn get_mspt(&self) -> f64 {
        self.0.get_mspt()
    }

    /// Returns the effective Ticks Per Second (TPS).
    /// Ideal value is 20.0.
    #[must_use]
    pub fn get_tps(&self) -> f64 {
        self.0.get_tps()
    }

    /// Returns a list of all online players across all worlds.
    #[must_use]
    pub fn get_all_players(&self) -> Vec<Player> {
        self.0.get_all_players()
    }

    /// Searches for a player by their exact name.
    #[must_use]
    pub fn get_player_by_name(&self, name: &str) -> Option<Player> {
        self.0.get_player_by_name(name)
    }

    /// Searches for a player by their UUID string.
    #[must_use]
    pub fn get_player_by_uuid(&self, id: Uuid) -> Option<Player> {
        self.0.get_player_by_uuid(id.into())
    }

    /// Returns a list of all worlds on this server.
    #[must_use]
    pub fn get_all_worlds(&self) -> Vec<World> {
        self.0.worlds.load().iter().cloned().collect()
    }

    /// Gets a world by its dimension name (e.g., `"minecraft:overworld"`) or custom world name (e.g., `"world"`, `"arena_1"`).
    #[must_use]
    pub fn get_world_by_name(&self, name: &str) -> Option<World> {
        self.0.get_world_by_name(name)
    }

    /// Checks if a world exists by name or dimension.
    #[must_use]
    pub fn has_world(&self, name: &str) -> bool {
        self.0.get_world_by_name(name).is_some()
    }

    #[api(blocking)]
    pub fn execute_command(&self, command: &str, sender: CommandSender) {
        let _ = self.try_execute_command(command, sender);
    }

    /// Executes with normal sender feedback. A successful result may be zero.
    /// Forked commands return the number of successful branches. Zero can mean
    /// no targets or all branches failed. The result does not identify failed targets.
    #[api(since = "0.3.0", blocking)]
    pub fn try_execute_command(
        &self,
        command: &str,
        sender: CommandSender,
    ) -> Result<i32, CommandFailure> {
        let source = CoreCommandSender::from(sender).into_source(&self.0);
        self.0
            .command_dispatcher
            .load()
            .try_handle_command(&source, command)
            .map_err(Into::into)
    }

    /// Checks syntax and requirements without running the command or sending feedback.
    /// Execution-time errors such as missing targets are not checked.
    #[api(since = "0.3.0", blocking)]
    pub fn validate_command(
        &self,
        command: &str,
        sender: CommandSender,
    ) -> Result<(), CommandFailure> {
        let source = CoreCommandSender::from(sender).into_source(&self.0);
        self.0
            .command_dispatcher
            .load()
            .validate_command(&source, command)
            .map_err(Into::into)
    }

    /// Lists only commands and aliases available to this sender.
    #[api(since = "0.3.0", blocking)]
    #[must_use]
    pub fn commands(&self, sender: CommandSender) -> Vec<CommandInfo> {
        let source = CoreCommandSender::from(sender).into_source(&self.0);
        let dispatcher = self.0.command_dispatcher.load();
        dispatcher
            .get_permitted_command_summaries(&source)
            .map(|(meta, usage, aliases)| CommandInfo {
                name: meta.literal.to_string(),
                description: meta.description.to_string(),
                owner: meta.source.clone(),
                usage,
                aliases,
            })
            .collect()
    }

    /// Creates or loads a world by its name and dimension.
    /// If a world with the given name already exists, it will be returned.
    #[api(blocking)]
    pub fn create_world(&self, name: String, dimension: Dimension) -> HostResult<World, String> {
        self.create_world_with_seed(name, dimension, None)
    }

    /// Creates or loads a world by its name, dimension, and optional custom seed.
    /// If a world with the given name already exists, it will be returned.
    #[api(blocking)]
    pub fn create_world_with_seed(
        &self,
        name: String,
        dimension: Dimension,
        seed: Option<i64>,
    ) -> HostResult<World, String> {
        self.0
            .try_create_world_with_seed(name, CoreDimension::from(dimension), seed)
    }

    /// Opens or creates a world and attaches a hybrid worldgen worker before it generates chunks.
    /// A saved world supplies its vanilla noise settings and seed. An explicit seed overrides
    /// the saved one. Returns an error if the same world and dimension are already loaded.
    #[api(blocking, since = "0.2.1")]
    #[expect(clippy::too_many_arguments, reason = "Matches the v0.2 WIT signature")]
    pub fn create_world_with_worker(
        &self,
        ctx: &HostContext<'_>,
        name: String,
        dimension: Dimension,
        seed: Option<i64>,
        wasm_bytes: &[u8],
        config: Vec<u8>,
        phases: GeneratorPhases,
    ) -> HostResult<Result<World, String>> {
        let backend = ctx
            .generators
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or("Generator backend unavailable")?;
        let phases: pumpkin_world::generation::generator::GeneratorPhases = phases.into();
        Ok(self.0.create_world_with_generator(
            name,
            CoreDimension::from(dimension),
            seed,
            |existing| {
                let worker = backend.compile(
                    wasm_bytes,
                    existing.dimension().clone(),
                    existing.seed(),
                    config,
                    ctx.cache_dir,
                )?;
                // An existing world keeps its vanilla generator even when no phase uses it now, so a later
                // worker that does use it gets the world's own noise settings back.
                let vanilla = existing.vanilla().cloned().or_else(|| {
                    phases.uses_vanilla().then(|| {
                        Arc::new(VanillaGenerator::new_with_settings(
                            pumpkin_util::world_seed::Seed(existing.seed()),
                            existing.dimension().clone(),
                            None,
                        ))
                    })
                });
                Ok(Arc::new(WorldGenerator::Hybrid(Box::new(
                    HybridChunkGenerator::new(vanilla, Some(worker), phases),
                ))))
            },
        ))
    }

    /// Unloads and saves a world by its name or dimension.
    /// Returns an error if the world cannot be found, is the primary/default world, or still has players inside.
    pub async fn unload_world(&self, name: &str) -> Result<(), String> {
        self.0.unload_world(name).await
    }

    /// Saves all players, player advancements, and loaded worlds to disk.
    pub async fn save_all(&self) -> Result<(), String> {
        self.0.save_all().await
    }

    /// Returns a list of all online players in a specific world.
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned world handle"
    )]
    pub fn get_players_in_world(&self, world_ref: World) -> Vec<Player> {
        world_ref.players.load().iter().cloned().collect()
    }

    /// Returns the number of online players in a specific world.
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned world handle"
    )]
    pub fn get_player_count_in_world(&self, world_ref: World) -> u32 {
        world_ref.players.load().len() as u32
    }

    /// Broadcasts a formatted chat message to all players.
    #[api(blocking)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes owned text components"
    )]
    pub fn broadcast_message(&self, message: TextComponent, sender: TextComponent) {
        self.0.broadcast_message(&message, &sender, 0, None);
    }

    /// Deletes a signed chat message from all players' chat windows using its 256-byte signature.
    pub fn delete_message_by_signature(&self, signature: &[u8]) {
        let packet = CDeleteChat::from_signature(signature);
        self.0.broadcast_packet_all(&packet);
    }

    /// Deletes a signed chat message from all players' chat windows using its signature cache ID.
    pub fn delete_message_by_id(&self, signature_id: i32) {
        let packet = CDeleteChat::from_cache_id(signature_id);
        self.0.broadcast_packet_all(&packet);
    }

    /// Broadcasts a tab list header and footer to all players.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes owned text components"
    )]
    pub fn broadcast_tab_list_header_footer(&self, header: TextComponent, footer: TextComponent) {
        self.0.broadcast_tab_list_header_footer(&header, &footer);
    }

    /// Returns the maximum number of players allowed on the server.
    #[must_use]
    pub fn get_max_players(&self) -> u32 {
        self.0.advanced_config.networking.java.max_players
    }

    /// Returns whether the server is in hardcore mode.
    #[must_use]
    pub fn is_hardcore(&self) -> bool {
        self.0.basic_config.hardcore
    }

    /// Returns whether the server is in online mode (authenticates with Mojang).
    #[must_use]
    pub fn is_online_mode(&self) -> bool {
        self.0.advanced_config.networking.java.online_mode
    }

    /// Returns the server's Message of the Day (MOTD).
    #[must_use]
    pub fn get_motd(&self) -> String {
        self.0.advanced_config.networking.java.motd.clone()
    }

    /// Returns whether the server has a whitelist enabled.
    #[must_use]
    pub fn has_whitelist(&self) -> bool {
        self.0.white_list.load(Ordering::Relaxed)
    }

    /// Returns whether the server allows the Nether dimension.
    #[must_use]
    pub fn get_allow_nether(&self) -> bool {
        self.0.basic_config.allow_nether
    }

    /// Returns whether the server allows the End dimension.
    #[must_use]
    pub fn get_allow_end(&self) -> bool {
        self.0.basic_config.allow_end
    }

    /// Returns the server's maximum view distance.
    #[must_use]
    pub fn get_view_distance(&self) -> u8 {
        self.0.advanced_config.networking.java.view_distance.get()
    }

    /// Returns the server's maximum simulation distance.
    #[must_use]
    pub fn get_simulation_distance(&self) -> u8 {
        self.0
            .advanced_config
            .networking
            .java
            .simulation_distance
            .get()
    }

    /// Returns the server's default gamemode.
    #[must_use]
    pub fn get_default_gamemode(&self) -> GameMode {
        lock_ignore_poison(&self.0.defaultgamemode).gamemode
    }

    /// Returns the spawn protection radius in blocks (0 if disabled).
    #[must_use]
    pub fn get_spawn_protection_radius(&self) -> u32 {
        self.0.basic_config.spawn_protection
    }

    /// Returns the port the Java Edition server is bound to.
    #[must_use]
    pub fn get_port(&self) -> u16 {
        self.0.advanced_config.networking.java.address.port()
    }

    /// Returns the target Minecraft version string supported by this server (e.g. `"1.21.4"`).
    #[must_use]
    pub fn get_minecraft_version(&self) -> String {
        pumpkin_data::packet::CURRENT_MC_VERSION.to_string()
    }

    /// Returns the recipe manager to register custom recipes.
    #[must_use]
    pub fn get_recipe_manager(&self) -> RecipeManager {
        self.0.recipe_manager.clone()
    }

    /// Returns the operator manager to query or modify server operators.
    #[must_use]
    pub fn get_op_manager(&self) -> OpManager {
        OpManager(self.0.clone())
    }

    /// Returns the global ban manager for querying and modifying player and IP bans.
    #[must_use]
    pub fn get_ban_manager(&self) -> BanManager {
        BanManager(self.0.clone())
    }

    /// Returns the global whitelist manager for querying and modifying the server whitelist.
    #[must_use]
    pub fn get_whitelist_manager(&self) -> WhitelistManager {
        WhitelistManager(self.0.clone())
    }

    /// Returns detailed information about an advancement by its ID (e.g., `"minecraft:story/mine_stone"` or `"story/mine_stone"`).
    #[must_use]
    pub fn get_advancement(&self, id: &str) -> Option<AdvancementInfo> {
        crate::advancement::find_advancement(id).map(Into::into)
    }

    /// Returns a list of all registered advancement IDs on the server.
    #[must_use]
    pub fn get_all_advancement_ids(&self) -> Vec<String> {
        pumpkin_data::Advancement::get_identifier_list()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// Returns the global enchantment manager for registering and querying custom enchantments.
    #[must_use]
    pub fn get_enchantment_manager(&self) -> EnchantmentManager {
        self.0.enchantment_manager.clone()
    }

    /// Returns information about an enchantment by its ID (vanilla or custom).
    pub async fn get_enchantment(&self, id: String) -> Option<CustomEnchantment> {
        crate::enchantments::EnchantmentManager(self.0.enchantment_manager.clone())
            .get_enchantment(id)
            .await
    }

    /// Returns a list of all registered enchantment IDs (custom and vanilla) on the server.
    pub async fn get_all_enchantment_ids(&self) -> Vec<String> {
        crate::enchantments::EnchantmentManager(self.0.enchantment_manager.clone())
            .get_all_enchantment_ids()
            .await
    }

    /// Returns the global datapack manager for inspecting, enabling, disabling, and reloading datapacks.
    #[must_use]
    pub fn get_datapack_manager(&self) -> DatapackManager {
        self.0.clone()
    }

    /// Registers a custom biome in `minecraft:worldgen/biome` and returns its network biome ID (`u8`).
    /// Clients receive the biome via `RegistryData` during configuration, so this fails once any
    /// player has joined. At 256 biomes, existing custom IDs can still be updated,
    /// but adding a new ID fails.
    #[api(since = "0.2.1")]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn register_custom_biome(&self, config: CustomBiomeConfig) -> Result<u8, String> {
        let id = config.id.trim().to_string();
        if id.len() > i16::MAX as usize {
            return Err("custom biome ID is too long to send to clients".to_string());
        }
        let Some((namespace, _)) = id.split_once(':').filter(|(namespace, path)| {
            !namespace.is_empty()
                && !path.is_empty()
                && Identifier::is_valid_namespace(namespace)
                && Identifier::is_valid_path(path)
        }) else {
            return Err(
                "custom biome ID must be a valid namespaced ID (e.g. \"myplugin:crimson_highlands\")"
                    .to_string(),
            );
        };
        if namespace == "minecraft" {
            return Err("custom biome ID cannot use the \"minecraft\" namespace".to_string());
        }

        let fmt_hex = |rgb: u32| format!("#{:06x}", rgb & 0x00FF_FFFF);

        let mut effects = NbtCompound::new();
        effects.put_string("water_color", fmt_hex(config.water_color));
        if let Some(grass) = config.grass_color {
            effects.put_string("grass_color", fmt_hex(grass));
        }
        if let Some(foliage) = config.foliage_color {
            effects.put_string("foliage_color", fmt_hex(foliage));
        }

        let mut attributes = NbtCompound::new();
        attributes.put_string("minecraft:visual/sky_color", fmt_hex(config.sky_color));
        if let Some(fog) = config.fog_color {
            attributes.put_string("minecraft:visual/fog_color", fmt_hex(fog));
        }
        if let Some(water_fog) = config.water_fog_color {
            attributes.put_string("minecraft:visual/water_fog_color", fmt_hex(water_fog));
        }

        let mut root = NbtCompound::new();
        root.put_double("temperature", f64::from(config.temperature));
        root.put_double("downfall", f64::from(config.downfall));
        root.put_bool("has_precipitation", config.has_precipitation);
        root.put_compound("effects", effects);
        root.put_compound("attributes", attributes);
        root.put_list("carvers", Vec::new());
        root.put_list("features", Vec::new());

        let nbt_bytes = Nbt::from(root).write_unnamed().to_vec().into_boxed_slice();

        // Chunks store biomes as `u8`, so the registry cannot grow past 256 entries.
        let raw_id = self.0.datapack_manager.register_dynamic_registry_entry(
            "minecraft:worldgen/biome",
            id,
            nbt_bytes,
            u32::from(u8::MAX),
        );
        let raw_id = match raw_id {
            Ok(raw_id) => u8::try_from(raw_id).ok(),
            // Clients only receive registries once, during configuration.
            Err(RegisterEntryError::SentToClient) => {
                return Err("custom biomes must be registered before any player joins".to_string());
            }
            Err(RegisterEntryError::RawIdLimit) => None,
        };
        raw_id.ok_or_else(|| "biome registry is full (256 biomes)".to_string())
    }

    /// Returns the numeric network biome ID (`u8`) for any vanilla or registered custom biome ID.
    #[api(since = "0.2.1")]
    #[must_use]
    pub fn get_biome_raw_id(&self, id: &str) -> Option<u8> {
        self.0
            .datapack_manager
            .get_dynamic_registry_raw_id("minecraft:worldgen/biome", id.trim())
            .and_then(|raw| u8::try_from(raw).ok())
    }

    /// Decorates the registered custom biome `id` with the features of the vanilla biome
    /// `features_from` (e.g. `"minecraft:cherry_grove"`), and makes worldgen treat it as that
    /// biome wherever it needs vanilla biome data. Applies to chunks generated afterwards.
    #[api(since = "0.3.0")]
    pub fn set_custom_biome_features(&self, id: &str, features_from: &str) -> Result<(), String> {
        let raw_id = pumpkin_world::biome::custom::id(id.trim())
            .ok_or_else(|| format!("{id} is not a registered custom biome"))?;
        let biome = pumpkin_world::biome::id_by_name(features_from)
            .and_then(pumpkin_data::chunk::Biome::from_id)
            .ok_or_else(|| format!("{features_from} is not a vanilla biome"))?;
        pumpkin_world::biome::custom::set_features_from(raw_id, biome);
        Ok(())
    }

    /// Broadcasts custom server links to all connected players (displayed in the client Esc pause menu in 1.21+).
    #[expect(
        clippy::needless_pass_by_value,
        reason = "Server links can contain owned text handles in the v0.2 WIT list"
    )]
    pub fn set_server_links(&self, links: Vec<ServerLink>) {
        let protocol_links: Vec<pumpkin_protocol::Link<'_>> =
            links.iter().map(Into::into).collect();
        self.0.broadcast_server_links(&protocol_links);
    }

    /// Returns every permission node registered on the server, by Pumpkin and by plugins.
    #[must_use]
    pub fn get_all_permissions(&self) -> Vec<Permission> {
        self.0
            .permission_manager
            .registry
            .get_permissions()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    /// Returns the IP address the Java Edition server is bound to.
    #[must_use]
    pub fn get_java_ip(&self) -> String {
        self.0
            .advanced_config
            .networking
            .java
            .address
            .ip()
            .to_string()
    }

    /// Returns the IP address the Bedrock Edition server is bound to, if Bedrock networking is enabled.
    #[must_use]
    pub fn get_bedrock_ip(&self) -> Option<String> {
        let bedrock = &self.0.advanced_config.networking.bedrock;
        (bedrock.enabled && bedrock.nethernet.enabled)
            .then(|| bedrock.nethernet.address.ip().to_string())
    }

    /// Returns whether `PvP` is enabled in the server configuration.
    #[must_use]
    pub fn is_pvp_enabled(&self) -> bool {
        self.0.advanced_config.pvp.enabled
    }

    /// Returns whether whitelist enforcement kicks non-whitelisted players on enable.
    #[must_use]
    pub fn is_whitelist_enforced(&self) -> bool {
        self.0.basic_config.enforce_whitelist
    }

    /// Returns the configured operator permission level.
    #[must_use]
    pub fn get_op_permission_level(&self) -> PermissionLevel {
        self.0.basic_config.op_permission_level.into()
    }

    /// Returns the player idle timeout in minutes (0 if disabled).
    #[must_use]
    pub fn get_idle_timeout(&self) -> i32 {
        self.0.player_idle_timeout.load(Ordering::Relaxed)
    }

    /// Sets the player idle timeout in minutes (0 to disable).
    pub fn set_idle_timeout(&self, minutes: i32) {
        self.0.player_idle_timeout.store(minutes, Ordering::Relaxed);
    }

    /// Sets the server's default gamemode.
    pub fn set_default_gamemode(&self, mode: GameMode) {
        lock_ignore_poison(&self.0.defaultgamemode).gamemode = mode;
    }

    /// Returns detailed tick timing and tick-rate manager state.
    #[must_use]
    pub fn get_tick_info(&self) -> ServerTickInfo {
        let tick_rate = self.0.tick_rate_manager.tickrate();
        let is_frozen = self.0.tick_rate_manager.is_frozen();
        let is_sprinting = self.0.tick_rate_manager.is_sprinting();
        let is_stepping = self.0.tick_rate_manager.is_stepping_forward();
        let tick_count = self.0.tick_count.load(Ordering::Relaxed);
        let average_tick_time = self.0.get_mspt();
        let tick_times_nanos = self.0.get_tick_times_nanos_copy().to_vec();
        ServerTickInfo {
            tick_rate,
            is_frozen,
            is_sprinting,
            is_stepping,
            average_tick_time,
            tick_count,
            tick_times_nanos,
        }
    }

    /// Updates the server tick rate in ticks per second.
    pub fn set_tick_rate(&self, tick_rate: f32) {
        self.0.tick_rate_manager.set_tick_rate(&self.0, tick_rate);
    }

    /// Sets whether the server tick loop is frozen.
    pub fn set_tick_frozen(&self, frozen: bool) {
        self.0.tick_rate_manager.set_frozen(&self.0, frozen);
    }

    /// Initiates a graceful server shutdown, optionally saving all worlds first.
    /// Requires the `server.shutdown` plugin permission.
    pub async fn shutdown(&self, ctx: &HostContext<'_>, save: bool) -> Result<(), String> {
        let allowed = ctx
            .permissions
            .iter()
            .any(|p| p == permissions::SERVER_SHUTDOWN);
        if !allowed {
            return Err(format!(
                "Plugin lacks required `{}` permission to shut down the server",
                permissions::SERVER_SHUTDOWN
            ));
        }
        if save {
            self.0.save_all().await?;
        }
        self.0.stop();
        Ok(())
    }

    /// Returns all vanilla sound registry entries.
    #[must_use]
    pub fn list_sounds(&self) -> Vec<SoundEntry> {
        pumpkin_data::sound::Sound::slice()
            .iter()
            .map(|s| SoundEntry {
                id: *s as u32,
                name: s.to_name().to_string(),
            })
            .collect()
    }
}

fn read_ignore_poison<T: ?Sized>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write_ignore_poison<T: ?Sized>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

fn lock_ignore_poison<T: ?Sized>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl From<&Op> for OpEntry {
    fn from(entry: &Op) -> Self {
        Self {
            uuid: entry.uuid.into(),
            name: entry.name.clone(),
            level: entry.level.into(),
            bypasses_player_limit: entry.bypasses_player_limit,
        }
    }
}

impl From<&CoreBannedPlayerEntry> for BannedPlayerEntry {
    fn from(entry: &CoreBannedPlayerEntry) -> Self {
        Self {
            uuid: entry.uuid.into(),
            name: entry.name.clone(),
            created: entry.created.format(&Rfc3339).unwrap_or_default(),
            source: entry.source.clone(),
            expires: entry.expires.and_then(|exp| exp.format(&Rfc3339).ok()),
            reason: entry.reason.clone(),
        }
    }
}

impl From<&CoreBannedIpEntry> for BannedIpEntry {
    fn from(entry: &CoreBannedIpEntry) -> Self {
        Self {
            ip: entry.ip.to_string(),
            created: entry.created.format(&Rfc3339).unwrap_or_default(),
            source: entry.source.clone(),
            expires: entry.expires.and_then(|exp| exp.format(&Rfc3339).ok()),
            reason: entry.reason.clone(),
        }
    }
}

impl From<Dimension> for CoreDimension {
    fn from(dimension: Dimension) -> Self {
        match dimension {
            Dimension::Overworld => Self::OVERWORLD,
            Dimension::Nether => Self::THE_NETHER,
            Dimension::End => Self::THE_END,
        }
    }
}
