use crate::{
    entity::player::{ChatMode, Player},
    net::{
        bedrock::BedrockClient,
        java::{Enqueued, JavaClient},
    },
    server::Server,
};
use arc_swap::ArcSwap;
use bytes::Bytes;
use pumpkin_world::level::SyncChunk;
use std::{
    net::{IpAddr, SocketAddr},
    num::NonZero,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use pumpkin_data::translation;
use pumpkin_protocol::{BClientPacket, ClientPacket, Property};
use pumpkin_util::{
    Hand, ProfileAction,
    text::TextComponent,
    version::{BedrockMinecraftVersion, JavaMinecraftVersion},
};
use serde::{Deserialize, Deserializer};
use tokio::task::JoinHandle;

use thiserror::Error;
use uuid::Uuid;
pub mod authentication;
pub mod bedrock;
pub mod chat;
pub mod chunk_sender;
pub use chunk_sender::{ChunkSendOutcome, ChunkSender, DeliveryFailure, JavaCommit, JavaDelivery};
pub mod java;
pub mod lan_broadcast;
pub mod packet_limiter;
pub use packet_limiter::PacketRateLimiter;
pub mod management;
mod proxy;
pub mod query;

/// The addressed block can still be interacted with after a packet callback.
pub(crate) fn vehicle_block_interaction_is_current(
    player: &Player,
    world: &Arc<crate::world::World>,
    position: &pumpkin_util::math::position::BlockPos,
) -> bool {
    Arc::ptr_eq(world, &player.world())
        && world.is_in_build_limit(*position)
        && player.can_interact_with_block_at(position, 1.0)
        && (player.client.java().is_none()
            || player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_none())
}

/// Eligibility shared by a vehicle placement attempt and its eventual source commit.
pub(crate) fn vehicle_block_use_is_eligible(
    player: &Player,
    world: &Arc<crate::world::World>,
    position: &pumpkin_util::math::position::BlockPos,
) -> bool {
    vehicle_block_interaction_is_current(player, world, position)
        && !vehicle_spawn_is_protected(player, world, position)
        && world
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(f64::from(position.0.x), f64::from(position.0.z))
}

fn vehicle_spawn_is_protected(
    player: &Player,
    world: &crate::world::World,
    position: &pumpkin_util::math::position::BlockPos,
) -> bool {
    if player.client.java().is_none() {
        return world.is_in_spawn_protection(player, position);
    }
    // Pumpkin stores the level's shared respawn point in the Overworld.
    if world.dimension != pumpkin_data::dimension::Dimension::OVERWORLD {
        return false;
    }
    let Some(server) = world.server.upgrade() else {
        return false;
    };
    let radius = server.basic_config.spawn_protection;
    if radius == 0 {
        return false;
    }
    let spawn = world.get_spawn_location().0;
    if spawn.0.x.abs_diff(position.0.x) > radius || spawn.0.z.abs_diff(position.0.z) > radius {
        return false;
    }
    let operators = server
        .data
        .operator_config
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    !operators.ops.is_empty() && operators.get_entry(&player.gameprofile.id).is_none()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InventoryUpdateScope {
    Content { window: i32, includes_cursor: bool },
    Slot { window: i32, slot: i32 },
    Cursor,
    Property { window: i32, property: i32 },
}

impl InventoryUpdateScope {
    fn overlaps(self, other: Self) -> bool {
        use InventoryUpdateScope::{Content, Cursor, Slot};
        match (self, other) {
            (Content { window: a, .. }, Content { window: b, .. } | Slot { window: b, .. })
            | (Slot { window: a, .. }, Content { window: b, .. }) => a == b,
            (
                Cursor,
                Content {
                    includes_cursor, ..
                },
            )
            | (
                Content {
                    includes_cursor, ..
                },
                Cursor,
            ) => includes_cursor,
            _ => self == other,
        }
    }
}

#[derive(Deserialize, Debug)]
pub struct GameProfile {
    pub id: Uuid,
    pub name: String,
    #[serde(deserialize_with = "from_vec")]
    pub properties: ArcSwap<Vec<Property>>,
    #[serde(rename = "profileActions")]
    pub profile_actions: Option<Vec<ProfileAction>>,
}

impl Clone for GameProfile {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            name: self.name.clone(),
            properties: ArcSwap::new(self.properties.load().clone()),
            profile_actions: self.profile_actions.clone(),
        }
    }
}

fn from_vec<'de, D>(deserializer: D) -> Result<ArcSwap<Vec<Property>>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Vec::<Property>::deserialize(deserializer)?;
    Ok(ArcSwap::new(Arc::new(v)))
}

/// Mirrors vanilla `UUIDUtil.createOfflinePlayerUUID`: `UUID.nameUUIDFromBytes` (MD5, version 3) of `"OfflinePlayer:" + name`.
#[must_use]
pub fn offline_uuid(username: &str) -> Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{username}")).0).into_uuid()
}

/// Represents a player's configuration settings.
///
/// This struct contains various options that can be customized by the player, affecting their gameplay experience.
///
/// **Usage:**
///
/// This struct is typically used to store and manage a player's preferences. It can be sent to the server when a player joins or when they change their settings.
#[derive(Clone)]
pub struct PlayerConfig {
    /// The player's preferred language.
    pub locale: String, // 16
    /// The maximum distance at which chunks are rendered.
    pub view_distance: NonZero<u8>,
    /// The player's chat mode settings
    pub chat_mode: ChatMode,
    /// Whether chat colors are enabled.
    pub chat_colors: bool,
    /// The player's skin configuration options.
    pub skin_parts: u8,
    /// The player's dominant hand (left or right).
    pub main_hand: Hand,
    /// Whether text filtering is enabled.
    pub text_filtering: bool,
    /// Whether the player wants to appear in the server list.
    pub server_listing: bool,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            locale: "en_us".to_string(),
            view_distance: NonZero::new(8).unwrap_or(NonZero::<u8>::MIN),
            chat_mode: ChatMode::Enabled,
            chat_colors: true,
            skin_parts: 0x7F,
            main_hand: Hand::Right,
            text_filtering: false,
            server_listing: false,
        }
    }
}

pub enum PacketHandlerResult {
    Stop,
    ReadyToPlay(GameProfile, PlayerConfig),
}

/// Maximum payload bytes that may be queued for a client before it is considered stalled/overflowing and disconnected.
pub const MAX_PENDING_BYTES: usize = 64 * 1024 * 1024; // 64 MB

/// Defensively decrement an atomic pending byte counter without underflowing.
#[inline]
pub fn decrement_pending_bytes(pending_bytes: &AtomicUsize, bytes: usize) {
    let _ = pending_bytes.fetch_update(Ordering::Release, Ordering::Relaxed, |val| {
        Some(val.saturating_sub(bytes))
    });
}

// A translator owns its wire IDs. Its extras can replace the stale primary,
// so only filter individual packets when the server knows their layout.
fn stale_tracking_extras(
    current_protocol: bool,
    mut extras: Vec<Bytes>,
    filter: impl FnMut(Bytes) -> Option<Bytes>,
) -> impl Iterator<Item = Bytes> {
    if !current_protocol {
        extras.clear();
    }
    extras.into_iter().filter_map(filter)
}

/// Server-side connection state for a simulated player.
#[derive(Default)]
pub struct SimulatedPlayerClient {
    list_visible: AtomicBool,
    persistent: bool,
}

/// The connection used by a player.
#[expect(clippy::large_enum_variant)]
#[repr(C)]
pub enum ClientPlatform {
    Java(JavaClient),
    Bedrock(Arc<BedrockClient>),
    SimulatedPlayer(SimulatedPlayerClient),
}

impl ClientPlatform {
    pub(crate) fn simulated_player(persistent: bool) -> Self {
        Self::SimulatedPlayer(SimulatedPlayerClient {
            persistent,
            ..SimulatedPlayerClient::default()
        })
    }

    pub(crate) fn spawn_pending(&self) -> bool {
        self.java()
            .is_some_and(|client| client.spawn_pending.load(Ordering::Acquire))
    }

    pub(crate) fn can_save_player_data(&self) -> bool {
        let placement_finished = !self.spawn_pending()
            || self
                .java()
                .is_some_and(|client| client.join_event.load() != java::JoinEventState::Pending);
        placement_finished && self.should_persist_player_data()
    }

    pub(crate) const fn should_persist_player_data(&self) -> bool {
        match self {
            Self::SimulatedPlayer(client) => client.persistent,
            Self::Java(_) | Self::Bedrock(_) => true,
        }
    }

    pub(crate) fn visible_in_list(&self) -> bool {
        match self {
            Self::SimulatedPlayer(client) => client.list_visible.load(Ordering::Relaxed),
            Self::Java(_) | Self::Bedrock(_) => true,
        }
    }

    pub(crate) fn set_simulated_player_list_visible(&self, visible: bool) {
        if let Self::SimulatedPlayer(client) = self {
            client.list_visible.store(visible, Ordering::Relaxed);
        }
    }

    pub fn address(&self) -> SocketAddr {
        match self {
            Self::Java(java) => java.address,
            Self::Bedrock(bedrock) => bedrock.address,
            Self::SimulatedPlayer(_) => SocketAddr::from(([127, 0, 0, 1], 0)),
        }
    }

    /// Returns the client's network IP, if it has a connection.
    pub(crate) fn remote_ip(&self) -> Option<IpAddr> {
        match self {
            Self::SimulatedPlayer(_) => None,
            Self::Java(_) | Self::Bedrock(_) => Some(self.address().ip()),
        }
    }

    /// This function should only be used where you know that the client is bedrock!
    #[inline]
    #[must_use]
    pub const fn bedrock(&self) -> Option<&Arc<BedrockClient>> {
        if let Self::Bedrock(client) = self {
            return Some(client);
        }
        None
    }

    /// This function should only be used where you know that the client is java!
    #[inline]
    #[must_use]
    pub const fn java(&self) -> Option<&JavaClient> {
        if let Self::Java(client) = self {
            return Some(client);
        }
        None
    }

    #[must_use]
    pub fn closed(&self) -> bool {
        match self {
            Self::Java(java) => java.is_closed(),
            Self::Bedrock(bedrock) => bedrock.is_closed(),
            Self::SimulatedPlayer(_) => false,
        }
    }

    pub fn java_version(&self) -> JavaMinecraftVersion {
        match self {
            Self::Java(java) => java.version.load(),
            Self::Bedrock(_) | Self::SimulatedPlayer(_) => JavaMinecraftVersion::Unknown,
        }
    }

    pub fn bedrock_version(&self) -> BedrockMinecraftVersion {
        match self {
            Self::Java(_) | Self::SimulatedPlayer(_) => BedrockMinecraftVersion::Unknown,
            Self::Bedrock(bedrock) => bedrock.version.load(),
        }
    }

    pub fn set_player(&self, player: Arc<Player>) {
        match self {
            Self::Java(java) => java.set_player(player),
            Self::Bedrock(bedrock) => bedrock.set_player(player),
            Self::SimulatedPlayer(_) => {}
        }
    }

    pub fn clear_player(&self) {
        match self {
            Self::Java(java) => java.clear_player(),
            Self::Bedrock(bedrock) => bedrock.clear_player(),
            Self::SimulatedPlayer(_) => {}
        }
    }

    #[must_use]
    pub fn pending_bytes(&self) -> usize {
        match self {
            Self::Java(java) => java.pending_bytes.load(Ordering::Relaxed),
            Self::Bedrock(bedrock) => bedrock.pending_bytes.load(Ordering::Relaxed),
            Self::SimulatedPlayer(_) => 0,
        }
    }

    pub fn try_enqueue_packet_data(&self, packet_data: Bytes) {
        match self {
            Self::Java(java) => {
                java.try_enqueue_packet_data(packet_data);
            }
            Self::Bedrock(bedrock) => {
                bedrock.try_enqueue_packet_data(packet_data);
            }
            Self::SimulatedPlayer(_) => {}
        }
    }

    /// Like [`Self::try_enqueue_packet_data`] without firing `PacketSentEvent` on current-version
    /// clients, for packets a plugin injected itself.
    pub fn try_enqueue_packet_data_unobserved(&self, packet_data: Bytes) {
        match self {
            Self::Java(java) => {
                java.try_enqueue_packet_data_unobserved(packet_data);
            }
            Self::Bedrock(bedrock) => {
                bedrock.try_enqueue_packet_data_unobserved(packet_data);
            }
            Self::SimulatedPlayer(_) => {}
        }
    }

    pub async fn await_close_interrupt(&self) {
        match self {
            Self::Java(java) => java.await_close_interrupt().await,
            Self::Bedrock(bedrock) => bedrock.await_close_interrupt().await,
            Self::SimulatedPlayer(_) => {}
        }
    }

    pub fn spawn_task<F>(&self, task: F) -> Option<JoinHandle<F::Output>>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        match self {
            Self::Java(java) => java.spawn_task(task),
            Self::Bedrock(bedrock) => bedrock.spawn_task(task),
            Self::SimulatedPlayer(_) => None,
        }
    }

    pub async fn enqueue_packet_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        match self {
            Self::Java(java) => {
                if let Ok(data) = java.serialize_packet(je_packet) {
                    java.enqueue_packet(data).await;
                }
            }
            Self::Bedrock(bedrock) => {
                if let Ok(data) = bedrock.serialize_packet(be_packet) {
                    bedrock.enqueue_packet(data).await;
                }
            }
            Self::SimulatedPlayer(_) => {}
        }
    }

    pub fn try_enqueue_packet_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        match self {
            Self::Java(java) => {
                java.try_send_packet(je_packet);
            }
            Self::Bedrock(bedrock) => {
                if let Ok(data) = bedrock.serialize_packet(be_packet) {
                    bedrock.try_queue_packet_data(data);
                }
            }
            Self::SimulatedPlayer(_) => {}
        }
    }

    pub(crate) fn try_enqueue_transfer(&self, host: &str, port: u16) -> Enqueued {
        self.try_enqueue_editioned_tracked(
            &pumpkin_protocol::java::client::play::CTransfer::new(host, i32::from(port).into()),
            &pumpkin_protocol::bedrock::client::transfer::CTransfer::new(
                host.to_owned(),
                port,
                false,
            ),
        )
    }

    pub(crate) fn try_enqueue_editioned_tracked<J: ClientPacket, B: BClientPacket>(
        &self,
        java_packet: &J,
        bedrock_packet: &B,
    ) -> Enqueued {
        match self {
            Self::Java(java) => java
                .serialize_packet(java_packet)
                .map_or(Enqueued::Dropped, |data| {
                    java.try_enqueue_packet_data_tracked(data, None)
                }),
            Self::Bedrock(bedrock) => {
                if bedrock
                    .serialize_packet(bedrock_packet)
                    .is_ok_and(|data| bedrock.try_queue_packet_data(data))
                {
                    Enqueued::Queued
                } else {
                    Enqueued::Dropped
                }
            }
            Self::SimulatedPlayer(_) => Enqueued::Dropped,
        }
    }

    pub async fn enqueue_packet(&self, packet_data: Bytes) {
        match self {
            Self::Java(java) => java.enqueue_packet(packet_data).await,
            Self::Bedrock(bedrock) => bedrock.enqueue_packet(packet_data).await,
            Self::SimulatedPlayer(_) => {}
        }
    }

    pub fn try_enqueue_packet(&self, packet_data: Bytes) {
        match self {
            Self::Java(java) => java.try_enqueue_packet(packet_data),
            Self::Bedrock(bedrock) => bedrock.try_enqueue_packet(packet_data),
            Self::SimulatedPlayer(_) => {}
        }
    }

    pub fn try_enqueue_spawn_packet(&self, entity: &Arc<dyn crate::entity::EntityBase>) {
        self.enqueue_spawn_packet(entity);
    }

    pub fn enqueue_spawn_packet(&self, entity: &Arc<dyn crate::entity::EntityBase>) {
        match self {
            Self::Java(java) => {
                entity.send_java_spawn_packets(java, &mut |data| java.try_enqueue_packet(data));
            }
            Self::Bedrock(bedrock) => bedrock.enqueue_spawn_packet(entity.as_ref()),
            Self::SimulatedPlayer(_) => {}
        }
    }

    /// Reports the positions queued and why the others were not.
    pub async fn send_chunks(&self, chunks: &[SyncChunk]) -> ChunkSendOutcome {
        match self {
            Self::Java(java) => java.send_chunks(chunks).await,
            Self::Bedrock(bedrock) => bedrock.send_chunks(chunks, None).await,
            Self::SimulatedPlayer(_) => ChunkSendOutcome::default(),
        }
    }

    pub async fn send_packet_now(&self, packet_data: Bytes) {
        match self {
            Self::Java(java) => java.send_packet_now(packet_data).await,
            Self::Bedrock(bedrock) => bedrock.send_game_packet(packet_data).await,
            Self::SimulatedPlayer(_) => {}
        }
    }

    pub async fn send_packet_now_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        match self {
            Self::Java(java) => {
                if let Ok(data) = java.serialize_packet(je_packet) {
                    java.send_packet_now(data).await;
                }
            }
            Self::Bedrock(bedrock) => {
                if let Ok(data) = bedrock.serialize_packet(be_packet) {
                    bedrock.send_game_packet(data).await;
                }
            }
            Self::SimulatedPlayer(_) => {}
        }
    }

    pub async fn send_packet_now_data(&self, data: Bytes) {
        self.send_packet_now(data).await;
    }

    pub fn try_kick(&self, reason: DisconnectReason, message: &TextComponent) {
        match self {
            Self::Java(java) => java.try_kick(message),
            Self::Bedrock(bedrock) => bedrock.try_kick(reason, message.clone().get_text()),
            Self::SimulatedPlayer(_) => {}
        }
    }

    pub async fn kick(&self, reason: DisconnectReason, message: TextComponent) {
        match self {
            Self::Java(java) => java.kick(message).await,
            Self::Bedrock(bedrock) => bedrock.kick(reason, message.get_text()).await,
            Self::SimulatedPlayer(_) => {}
        }
    }
}

pub async fn can_not_join(
    profile: &GameProfile,
    address: &SocketAddr,
    server: &Server,
) -> Option<TextComponent> {
    const FORMAT_DESCRIPTION: &[time::format_description::FormatItem<'static>] = time::macros::format_description!(
        "[year]-[month]-[day] at [hour]:[minute]:[second] [offset_hour sign:mandatory]:[offset_minute]"
    );

    let mut banned_players = server
        .data
        .banned_player_list
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(entry) = banned_players.get_entry(profile) {
        let text = TextComponent::translate_cross(
            translation::java::MULTIPLAYER_DISCONNECT_BANNED_REASON,
            translation::java::MULTIPLAYER_DISCONNECT_BANNED_REASON,
            [TextComponent::text(entry.reason.clone())],
        );
        return Some(match entry.expires {
            Some(expires) => text.add_child(TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_BANNED_EXPIRATION,
                translation::java::MULTIPLAYER_DISCONNECT_BANNED_EXPIRATION,
                [TextComponent::text(
                    expires.format(FORMAT_DESCRIPTION).unwrap_or_default(),
                )],
            )),
            None => text,
        });
    }
    drop(banned_players);

    if server.white_list.load(Ordering::Relaxed) {
        let ops = server
            .data
            .operator_config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let whitelist = server
            .data
            .whitelist_config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if ops.get_entry(&profile.id).is_none() && !whitelist.is_whitelisted(profile) {
            return Some(TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_NOT_WHITELISTED,
                translation::java::MULTIPLAYER_DISCONNECT_NOT_WHITELISTED,
                &[],
            ));
        }
    }

    if let Some(entry) = server
        .data
        .banned_ip_list
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_entry(&address.ip())
    {
        let text = TextComponent::translate_cross(
            translation::java::MULTIPLAYER_DISCONNECT_BANNED_IP_REASON,
            translation::java::MULTIPLAYER_DISCONNECT_BANNED_IP_REASON,
            [TextComponent::text(entry.reason.clone())],
        );
        return Some(match entry.expires {
            Some(expires) => text.add_child(TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_BANNED_IP_EXPIRATION,
                translation::java::MULTIPLAYER_DISCONNECT_BANNED_IP_EXPIRATION,
                [TextComponent::text(
                    expires.format(FORMAT_DESCRIPTION).unwrap_or_default(),
                )],
            )),
            None => text,
        });
    }

    None
}

#[derive(Error, Debug)]
pub enum EncryptionError {
    #[error("failed to decrypt shared secret")]
    FailedDecrypt,
    #[error("shared secret has the wrong length")]
    SharedWrongLength,
    #[error("encryption is already enabled")]
    AlreadyEncrypted,
    #[error("failed to flush plaintext before enabling encryption: {0}")]
    UnencryptedFlushFailed(String),
    #[error("no encryption request is pending")]
    NoPendingVerifyToken,
    #[error("verify token does not match")]
    VerifyTokenMismatch,
    #[error("no key exchange is pending")]
    NoPendingKeyExchange,
    #[error("client sent an invalid public key")]
    InvalidClientKey,
    #[error("key exchange signature does not match")]
    SignatureMismatch,
}

fn is_valid_player_name(name: &str) -> bool {
    if name.len() > 16 {
        return false;
    }
    !name.chars().any(|c| c.is_control() || c == ' ')
}

#[derive(Clone, Copy, Debug)]
pub enum DisconnectReason {
    Unknown = 0,
    CantConnectNoInternet = 1,
    NoPermissions = 2,
    UnrecoverableError = 3,
    ThirdPartyBlocked = 4,
    ThirdPartyNoInternet = 5,
    ThirdPartyBadIP = 6,
    ThirdPartyNoServerOrServerLocked = 7,
    VersionMismatch = 8,
    SkinIssue = 9,
    InviteSessionNotFound = 10,
    EduLevelSettingsMissing = 11,
    LocalServerNotFound = 12,
    LegacyDisconnect = 13,
    UserLeaveGameAttempted = 14,
    PlatformLockedSkinsError = 15,
    RealmsWorldUnassigned = 16,
    RealmsServerCantConnect = 17,
    RealmsServerHidden = 18,
    RealmsServerDisabledBeta = 19,
    RealmsServerDisabled = 20,
    CrossPlatformDisabled = 21,
    CantConnect = 22,
    SessionNotFound = 23,
    ClientSettingsIncompatibleWithServer = 24,
    ServerFull = 25,
    InvalidPlatformSkin = 26,
    EditionVersionMismatch = 27,
    EditionMismatch = 28,
    LevelNewerThanExeVersion = 29,
    NoFailOccurred = 30,
    BannedSkin = 31,
    Timeout = 32,
    ServerNotFound = 33,
    OutdatedServer = 34,
    OutdatedClient = 35,
    NoPremiumPlatform = 36,
    MultiplayerDisabled = 37,
    NoWiFi = 38,
    WorldCorruption = 39,
    NoReason = 40,
    Disconnected = 41,
    InvalidPlayer = 42,
    LoggedInOtherLocation = 43,
    ServerIdConflict = 44,
    NotAllowed = 45,
    NotAuthenticated = 46,
    InvalidTenant = 47,
    UnknownPacket = 48,
    UnexpectedPacket = 49,
    InvalidCommandRequestPacket = 50,
    HostSuspended = 51,
    LoginPacketNoRequest = 52,
    LoginPacketNoCert = 53,
    MissingClient = 54,
    Kicked = 55,
    KickedForExploit = 56,
    KickedForIdle = 57,
    ResourcePackProblem = 58,
    IncompatiblePack = 59,
    OutOfStorage = 60,
    InvalidLevel = 61,
    DisconnectPacket = 62,
    BlockMismatch = 63,
    InvalidHeights = 64,
    InvalidWidths = 65,
    ConnectionLost = 66,
    ZombieConnection = 67,
    Shutdown = 68,
    ReasonNotSet = 69,
    LoadingStateTimeout = 70,
    ResourcePackLoadingFailed = 71,
    SearchingForSessionLoadingScreenFailed = 72,
    NetherNetProtocolVersion = 73,
    SubsystemStatusError = 74,
    EmptyAuthFromDiscovery = 75,
    EmptyUrlFromDiscovery = 76,
    ExpiredAuthFromDiscovery = 77,
    UnknownSignalServiceSignInFailure = 78,
    XBLJoinLobbyFailure = 79,
    UnspecifiedClientInstanceDisconnection = 80,
    NetherNetSessionNotFound = 81,
    NetherNetCreatePeerConnection = 82,
    NetherNetICE = 83,
    NetherNetConnectRequest = 84,
    NetherNetConnectResponse = 85,
    NetherNetNegotiationTimeout = 86,
    NetherNetInactivityTimeout = 87,
    StaleConnectionBeingReplaced = 88,
    RealmsSessionNotFound = 89,
    BadPacket = 90,
    NetherNetFailedToCreateOffer = 91,
    NetherNetFailedToCreateAnswer = 92,
    NetherNetFailedToSetLocalDescription = 93,
    NetherNetFailedToSetRemoteDescription = 94,
    NetherNetNegotiationTimeoutWaitingForResponse = 95,
    NetherNetNegotiationTimeoutWaitingForAccept = 96,
    NetherNetIncomingConnectionIgnored = 97,
    NetherNetSignalingParsingFailure = 98,
    NetherNetSignalingUnknownError = 99,
    NetherNetSignalingUnicastDeliveryFailed = 100,
    NetherNetSignalingBroadcastDeliveryFailed = 101,
    NetherNetSignalingGenericDeliveryFailed = 102,
    EditorMismatchEditorWorld = 103,
    EditorMismatchVanillaWorld = 104,
    WorldTransferNotPrimaryClient = 105,
    RequestServerShutdown = 106,
    ClientGameSetupCancelled = 107,
    ClientGameSetupFailed = 108,
    NoVenue = 109,
    NetherNetSignalingSigninFailed = 110,
    SessionAccessDenied = 111,
    ServiceSigninIssue = 112,
    NetherNetNoSignalingChannel = 113,
    NetherNetNotLoggedIn = 114,
    NetherNetClientSignalingError = 115,
    SubClientLoginDisabled = 116,
    DeepLinkTryingToOpenDemoWorldWhileSignedIn = 117,
    AsyncJoinTaskDenied = 118,
    RealmsTimelineRequired = 119,
    GuestWithoutHost = 120,
    FailedToJoinExperience = 121,
    NetherNetDataChannelClosed = 122,
    DiscoveryEnvironmentMismatch = 123,
    HostWithoutKeys = 124,
    HostSignedOut = 125,
    ScriptWatchdogException = 126,
    ScriptMemoryLimitExceeded = 127,
    StorageLowDuringGameplay = 128,
    StorageFullDuringGameplay = 129,
    LevelStorageCorruption = 130,
    EditionMismatchVanillaToEdu = 131,
    EditionMismatchEduToVanilla = 132,
    EditorMismatchEditorToVanilla = 133,
    EditorMismatchVanillaToEditor = 134,
    DenyListed = 135,
    NonceMissing = 136,
    NonceNotFound = 137,
    NonceExpired = 138,
    NonceNotValid = 139,
    HostDisconnected = 140,
    EditorJoinIntentPolicyFailure = 141,
    NetherNetIdentityNotAllowed = 142,
    InvalidName = 143,
    ExpiredToken = 144,
    HostAcceptsNoTypeOfAuth = 145,
    NotAuthenticatedFastFail = 146,
    EditorNotAllowed = 147,
}

#[cfg(test)]
mod tests {
    use crate::net::{is_valid_player_name, offline_uuid};

    /// Expected values come from vanilla `UUIDUtil.createOfflinePlayerUUID`.
    #[test]
    fn offline_uuid_matches_vanilla() {
        for (name, expected) in [
            ("Notch", "b50ad385-829d-3141-a216-7e7d7539ba7f"),
            ("jeb_", "a762f560-4fce-3236-812a-b80efff0b62b"),
            ("Zażółć", "80cedc37-455d-33fc-8fdd-d2ccdb657fc2"),
        ] {
            assert_eq!(
                offline_uuid(name).to_string(),
                expected,
                "offline UUID of {name}"
            );
        }
    }

    /// Test case for a standard, valid English name at max length.
    #[test]
    fn valid_max_length_ascii() {
        let name = "player_name_1234"; // 16 characters (16 bytes)
        assert!(
            is_valid_player_name(name),
            "Max length ASCII name should be valid"
        );
    }

    /// Test case for a short, valid ASCII name.
    #[test]
    fn valid_short_ascii() {
        let name = "GamerX";
        assert!(
            is_valid_player_name(name),
            "Short ASCII name should be valid"
        );
    }

    /// Test case for a name containing allowed punctuation (codepoints 33-126).
    #[test]
    fn valid_with_punctuation() {
        let name = "!-@#$%.^&*_+-=";
        assert!(
            is_valid_player_name(name),
            "Name with valid punctuation should be valid"
        );
    }

    /// Test case for allowed high-codepoint Unicode characters (like Chinese/CJK).
    #[test]
    fn valid_unicode_chinese() {
        let name = "玩家一号"; // 4 characters, 12 bytes
        assert!(
            is_valid_player_name(name),
            "Chinese characters should be valid"
        );
    }

    /// Test case for a mix of valid ASCII and Unicode characters.
    #[test]
    fn valid_mixed_chars() {
        let name = "Player_玩家"; // 9 characters
        assert!(
            is_valid_player_name(name),
            "Mixed ASCII and Unicode should be valid"
        );
    }

    /// Test case for a name that exceeds the 16-byte limit (ASCII).
    #[test]
    fn invalid_length_ascii_over() {
        let name = "this_name_is_too_long"; // 21 characters (21 bytes)
        assert!(
            !is_valid_player_name(name),
            "Name over 16 bytes (ASCII) should be invalid"
        );
    }

    /// Test case for a name that exceeds the 16-byte limit (Unicode).
    #[test]
    fn invalid_length_unicode_over() {
        let name = "超长玩家名称哈哈"; // 8 Chinese characters * 3 bytes/char = 24 bytes
        assert!(
            !is_valid_player_name(name),
            "Name over 16 bytes (Unicode) should be invalid by byte count"
        );
    }

    /// Test case for a name containing a standard space (codepoint 32).
    #[test]
    fn invalid_contains_space() {
        let name = "Player Name";
        assert!(
            !is_valid_player_name(name),
            "Name containing a space should be invalid"
        );
    }

    /// Test case for an empty string (length 0, but included for completeness).
    #[test]
    fn invalid_empty_string() {
        let name = "";
        assert!(
            is_valid_player_name(name),
            "Empty string should be valid (length <= 16 and no invalid chars)"
        );
    }

    /// Test case for a name containing a control character (e.g., Null, codepoint 0).
    #[test]
    fn invalid_contains_null() {
        let name = "Player\0Name";
        assert!(
            !is_valid_player_name(name),
            "Name containing a null character should be invalid"
        );
    }

    /// Test case for a name containing a newline character (codepoint 10).
    #[test]
    fn invalid_contains_newline() {
        let name = "Player\nName";
        assert!(
            !is_valid_player_name(name),
            "Name containing a newline should be invalid"
        );
    }

    /// Test case for a name containing the DEL control character (codepoint 127).
    #[test]
    fn invalid_contains_del() {
        // DEL character is char::from_u32(127).unwrap()
        let name = format!("Player{}Name", 127u8 as char);
        assert!(
            !is_valid_player_name(&name),
            "Name containing DEL (127) should be invalid"
        );
    }

    #[test]
    fn decrement_pending_bytes_saturating() {
        use super::decrement_pending_bytes;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let counter = AtomicUsize::new(100);
        decrement_pending_bytes(&counter, 40);
        assert_eq!(counter.load(Ordering::Relaxed), 60);

        // Underflow protection: decrementing more than current value should clamp to 0
        decrement_pending_bytes(&counter, 100);
        assert_eq!(counter.load(Ordering::Relaxed), 0);
    }
}
