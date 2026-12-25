use pumpkin_protocol::java::client::play::{CChunkBatchEnd, CChunkBatchStart, CPlayDisconnect};
use pumpkin_world::level::SyncChunk;
use std::net::SocketAddr;
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use std::{io::Write, sync::Arc};

use bytes::Bytes;
use crossbeam::atomic::AtomicCell;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::translation;
use pumpkin_protocol::java::server::play::{
    SAttack, SBlockEntityTagQuery, SBundleItemSelected, SChangeDifficulty, SChangeGameMode,
    SChatAck, SChatCommand, SChatCommandSigned, SChatMessage, SChunkBatch, SClickSlot,
    SClientCommand, SClientInformationPlay, SClientTickEnd, SCloseContainer, SCommandSuggestion,
    SConfigurationAcknowledged, SConfirmTeleport, SContainerButtonClick,
    SContainerSlotStateChanged, SCookieResponse as SPCookieResponse, SCustomPayload,
    SDebugSampleSubscription, SDebugSubscriptionRequest, SEditBook, SEntityTagQuery, SInteract,
    SJigsawGenerate, SLockDifficulty, SMoveVehicle, SPaddleBoat, SPickItemFromBlock, SPlaceRecipe,
    SPlayPingRequest, SPlayPong, SPlayResourcePack, SPlayerAbilities, SPlayerAction,
    SPlayerCommand, SPlayerInput, SPlayerLoaded, SPlayerPosition, SPlayerPositionRotation,
    SPlayerRotation, SPlayerSession, SRecipeBookChangeSettings, SRecipeBookSeenRecipe, SRenameItem,
    SSeenAdvancement, SSelectTrade, SSetBeacon, SSetCommandBlock, SSetCommandMinecart,
    SSetCreativeSlot, SSetGameRule, SSetHeldItem, SSetJigsawBlock, SSetPlayerGround,
    SSetStructureBlock, SSetTestBlock, SSpectateEntity, SSwingArm, STeleportToEntity,
    STestInstanceBlockAction, SUpdateSign, SUseItem, SUseItemOn,
};
use pumpkin_protocol::packet::MultiVersionJavaPacket;
use pumpkin_protocol::{
    ClientPacket, ConnectionState, PacketDecodeError, RawPacket, ServerPacket,
    codec::var_int::VarInt,
    java::{
        client::{config::CConfigDisconnect, login::CLoginDisconnect, play::CBundleDelimiter},
        packet_decoder::TCPNetworkDecoder,
        packet_encoder::TCPNetworkEncoder,
    },
    ser::{NetworkReadExt, NetworkWriteExt, WritingError},
};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;
use tokio::{
    io::{AsyncRead, AsyncWrite, BufReader, BufWriter},
    sync::oneshot,
};
use tokio::{
    sync::mpsc::{UnboundedReceiver, UnboundedSender},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{debug, warn};

/// The client-to-server half of a Java connection: a TCP socket, or an in-memory pipe when the
/// server is embedded in a client.
pub type JavaReadHalf = Box<dyn AsyncRead + Send + Sync + Unpin>;
/// The server-to-client half of a Java connection.
pub type JavaWriteHalf = Box<dyn AsyncWrite + Send + Sync + Unpin>;

pub mod chunk_data;
pub(crate) mod chunk_frame;
pub mod handshake;
pub mod login;
mod outgoing;
pub mod pending;
pub mod play;
pub mod recipe_helper;
pub mod status;
pub mod versions;

use chunk_data::anti_xray::{AntiXray, BYPASS_PERMISSION};
pub use chunk_data::{CChunkData, ChunkLightExt};
use chunk_frame::ChunkFrameSlot;
use outgoing::{
    ChunkBatch, DISCONNECT_FLUSH_TIMEOUT, OutgoingPacket, PacketGroup, Transform, Transformed,
    reserve_bytes, run_outgoing_packet_writer, wait_for_write,
};
pub use versions::JavaVersions;

/// What [`JavaClient::try_enqueue_packet_data_tracked`] did with a packet.
pub enum Enqueued {
    /// Not queued (closed, buffer full).
    Dropped,
    /// Queued; nothing can cancel it any more.
    Queued,
    /// Queued; a packet event or a dropped batch start can still cancel it.
    Tracked(oneshot::Receiver<bool>),
}

pub(crate) type GuardCheck = Arc<dyn Fn() -> bool + Send + Sync>;
pub(crate) type GuardReject = Arc<dyn Fn() + Send + Sync>;

/// Runs on the writer after plugin transforms, before the packet is framed.
pub(crate) struct PacketGuard {
    check: GuardCheck,
    on_pass: Option<Arc<AtomicBool>>,
    on_reject: Option<GuardReject>,
}

impl PacketGuard {
    fn shared(check: GuardCheck, on_pass: Option<Arc<AtomicBool>>) -> Self {
        Self {
            check,
            on_pass,
            on_reject: None,
        }
    }

    fn with_reject(mut self, on_reject: Option<GuardReject>) -> Self {
        self.on_reject = on_reject;
        self
    }

    fn allow(&self) -> bool {
        if !(self.check)() {
            return false;
        }
        if let Some(on_pass) = &self.on_pass {
            on_pass.store(true, Ordering::Release);
        }
        true
    }

    fn reject(&self) {
        if let Some(on_reject) = &self.on_reject {
            on_reject();
        }
    }
}

#[derive(Default)]
struct AntiXrayViewState {
    rules: Option<Arc<AntiXray>>,
    view: Option<Arc<AntiXray>>,
}

use arc_swap::ArcSwap;
use pending::PendingConnection;

use crate::entity::player::Player;
use crate::net::chunk_sender::{ChunkSendOutcome, DeliveryFailure, DirectChunk};
use crate::net::{
    ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig, decrement_pending_bytes,
};
use crate::plugin::api::events::world::chunk_send::ChunkSend;
use crate::plugin::player::player_custom_payload::PlayerCustomPayloadEvent;
use crate::plugin::server::packet::PacketSentEvent;
use crate::{error::PumpkinError, server::Server, world::World};

/// Packet id followed by its payload, as the outgoing writer expects it.
fn frame_packet(packet_id: i32, payload: &[u8]) -> Option<Bytes> {
    let mut framed = Vec::with_capacity(5 + payload.len());
    framed.write_var_int(&VarInt(packet_id)).ok()?;
    framed.extend_from_slice(payload);
    Some(framed.into())
}

fn can_bundle_motion_extras(version: JavaMinecraftVersion, extras: &[Bytes]) -> bool {
    use pumpkin_data::packet::clientbound::play::{
        BUNDLE_DELIMITER, DISCONNECT, START_CONFIGURATION, TRANSFER,
    };
    // Vanilla BundlerInfo limits the contents to 4096 packets including both primaries.
    extras.is_empty()
        || (version == CURRENT_MC_VERSION
            && extras.len() <= 4096 - 2
            && extras.iter().all(|extra| {
                extra.as_ref().get_var_int().is_ok_and(|id| {
                    ![
                        BUNDLE_DELIMITER.0,
                        START_CONFIGURATION.0,
                        DISCONNECT.0,
                        TRANSFER.0,
                    ]
                    .contains(&id.0)
                })
            }))
}

struct OutgoingEvent {
    player: Arc<Player>,
    server: Arc<Server>,
    current_version: bool,
}

fn packet_sent_event(player: Arc<Player>, data: &Bytes) -> Option<PacketSentEvent> {
    let mut reader = data.as_ref();
    let packet_id = reader.get_var_int().ok()?.0;
    let payload = data.slice(data.len() - reader.len()..);
    Some(PacketSentEvent::new_raw(player, packet_id, payload))
}

fn finish_outgoing_event(
    data: Bytes,
    event: PacketSentEvent,
    current_version: bool,
) -> Transformed {
    let extras = event
        .extra_packets
        .into_iter()
        .filter_map(|(id, payload)| frame_packet(id, &payload))
        .collect();
    let packet = if event.cancelled {
        None
    } else if current_version {
        Some(data)
    } else {
        frame_packet(event.packet_id, &event.payload)
    };
    Transformed { packet, extras }
}

#[repr(C)]
pub struct JavaClient {
    pub id: u64,
    /// The protocol the client speaks. Play packets are always encoded/decoded as
    /// `CURRENT_MC_VERSION`. Older clients are not admitted; the packet events are the hook
    /// for a plugin that converts them.
    pub version: AtomicCell<JavaMinecraftVersion>,
    /// The client's game profile information. Direct field (lock-free).
    pub gameprofile: GameProfile,
    /// The client's configuration settings. Lock-free `ArcSwap`.
    pub config: ArcSwap<PlayerConfig>,
    /// The Address used to connect to the Server, Sent in the Handshake. Direct field.
    pub server_address: String,
    /// The current connection state of the client (e.g., Handshaking, Status, Play).
    pub connection_state: AtomicCell<ConnectionState>,
    /// The client's IP address. Direct field (lock-free).
    pub address: SocketAddr,
    /// The client's brand or modpack information. Lock-free `ArcSwap`.
    pub brand: ArcSwap<Option<String>>,
    /// Associated player reference. Lock-free `ArcSwap`.
    pub player: ArcSwap<Option<Arc<Player>>>,
    /// Only populated if a dimension transfer starts before login registers the player.
    pub(crate) login_transfer: AtomicCell<Option<oneshot::Receiver<()>>>,
    /// The last anti-xray view allowed into the writer queue for chunk packets.
    anti_xray_view: Arc<ArcSwap<AntiXrayViewState>>,
    /// Set by the writer when a chunk guard rejects a queued packet.
    chunk_resend_required: Arc<AtomicBool>,
    /// A collection of tasks associated with this client. The tasks await completion when removing the client.
    tasks: TaskTracker,
    rt_handle: tokio::runtime::Handle,
    /// An notifier that is triggered when this client is closed.
    close_token: CancellationToken,
    /// Per-connection FIFO of serialized packets (vanilla Netty eventLoop).
    /// Unbounded like vanilla; `MAX_PENDING_BYTES` is the limit.
    outgoing_packet_queue_send: UnboundedSender<OutgoingPacket>,
    outgoing_packet_queue_recv: Option<UnboundedReceiver<OutgoingPacket>>,
    /// Tracks total buffered payload bytes in the outgoing queue.
    pub pending_bytes: Arc<AtomicUsize>,
    /// The packet encoder for outgoing packets.
    network_writer: std::sync::Mutex<Option<TCPNetworkEncoder<BufWriter<JavaWriteHalf>>>>,
    /// The packet decoder for incoming packets.
    network_reader: std::sync::Mutex<Option<TCPNetworkDecoder<BufReader<JavaReadHalf>>>>,
    /// Keep Alive:
    ///
    /// Whether we are waiting for a response after sending a keep alive packet.
    pub wait_for_keep_alive: AtomicBool,
    /// Set to `true` when any movement packet is received this tick.
    /// On `SClientTickEnd` (≥1.21.4), if still `false`, the player's known
    /// movement is zeroed (they stood still). Matches vanilla's `receivedMovementThisTick`.
    pub received_movement_this_tick: AtomicBool,
    /// The keep alive packet payload we send. The client should respond with the same id.
    pub keep_alive_id: AtomicCell<i64>,
    /// The last time we sent a keep alive packet.
    pub last_keep_alive_time: AtomicCell<Instant>,
    /// The last time any packet was received from the client.
    pub last_packet_time: AtomicCell<Instant>,
    /// Recent in-flight keep alive IDs with their sent timestamps.
    pub pending_keep_alives: std::sync::Mutex<Vec<(i64, Instant)>>,

    pub packet_sequence: AtomicI32,
    /// Block entities whose data must be re-sent right after the next block-change ACK.
    /// Sending it earlier is dropped by the client while the position is still predicted.
    pub pending_block_entity_resync:
        std::sync::Mutex<Vec<(Weak<World>, BlockPos, pumpkin_data::BlockStateId)>>,
    /// Packet rate limiter for incoming client packets.
    pub packet_limiter: PacketRateLimiter,
    /// ID of the last vehicle ridden by this player.
    pub last_vehicle_id: AtomicCell<Option<i32>>,
    /// Vanilla `dropSpamThrottler`: creative item drops, raised per drop and lowered each tick.
    pub drop_spam_count: AtomicI32,
    /// Vanilla `vehicleFirstGood*`: the controlled vehicle's position at the start of the tick.
    pub vehicle_first_good_pos: AtomicCell<pumpkin_util::math::vector3::Vector3<f64>>,
    /// Whether the player was floating on their last move packet.
    pub client_is_floating: AtomicBool,
    /// Consecutive ticks the player has been floating on foot.
    pub above_ground_tick_count: AtomicI32,
    /// Whether the player's controlled vehicle was floating on its last move packet.
    pub client_vehicle_is_floating: AtomicBool,
    /// Consecutive ticks the player has been floating a non-flying vehicle.
    pub above_ground_vehicle_tick_count: AtomicI32,
    /// Vanilla `suspendFlushingOnServerThread`.
    suspend_flushing: Arc<AtomicBool>,
    /// Set by the outgoing writer while it runs a `PacketSentEvent` transform.
    writer_in_transform: Arc<AtomicBool>,
}

impl JavaClient {
    #[must_use]
    pub fn from_pending(
        pending: PendingConnection,
        gameprofile: GameProfile,
        config: PlayerConfig,
    ) -> Self {
        let (send, recv) = tokio::sync::mpsc::unbounded_channel();

        Self {
            id: pending.id,
            gameprofile,
            config: ArcSwap::from_pointee(config),
            server_address: pending.server_address,
            address: pending.address,
            connection_state: pending.connection_state,
            close_token: pending.close_token,
            tasks: TaskTracker::new(),
            rt_handle: tokio::runtime::Handle::current(),
            outgoing_packet_queue_send: send,
            outgoing_packet_queue_recv: Some(recv),
            pending_bytes: Arc::new(AtomicUsize::new(0)),
            version: pending.version,
            network_writer: std::sync::Mutex::new(Some(pending.network_writer)),
            network_reader: std::sync::Mutex::new(Some(pending.network_reader)),
            brand: ArcSwap::from_pointee(pending.brand),
            player: ArcSwap::from_pointee(None),
            login_transfer: AtomicCell::new(None),
            anti_xray_view: Arc::new(ArcSwap::from_pointee(AntiXrayViewState::default())),
            chunk_resend_required: Arc::new(AtomicBool::new(false)),
            wait_for_keep_alive: AtomicBool::new(false),
            received_movement_this_tick: AtomicBool::new(false),
            keep_alive_id: AtomicCell::new(0),
            last_keep_alive_time: AtomicCell::new(Instant::now()),
            last_packet_time: AtomicCell::new(Instant::now()),
            pending_keep_alives: std::sync::Mutex::new(Vec::new()),
            packet_sequence: AtomicI32::new(-1),
            pending_block_entity_resync: std::sync::Mutex::new(Vec::new()),
            packet_limiter: pending.packet_limiter,
            last_vehicle_id: AtomicCell::new(None),
            drop_spam_count: AtomicI32::new(0),
            vehicle_first_good_pos: AtomicCell::new(pumpkin_util::math::vector3::Vector3::default()),
            client_is_floating: AtomicBool::new(false),
            above_ground_tick_count: AtomicI32::new(0),
            client_vehicle_is_floating: AtomicBool::new(false),
            above_ground_vehicle_tick_count: AtomicI32::new(0),
            suspend_flushing: Arc::new(AtomicBool::new(false)),
            writer_in_transform: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn set_anti_xray_view(
        &self,
        rules: Option<&Arc<AntiXray>>,
        view: Option<&Arc<AntiXray>>,
    ) {
        let current = self.anti_xray_view.load();
        if current.rules.as_ref().map(Arc::as_ptr) != rules.map(Arc::as_ptr)
            || current.view.as_ref().map(Arc::as_ptr) != view.map(Arc::as_ptr)
        {
            self.anti_xray_view.store(Arc::new(AntiXrayViewState {
                rules: rules.cloned(),
                view: view.cloned(),
            }));
        }
    }

    fn same_view(left: &AntiXrayViewState, right: &AntiXrayViewState) -> bool {
        left.rules.as_ref().map(Arc::as_ptr) == right.rules.as_ref().map(Arc::as_ptr)
            && left.view.as_ref().map(Arc::as_ptr) == right.view.as_ref().map(Arc::as_ptr)
    }

    /// Rechecks the negotiated view when the writer is about to frame a chunk packet.
    fn chunk_view_guard(&self) -> PacketGuard {
        let cached = self.anti_xray_view.clone();
        let expected = self.anti_xray_view.load_full();
        let player = self.player.load_full();
        let resend = self.chunk_resend_required.clone();
        let check = Arc::new(move || {
            if !Self::same_view(&cached.load(), &expected) {
                return false;
            }
            let Some(player) = player.as_ref().as_ref() else {
                return true;
            };
            let world = player.world();
            let settings = world.anti_xray.load();
            if settings.rules.as_ref().map(Arc::as_ptr) != expected.rules.as_ref().map(Arc::as_ptr)
            {
                return false;
            }
            if let Some(view) = expected.view.as_ref() {
                return settings
                    .rules
                    .as_ref()
                    .is_some_and(|rules| Arc::ptr_eq(view, rules));
            }
            let Some(rules) = expected.rules.as_ref() else {
                return true;
            };
            if !rules.use_permission {
                return false;
            }
            let Some(server) = world.server.upgrade() else {
                return false;
            };
            if server
                .plugin_manager
                .has_handlers::<crate::plugin::player::player_permission_check::PlayerPermissionCheckEvent>()
            {
                // Cached view changes come from the tick; plugin results are not run on the writer.
                return true;
            }
            server.permission_manager.has_permission(
                &player.gameprofile.id,
                BYPASS_PERMISSION,
                player.permission_lvl.load(),
            )
        });
        PacketGuard::shared(check, None).with_reject(Some(Arc::new(move || {
            resend.store(true, Ordering::Release);
        })))
    }

    pub(crate) fn take_chunk_resend_required(&self) -> bool {
        self.chunk_resend_required.swap(false, Ordering::AcqRel)
    }

    /// Vanilla `ServerCommonPacketListenerImpl.suspendFlushing`.
    pub fn suspend_flushing(&self) {
        self.suspend_flushing.store(true, Ordering::Release);
    }

    pub fn reset_flying_ticks(&self) {
        self.client_is_floating.store(false, Ordering::Relaxed);
        self.above_ground_tick_count.store(0, Ordering::Relaxed);
        self.client_vehicle_is_floating
            .store(false, Ordering::Relaxed);
        self.above_ground_vehicle_tick_count
            .store(0, Ordering::Relaxed);
    }

    /// Vanilla `resumeFlushing`: queue `flushChannel` then lift the hold.
    pub fn resume_flushing(&self) {
        self.flush_channel();
        self.suspend_flushing.store(false, Ordering::Release);
    }

    /// Flushes Channel even while suspended.
    pub fn flush_channel(&self) {
        if self
            .outgoing_packet_queue_send
            .send(OutgoingPacket::Flush)
            .is_err()
            && !self.close_token.is_cancelled()
        {
            warn!(
                "Failed to queue flush for client {}: channel closed",
                self.id
            );
            self.close();
        }
    }

    /// Drops the player again when joining failed.
    pub fn clear_player(&self) {
        self.player.store(Arc::new(None));
    }

    pub fn set_player(&self, player: Arc<Player>) {
        self.player.store(Arc::new(Some(player)));
    }

    pub async fn progress_player_packets(&self, player: &Arc<Player>, server: &Arc<Server>) {
        let Some(mut network_reader) = self
            .network_reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            return;
        };

        let keep_alive_time = server.advanced_config.networking.java.keep_alive_time;
        let mut keep_alive_interval =
            tokio::time::interval(std::time::Duration::from_secs(keep_alive_time.max(1)));
        let timeout_duration =
            std::time::Duration::from_secs(keep_alive_time.saturating_mul(2).max(1));

        // Skip the immediate first tick so we don't send a keep-alive the exact millisecond they join
        keep_alive_interval.tick().await;

        loop {
            tokio::select! {
                // KEEP-ALIVE TIMER
                _ = keep_alive_interval.tick() => {
                    // Check if the client has timed out on keep-alive responses or no packet activity
                    let has_timed_out = {
                        let pending = self
                            .pending_keep_alives
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        pending.iter().any(|(_, send_time)| send_time.elapsed() > timeout_duration)
                    } || (self.wait_for_keep_alive.load(Ordering::Relaxed) && self.last_keep_alive_time.load().elapsed() > timeout_duration)
                      || (self.last_packet_time.load().elapsed() > timeout_duration);

                    if has_timed_out {
                        self.kick(pumpkin_macros::translate_cross!(translation::java::DISCONNECT_TIMEOUT, translation::bedrock::DISCONNECT_TIMEOUT)).await;
                        break;
                    }

                    let keep_alive_id = i64::from(
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as i32,
                    );

                    self.keep_alive_id.store(keep_alive_id);
                    self.wait_for_keep_alive.store(true, Ordering::Relaxed);
                    self.last_keep_alive_time.store(Instant::now());
                    {
                        let mut pending = self
                            .pending_keep_alives
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        pending.push((keep_alive_id, Instant::now()));
                        if pending.len() > 16 {
                            pending.remove(0);
                        }
                    }
                    let packet = pumpkin_protocol::java::client::play::CKeepAlive::new(keep_alive_id);
                    self.enqueue_client_packet(&packet).await;
                }

                () = self.close_token.cancelled() => {
                    break;
                }

                // INCOMING PACKETS
                packet_opt = self.get_packet_with_reader(&mut network_reader) => {
                    let Some(packet) = packet_opt else {
                        break;
                    };
                    self.last_packet_time.store(Instant::now());

                    if !self.packet_limiter.check_packet() {
                        warn!(
                            "Client {} ({}) exceeded packet rate limit (rate: {}/s)",
                            self.id,
                            self.gameprofile.name,
                            self.packet_limiter.max_rate()
                        );
                        self.kick(TextComponent::text(
                            server
                                .advanced_config
                                .networking
                                .java
                                .packet_limiter
                                .kick_message
                                .clone(),
                        ))
                        .await;
                        break;
                    }

                    player.inbound_packets.push(packet);
                }
            }
        }
    }

    pub async fn await_tasks(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    /// Spawns a task associated with this client. All tasks spawned with this method are awaited
    /// when the client. This means tasks should complete in a reasonable amount of time or select
    /// on `Self::await_close_interrupt` to cancel the task when the client is closed
    ///
    /// Returns an `Option<JoinHandle<F::Output>>`. If the client is closed, this returns `None`.
    pub fn spawn_task<F>(&self, task: F) -> Option<JoinHandle<F::Output>>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        if self.close_token.is_cancelled() {
            None
        } else {
            Some(self.tasks.spawn_on(task, &self.rt_handle))
        }
    }

    /// Sends chunks and reports a chunk as delivered once the writer confirms it.
    #[expect(
        clippy::too_many_lines,
        reason = "streams and validates chunks for one client"
    )]
    pub async fn send_chunks(&self, chunks: &[SyncChunk]) -> ChunkSendOutcome {
        let mut outcome = ChunkSendOutcome::default();
        // A handler calling back into this client cannot wait for its own writer. Checked
        // before `ChunkSend` and the encoding, which the retry would repeat. Unreported
        // chunks count as deferred.
        if self.writer_in_transform.load(Ordering::Acquire) {
            return outcome;
        }
        let player = self.player.load_full();
        let Some(player) = player.as_ref() else {
            return outcome;
        };
        let world = player.world();
        let Some(server) = world.server.upgrade() else {
            return outcome;
        };

        let epoch = player.chunk_send_epoch.load(Ordering::Relaxed);
        let valid_chunks = ChunkSend::filter(&server, &world, chunks).await;
        outcome.record_cancelled(chunks, &valid_chunks);
        if valid_chunks.is_empty() {
            return outcome;
        }
        let settings = world.anti_xray.load_full();
        let anti_xray = settings.view_for(self, &server);
        outcome.view = anti_xray.map(Arc::downgrade);
        self.set_anti_xray_view(settings.rules.as_ref(), anti_xray);
        // Reserve before queueing work so even a single worker can coalesce concurrent logins.
        let jobs: Vec<_> = valid_chunks
            .into_iter()
            .map(|chunk| DirectChunk::prepare(chunk, &world.encoded_chunk_cache, anti_xray))
            .collect();
        let (tx, rx) = oneshot::channel();
        let encoding_world = world.clone();
        server.compute_pool.spawn(move || {
            let level = &encoding_world.level;
            let serialized: Vec<_> = jobs
                .into_iter()
                .map(|job| {
                    job.encode(
                        &encoding_world.encoded_chunk_cache,
                        &level.loaded_chunks,
                        level.biome_zoom_seed(),
                        encoding_world.dimension.has_skylight,
                    )
                })
                .collect();
            let _ = tx.send(serialized);
        });

        let Ok(serialized) = rx.await else {
            // Encoding task died -> counts as an encode failure for every chunk
            for chunk in chunks {
                let pos = Vector2::new(chunk.x, chunk.z);
                if outcome.failure(pos) == DeliveryFailure::Deferred {
                    outcome.failed.push((pos, DeliveryFailure::Unencodable));
                }
            }
            return outcome;
        };
        let stale = || {
            player.chunk_send_epoch.load(Ordering::Relaxed) != epoch
                || !Arc::ptr_eq(&player.world(), &world)
                || !settings.same_rules(&world.anti_xray.load())
        };
        if stale() {
            return outcome;
        }
        if serialized.iter().all(|(_, data)| data.is_none()) {
            outcome.failed.extend(
                serialized
                    .into_iter()
                    .map(|(pos, _)| (pos, DeliveryFailure::Unencodable)),
            );
            return outcome;
        }

        let uses_chunk_batches = self.version.load() >= JavaMinecraftVersion::V_1_20_2;
        if let Err(failure) = self.begin_chunk_send(uses_chunk_batches).await {
            outcome.failed.extend(
                serialized.into_iter().map(|(pos, data)| {
                    (pos, data.map_or(DeliveryFailure::Unencodable, |_| failure))
                }),
            );
            return outcome;
        }

        // Concurrent logins can overlap before either player is registered in the world.
        let threshold = settings.frame_threshold(&server);
        // One FIFO per connection: batch start/data/end stay in enqueue order.
        for (pos, chunk_data) in serialized {
            if settings.view_for(self, &server).is_some() != outcome.view.is_some() || stale() {
                break;
            }
            let Some(chunk) = chunk_data else {
                outcome.failed.push((pos, DeliveryFailure::Unencodable));
                continue;
            };
            if chunk.is_stale() {
                outcome.failed.push((pos, DeliveryFailure::Deferred));
                continue;
            }
            let frame = chunk.frame_slot(threshold);
            let send = self.send_tracked_chunk_packet(chunk.payload.clone(), frame);
            match send.await {
                Ok(()) => outcome.record_java_send(pos, chunk.missing),
                Err(failure) => outcome.failed.push((pos, failure)),
            }
        }

        // Every counted chunk has reached the writer's completion.
        if uses_chunk_batches {
            self.send_packet(&CChunkBatchEnd::new(outcome.sent.len() as u16))
                .await;
        }
        outcome
    }

    async fn begin_chunk_send(&self, uses_chunk_batches: bool) -> Result<(), DeliveryFailure> {
        if !uses_chunk_batches {
            return Ok(());
        }
        let start = self
            .serialize_packet(&CChunkBatchStart)
            .map_err(|_| DeliveryFailure::Deferred)?;
        self.send_tracked_chunk_packet(start, None).await
    }

    async fn send_tracked_chunk_packet(
        &self,
        data: Bytes,
        frame: Option<&ChunkFrameSlot>,
    ) -> Result<(), DeliveryFailure> {
        // The center chunk needs writer confirmation even without packet handlers.
        let guard = self.chunk_view_guard();
        if self
            .send_and_wait(
                data,
                move |data, tx| {
                    let chunk = self.chunk_packet(&data, None, frame);
                    OutgoingPacket::high_priority(data, tx)
                        .with_group(chunk)
                        .with_guard(Some(guard))
                },
                false,
            )
            .await
        {
            Ok(())
        } else if self.is_closed() {
            Err(DeliveryFailure::Deferred)
        } else {
            Err(DeliveryFailure::Cancelled)
        }
    }

    pub async fn enqueue_packet(&self, packet_data: Bytes) {
        self.enqueue_packet_data(packet_data).await;
    }

    #[allow(clippy::unused_async)]
    pub async fn enqueue_packet_data(&self, packet_data: Bytes) {
        self.try_enqueue_packet_data(packet_data);
    }

    /// Outbound choke point of all enqueue/send paths. `None` when the packet must be dropped.
    /// The `Transform`, if any, is run by the writer (see [`Self::outgoing_transform`]).
    fn reserve_pending_bytes(
        &self,
        packet_data: Bytes,
        observe: bool,
    ) -> Option<(Bytes, usize, Option<Transform>)> {
        if self.close_token.is_cancelled() {
            return None;
        }
        let transform = self.outgoing_transform(observe);
        let packet_len = self.reserve_bytes(packet_data.len())?;
        Some((packet_data, packet_len, transform))
    }

    /// Adds `packet_len` to the pending bytes. `None` (and the connection closed) on overflow.
    fn reserve_bytes(&self, packet_len: usize) -> Option<usize> {
        reserve_bytes(&self.pending_bytes, &self.close_token, self.id, packet_len)
    }

    /// `PacketSentEvent` for clients the multiversion plugin admitted below
    /// `CURRENT_MC_VERSION`: it gets the 26.3 id + payload and rewrites both.
    /// A cancelled packet is dropped; the extra packets a handler added are sent either way.
    ///
    /// For clients on `CURRENT_MC_VERSION` the event is fired as a read-only observation
    /// (cancellable) for packets in the play state when `observe` is set, so packet-level
    /// plugins (anti-cheats, protocol libraries) see every outbound packet. `observe` is
    /// `false` for packets a plugin injected itself, to avoid echoing them back.
    fn outgoing_event(&self, observe: bool) -> Option<OutgoingEvent> {
        let current_version = self.version.load() == CURRENT_MC_VERSION;
        if current_version
            && (!observe || !matches!(self.connection_state.load(), ConnectionState::Play))
        {
            return None;
        }
        let player = self.player.load_full();
        let player = player.as_ref().clone()?;
        let server = player.world().server.upgrade()?;
        if !server.plugin_manager.has_handlers::<PacketSentEvent>() {
            return None;
        }

        Some(OutgoingEvent {
            player,
            server,
            current_version,
        })
    }

    /// Defers packet events to the writer so tick-time enqueues never wait on plugins.
    fn outgoing_transform(&self, observe: bool) -> Option<Transform> {
        let outgoing = self.outgoing_event(observe)?;
        Some(Box::new(move |data| {
            Box::pin(async move {
                let Some(event) = packet_sent_event(outgoing.player, &data) else {
                    return Transformed {
                        packet: Some(data),
                        extras: Vec::new(),
                    };
                };
                let event = outgoing
                    .server
                    .plugin_manager
                    .fire(&outgoing.server, event)
                    .await;
                finish_outgoing_event(data, event, outgoing.current_version)
            })
        }))
    }

    /// Keep a projectile's motion and power in one writer turn. A plugin can
    /// replace the viewer during either event, invalidating both packets.
    pub(crate) fn enqueue_entity_packets(
        &self,
        data: Bytes,
        power: Option<Bytes>,
        current: impl Fn() -> bool + Send + 'static,
        filter_stale: impl Fn(Bytes) -> Option<Bytes> + Send + 'static,
    ) {
        if self.close_token.is_cancelled() {
            return;
        }
        let first = self.outgoing_transform(true);
        if first.is_none() && power.is_none() {
            if let Some(len) = self.reserve_bytes(data.len()) {
                self.queue_outgoing(OutgoingPacket::normal(data), len);
            }
            return;
        }
        let version = self.version.load();
        let second = power.as_ref().and_then(|_| self.outgoing_transform(true));
        let group = if power.is_some() {
            PacketGroup::Bundle {
                observed: first.is_some() || second.is_some(),
            }
        } else {
            PacketGroup::Single
        };
        let Some(reserved) = self.reserve_bytes(data.len() + power.as_ref().map_or(0, Bytes::len))
        else {
            return;
        };
        let transform: Transform = Box::new(move |data| {
            Box::pin(async move {
                let mut bundle = power.is_some() && version >= JavaMinecraftVersion::V_1_19_4;
                let mut bundle_end = 0;
                let mut packets = Vec::new();
                let mut extras = Vec::new();
                for (data, transform) in
                    std::iter::once((data, first)).chain(power.map(|p| (p, second)))
                {
                    if !current() {
                        break;
                    }
                    let result = match transform {
                        Some(transform) => transform(data).await,
                        None => Transformed {
                            packet: Some(data),
                            extras: Vec::new(),
                        },
                    };
                    // Motion extras must follow motion, before power. Power extras
                    // can stay outside the closing delimiter.
                    bundle &= result.packet.is_some()
                        && (!packets.is_empty()
                            || can_bundle_motion_extras(version, &result.extras));
                    packets.extend(result.packet);
                    bundle_end = packets.len();
                    packets.extend(result.extras.iter().cloned());
                    extras.extend(result.extras);
                }
                if !current() {
                    return Transformed {
                        packet: None,
                        extras: super::stale_tracking_extras(
                            version == CURRENT_MC_VERSION,
                            extras,
                            filter_stale,
                        )
                        .collect(),
                    };
                }
                if bundle && let Ok(delimiter) = Self::encode_packet(&CBundleDelimiter) {
                    packets.insert(0, delimiter.clone());
                    packets.insert(bundle_end + 1, delimiter);
                }
                let mut packets = packets.into_iter();
                Transformed {
                    packet: packets.next(),
                    extras: packets.collect(),
                }
            })
        });
        self.queue_outgoing(
            OutgoingPacket::Data {
                data,
                reserved,
                group,
                transform: Some(transform),
                completion: None,
                guard: None,
            },
            reserved,
        );
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_packet(&self, packet: Bytes) -> bool {
        self.send_and_wait(packet, OutgoingPacket::high_priority, false)
            .await
    }

    pub fn try_enqueue_packet(&self, packet_data: Bytes) {
        self.try_enqueue_packet_data(packet_data);
    }

    /// `false` when the packet was dropped instead (closed, buffer full). A
    /// `PacketSentEvent` cancel happens later, on the writer; see
    /// [`Self::try_enqueue_packet_data_tracked`] to learn about it.
    pub fn try_enqueue_packet_data(&self, packet_data: Bytes) -> bool {
        self.try_enqueue_packet_with_frame(packet_data, None)
    }

    #[inline]
    pub(crate) fn try_enqueue_packet_with_frame(
        &self,
        packet_data: Bytes,
        frame: Option<&ChunkFrameSlot>,
    ) -> bool {
        let Some((packet_data, packet_len, transform)) =
            self.reserve_pending_bytes(packet_data, true)
        else {
            return false;
        };
        let chunk = self.chunk_packet(&packet_data, None, frame);
        let guard = frame.map(|_| self.chunk_view_guard());
        self.queue_outgoing(
            OutgoingPacket::normal(packet_data)
                .with_transform(transform)
                .with_group(chunk)
                .with_guard(guard),
            packet_len,
        )
    }

    /// Queues the start and returns a prerequisite for the rest of the batch.
    pub(super) fn try_enqueue_chunk_batch_start(&self) -> Option<Arc<ChunkBatch>> {
        let data = self.serialize_packet(&CChunkBatchStart).ok()?;
        let (data, len, transform) = self.reserve_pending_bytes(data, true)?;
        let batch = Arc::new(ChunkBatch::new(transform.is_none()));
        let mut packet = OutgoingPacket::normal(data);
        if transform.is_some() {
            packet = packet
                .with_transform(transform)
                .with_group(PacketGroup::Start(batch.clone()));
        }
        self.queue_outgoing(packet, len).then_some(batch)
    }

    pub(super) fn try_enqueue_chunk_batch_end(
        &self,
        batch: &Arc<ChunkBatch>,
        queued: u16,
    ) -> Enqueued {
        // The queued count bounds the VarInt size of the writer's corrected count.
        let Ok(end) = self.serialize_packet(&CChunkBatchEnd::new(queued)) else {
            return Enqueued::Dropped;
        };
        self.try_enqueue_tracked(end, PacketGroup::End(batch.clone(), queued), None, false)
    }

    /// Tracks packets that can still be dropped by the writer. The result resolves to
    /// `true` once written and `false` when cancelled or skipped.
    pub(super) fn try_enqueue_packet_data_tracked(
        &self,
        packet_data: Bytes,
        batch: Option<&Arc<ChunkBatch>>,
        frame: Option<&ChunkFrameSlot>,
    ) -> Enqueued {
        let chunk = self.chunk_packet(&packet_data, batch, frame);
        self.try_enqueue_tracked(packet_data, chunk, None, false)
    }

    pub(super) fn try_enqueue_chunk_packet_data_tracked(
        &self,
        packet_data: Bytes,
        batch: Option<&Arc<ChunkBatch>>,
        frame: Option<&ChunkFrameSlot>,
    ) -> Enqueued {
        let chunk = self.chunk_packet(&packet_data, batch, frame);
        // A rejection marks the client for a sender refresh; keep the untracked fast path.
        self.try_enqueue_tracked(packet_data, chunk, Some(self.chunk_view_guard()), false)
    }

    pub(super) fn try_enqueue_packet_data_tracked_guarded(
        &self,
        packet_data: Bytes,
        batch: Option<&Arc<ChunkBatch>>,
        frame: Option<&ChunkFrameSlot>,
        check: GuardCheck,
        on_pass: Option<Arc<AtomicBool>>,
    ) -> Enqueued {
        let chunk = self.chunk_packet(&packet_data, batch, frame);
        self.try_enqueue_tracked(
            packet_data,
            chunk,
            Some(PacketGuard::shared(check, on_pass)),
            true,
        )
    }

    pub(crate) fn try_enqueue_packet_data_guarded(
        &self,
        packet_data: Bytes,
        check: GuardCheck,
        on_pass: Option<Arc<AtomicBool>>,
        on_reject: Option<GuardReject>,
    ) -> bool {
        let Some((packet_data, packet_len, transform)) =
            self.reserve_pending_bytes(packet_data, true)
        else {
            return false;
        };
        self.queue_outgoing(
            OutgoingPacket::normal(packet_data)
                .with_transform(transform)
                .with_guard(Some(
                    PacketGuard::shared(check, on_pass).with_reject(on_reject),
                )),
            packet_len,
        )
    }

    fn chunk_packet(
        &self,
        data: &Bytes,
        batch: Option<&Arc<ChunkBatch>>,
        frame: Option<&ChunkFrameSlot>,
    ) -> PacketGroup {
        let frame = frame
            .filter(|_| self.version.load() == CURRENT_MC_VERSION)
            .map(|slot| slot.subscribe(data));
        if batch.is_none() && frame.is_none() {
            PacketGroup::Single
        } else {
            PacketGroup::Chunk(batch.cloned(), frame)
        }
    }

    fn try_enqueue_tracked(
        &self,
        data: Bytes,
        group: PacketGroup,
        guard: Option<PacketGuard>,
        force_track: bool,
    ) -> Enqueued {
        let Some((packet_data, packet_len, transform)) = self.reserve_pending_bytes(data, true)
        else {
            return Enqueued::Dropped;
        };
        let (packet, outcome) = if force_track || transform.is_some() || !group.has_started() {
            let (tx, rx) = oneshot::channel();
            (
                OutgoingPacket::high_priority(packet_data, tx)
                    .with_transform(transform)
                    .with_guard(guard),
                Enqueued::Tracked(rx),
            )
        } else {
            (
                OutgoingPacket::normal(packet_data).with_guard(guard),
                Enqueued::Queued,
            )
        };
        if self.queue_outgoing(packet.with_group(group), packet_len) {
            outcome
        } else {
            Enqueued::Dropped
        }
    }

    /// Like [`Self::try_enqueue_packet_data`], but drops the packet unless `still_current`
    /// holds once the `PacketSentEvent` handlers ran, as they may have made it stale.
    pub fn try_enqueue_packet_data_if(
        &self,
        packet_data: Bytes,
        still_current: impl FnOnce() -> bool + Send + 'static,
    ) -> bool {
        let Some((data, len, transform)) = self.reserve_pending_bytes(packet_data, true) else {
            return false;
        };
        let transform = transform.map(|transform| -> Transform {
            Box::new(move |data| {
                Box::pin(async move {
                    let mut result = transform(data).await;
                    if !still_current() {
                        result.packet = None;
                    }
                    result
                })
            })
        });
        self.queue_outgoing(OutgoingPacket::normal(data).with_transform(transform), len)
    }

    /// Like [`Self::try_enqueue_packet_data`] but does not fire `PacketSentEvent` for
    /// current-version clients. For packets that a plugin already observed itself.
    pub fn try_enqueue_packet_data_unobserved(&self, packet_data: Bytes) -> bool {
        let Some((packet_data, packet_len, transform)) =
            self.reserve_pending_bytes(packet_data, false)
        else {
            return false;
        };
        self.queue_outgoing(
            OutgoingPacket::normal(packet_data).with_transform(transform),
            packet_len,
        )
    }

    /// Queues an already-formatted raw Java packet (`packet_id` + client-version `payload`)
    /// directly onto the wire queue without firing `PacketSentEvent`.
    /// Use this for packets independent of a tracking event.
    pub fn try_enqueue_raw_packet_direct(&self, packet_id: i32, payload: &[u8]) -> bool {
        if self.close_token.is_cancelled() {
            return false;
        }
        let Some(packet_data) = frame_packet(packet_id, payload) else {
            return false;
        };
        let Some(packet_len) = self.reserve_bytes(packet_data.len()) else {
            return false;
        };
        self.queue_outgoing(OutgoingPacket::normal(packet_data), packet_len)
    }

    /// `false` once the writer is gone. Then the connection is closed.
    fn queue_outgoing(&self, packet: OutgoingPacket, packet_len: usize) -> bool {
        if self.outgoing_packet_queue_send.send(packet).is_ok() {
            return true;
        }
        decrement_pending_bytes(&self.pending_bytes, packet_len);
        // It is expected that the packet will fail if closed
        if !self.close_token.is_cancelled() {
            warn!(
                "Failed to add packet to the outgoing packet queue for client {}: channel closed",
                self.id
            );
            // Connection to the client closed since the stream is in an unknown state
            self.close();
        }
        false
    }

    pub async fn await_close_interrupt(&self) {
        self.close_token.cancelled().await;
    }

    pub async fn get_packet_with_reader(
        &self,
        network_reader: &mut TCPNetworkDecoder<BufReader<JavaReadHalf>>,
    ) -> Option<RawPacket> {
        tokio::select! {
            () = self.await_close_interrupt() => {
                debug!("Canceling player packet processing");
                None
            },
            packet_result = network_reader.get_raw_packet() => {
                match packet_result {
                    Ok(packet) => Some(packet),
                    Err(err) => {
                        if !matches!(err, PacketDecodeError::ConnectionClosed) {
                            debug!("Failed to decode packet from client {}: {}", self.id, err);
                            let text = format!("Error while reading incoming packet {err}");
                            self.kick(TextComponent::text(text)).await;
                        }
                        None
                    }
                }
            }
        }
    }

    /// Disconnect packet for the current state. `None` in handshake/status.
    fn serialize_disconnect(&self, reason: &TextComponent) -> Option<Bytes> {
        match self.connection_state.load() {
            ConnectionState::Login => {
                // TextComponent implements Serialize and writes in bytes instead of String
                let packet = CLoginDisconnect::new(
                    serde_json::to_string(&reason.0).unwrap_or_else(|_| String::new()),
                );
                self.serialize_packet(&packet).ok()
            }
            ConnectionState::Config => {
                let reason_text = reason.clone().get_text();
                let packet = CConfigDisconnect::new(&reason_text);
                self.serialize_packet(&packet).ok()
            }
            ConnectionState::Play => {
                let packet = CPlayDisconnect::new(reason);
                self.serialize_packet(&packet).ok()
            }
            _ => None,
        }
    }

    pub fn try_kick(&self, reason: &TextComponent) {
        if let Some(data) = self.serialize_disconnect(reason) {
            let transform = self.outgoing_transform(false);
            let packet_len = data.len();
            let _ = self.pending_bytes.fetch_add(packet_len, Ordering::AcqRel);
            // The writer drains and flushes it after `close()`
            if self
                .outgoing_packet_queue_send
                .send(OutgoingPacket::normal(data).with_transform(transform))
                .is_err()
            {
                decrement_pending_bytes(&self.pending_bytes, packet_len);
                // Expected: the writer task is already gone.
                debug!(
                    "Disconnect packet for client {} dropped: outgoing packet queue closed",
                    self.id
                );
            }
        }
        let reason_text = reason.clone().get_text();
        warn!("Closing connection for {}: {reason_text}", self.id);
        self.close();
    }

    pub async fn kick(&self, reason: TextComponent) {
        self.kick_explicit(&reason, true).await;
    }

    pub async fn kick_explicit(&self, reason: &TextComponent, send_packet: bool) {
        if send_packet && let Some(data) = self.serialize_disconnect(reason) {
            // Stalled peer: never flushes -> Close anyway.
            let _ = tokio::time::timeout(
                DISCONNECT_FLUSH_TIMEOUT,
                self.send_and_wait(
                    data,
                    OutgoingPacket::flushed,
                    self.writer_in_transform.load(Ordering::Acquire),
                ),
            )
            .await;
        }
        let reason_text = reason.clone().get_text();
        warn!("Closing connection for {}: {reason_text}", self.id);
        self.close();
    }

    pub async fn send_packet_now(&self, packet: Bytes) {
        self.send_packet_now_data(packet).await;
    }

    /// Enqueues a packet and waits for the writer to write it into the `BufWriter`
    /// before the TCP flush. Returns `false` if enqueueing fails or the writer drops it.
    ///
    /// If the writer is already running a `PacketSentEvent` handler when the send starts,
    /// returns the enqueue result. A handler can still cancel the queued packet later.
    pub async fn send_packet_now_data(&self, packet: Bytes) -> bool {
        self.send_and_wait(
            packet,
            OutgoingPacket::high_priority,
            self.writer_in_transform.load(Ordering::Acquire),
        )
        .await
    }

    /// Enqueue and wait for the writer's completion, `Framed` or `Flushed` per `make`.
    /// `false` when the packet was dropped instead of queued, or cancelled by a
    /// `PacketSentEvent` handler.
    ///
    /// Called while this client's writer runs a `PacketSentEvent` handler (the handler
    /// itself sending to the player), it returns once the packet is queued: the writer
    /// only gets to it after the handler returns, so waiting would never end.
    async fn send_and_wait(
        &self,
        packet: Bytes,
        make: impl FnOnce(Bytes, oneshot::Sender<bool>) -> OutgoingPacket,
        reentrant: bool,
    ) -> bool {
        let Some((packet, packet_len, transform)) = self.reserve_pending_bytes(packet, true) else {
            return false;
        };

        let (completion_tx, completion_rx) = oneshot::channel();
        if !self.queue_outgoing(
            make(packet, completion_tx).with_transform(transform),
            packet_len,
        ) {
            return false;
        }

        let written = wait_for_write(reentrant, completion_rx).await;
        if written.is_err() && !self.close_token.is_cancelled() {
            // The outgoing packet task dropped before confirming the write.
            self.close();
        }
        written.unwrap_or(false)
    }

    /// For layouts other than the current one; everything else uses [`Self::write_packet`].
    pub fn write_packet_for_version<P: ClientPacket>(
        packet: &P,
        version: JavaMinecraftVersion,
        write: impl Write,
    ) -> Result<(), WritingError> {
        pumpkin_protocol::java::packet_encoder::write_packet(packet, &version, write)
    }

    /// Writes the packet id and payload as `CURRENT_MC_VERSION`.
    pub fn write_packet<P: ClientPacket>(
        packet: &P,
        write: impl Write,
    ) -> Result<(), WritingError> {
        Self::write_packet_for_version(packet, CURRENT_MC_VERSION, write)
    }

    /// The bytes every Java client is sent, whatever its version. Older clients get them
    /// translated by a `PacketSentEvent` handler.
    pub fn encode_packet<P: ClientPacket>(packet: &P) -> Result<Bytes, WritingError> {
        pumpkin_protocol::java::packet_encoder::serialize_packet(packet, &CURRENT_MC_VERSION)
    }

    /// [`Self::encode_packet`] as a method.
    pub fn serialize_packet<P: ClientPacket>(&self, packet: &P) -> Result<Bytes, WritingError> {
        Self::encode_packet(packet)
    }

    /// `false` when serialization or enqueueing fails (closed, buffer full). A
    /// `PacketSentEvent` cancel happens later, on the writer. See
    /// [`Self::try_enqueue_packet_data_tracked`] for the writer's result.
    pub fn try_send_packet<P: ClientPacket>(&self, packet: &P) -> bool {
        self.serialize_packet(packet)
            .is_ok_and(|data| self.try_enqueue_packet_data(data))
    }

    pub async fn send_packet<P: ClientPacket>(&self, packet: &P) {
        if let Ok(data) = self.serialize_packet(packet) {
            self.send_packet_now(data).await;
        }
    }

    pub async fn enqueue_client_packet<P: ClientPacket>(&self, packet: &P) {
        if let Ok(data) = self.serialize_packet(packet) {
            self.enqueue_packet(data).await;
        }
    }

    /// Handles an incoming packet, routing it to the appropriate handler based on the current connection state.
    ///
    /// This function takes a `RawPacket` and routes it to the corresponding handler based on the current connection state.
    /// It supports the following connection states:
    ///
    /// - **Handshake:** Handles handshake packets.
    /// - **Status:** Handles status request and ping packets.
    /// - **Login/Transfer:** Handles login and transfer packets.
    /// - **Config:** Handles configuration packets.
    pub fn start_outgoing_packet_task(&mut self) {
        let Some(packet_receiver) = self.outgoing_packet_queue_recv.take() else {
            return;
        };
        let close_token = self.close_token.clone();
        let pending_bytes = self.pending_bytes.clone();
        let Some(writer) = self
            .network_writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            return;
        };
        let id = self.id;
        let suspend_flushing = self.suspend_flushing.clone();
        let in_transform = self.writer_in_transform.clone();
        self.spawn_task(async move {
            run_outgoing_packet_writer(
                packet_receiver,
                writer,
                close_token,
                suspend_flushing,
                pending_bytes,
                id,
                in_transform,
            )
            .await;
        });
    }

    /// Closes the connection to the client.
    ///
    /// This function marks the connection as closed using an atomic flag. It's generally preferable
    /// to use the `kick` function if you want to send a specific message to the client explaining the reason for the closure.
    /// However, use `close` in scenarios where sending a message is not critical or might not be possible (e.g., sudden connection drop).
    ///
    /// # Notes
    ///
    /// This function does not attempt to send any disconnect packets to the client.
    /// Packets already queued are still written and flushed, bounded by `DISCONNECT_FLUSH_TIMEOUT`.
    pub fn close(&self) {
        self.close_token.cancel();
    }

    pub fn is_closed(&self) -> bool {
        self.close_token.is_cancelled()
    }

    #[expect(clippy::too_many_lines)]
    pub fn handle_play_packet(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: &RawPacket,
    ) -> Result<(), Box<dyn PumpkinError>> {
        // The multiversion plugin has converted older clients' packets to 26.3 by now.
        let version = CURRENT_MC_VERSION;

        let event_payload;
        let (packet_id, mut payload) = if server
            .plugin_manager
            .has_handlers::<crate::plugin::server::packet::PacketReceivedEvent>(
        ) {
            let mut event = crate::plugin::server::packet::PacketReceivedEvent::new(
                player.clone(),
                packet.id,
                packet.payload.clone(),
            );
            event = server.plugin_manager.fire_blocking(server, event);
            if event.cancelled {
                return Ok(());
            }
            event_payload = event.payload;
            (event.packet_id, &event_payload[..])
        } else {
            (packet.id, &packet.payload[..])
        };

        match packet_id {
            id if id == SConfirmTeleport::to_id(version) => {
                self.handle_confirm_teleport(
                    player,
                    &SConfirmTeleport::read(&mut payload, &version)?,
                );
            }
            id if id == SChangeGameMode::to_id(version) => {
                self.handle_change_game_mode(
                    player,
                    &SChangeGameMode::read(&mut payload, &version)?,
                );
            }
            id if id == SChatAck::to_id(version) => {
                let packet = SChatAck::read(&mut payload, &version)?;
                self.handle_chat_ack(player, &packet);
            }
            id if id == SChatCommand::to_id(version) => {
                let packet = SChatCommand::read(&mut payload, &version)?;
                let cmd = packet.command.to_string();
                let client_platform = player.client.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                // TODO: commands write the world off-tick, racing tick read-then-write, run them in the tick
                server.spawn_task(async move {
                    if let ClientPlatform::Java(client) = client_platform.as_ref() {
                        let packet = SChatCommand { command: &cmd };
                        client
                            .handle_chat_command(&player_c, &server_c, &packet)
                            .await;
                    }
                });
            }
            id if id == SChatCommandSigned::to_id(version) => {
                let mut signed_payload = payload;
                let cmd =
                    if let Ok(signed) = SChatCommandSigned::read(&mut signed_payload, &version) {
                        signed.command.to_string()
                    } else {
                        SChatCommand::read(&mut payload, &version)?
                            .command
                            .to_string()
                    };
                let client_platform = player.client.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                // TODO: commands write the world off-tick, racing tick read-then-write; run them in the tick
                server.spawn_task(async move {
                    if let ClientPlatform::Java(client) = client_platform.as_ref() {
                        let packet = SChatCommand { command: &cmd };
                        client
                            .handle_chat_command(&player_c, &server_c, &packet)
                            .await;
                    }
                });
            }
            id if id == SChatMessage::to_id(version) => {
                let packet = SChatMessage::read(&mut payload, &version)?;
                let msg = packet.message.to_string();
                let signature = packet.signature.map(<[u8]>::to_vec);
                let ack = packet.acknowledged.to_vec();
                let ts = packet.timestamp;
                let salt = packet.salt;
                let count = packet.message_count;
                let checksum = packet.checksum;
                let client_platform = player.client.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                server.spawn_task(async move {
                    if let ClientPlatform::Java(client) = client_platform.as_ref() {
                        let packet = SChatMessage {
                            message: &msg,
                            timestamp: ts,
                            salt,
                            signature: signature.as_deref(),
                            message_count: count,
                            acknowledged: &ack,
                            checksum,
                        };
                        client
                            .handle_chat_message(&server_c, &player_c, packet)
                            .await;
                    }
                });
            }
            id if id == SClientInformationPlay::to_id(version) => {
                self.handle_client_information(
                    server,
                    player,
                    &SClientInformationPlay::read(&mut payload, &version)?,
                );
            }
            id if id == SClientCommand::to_id(version) => {
                self.handle_client_status(player, &SClientCommand::read(&mut payload, &version)?);
            }
            id if id == SPlayerInput::to_id(version) => {
                self.handle_player_input(
                    player,
                    &SPlayerInput::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SMoveVehicle::to_id(version) => {
                self.handle_move_vehicle(
                    player,
                    &SMoveVehicle::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SPaddleBoat::to_id(version) => {
                self.handle_paddle_boat(player, &SPaddleBoat::read(&mut payload, &version)?);
            }
            id if id == SInteract::to_id(version) => {
                self.handle_interact(player, &SInteract::read(&mut payload, &version)?, server);
            }
            id if id == SBundleItemSelected::to_id(version) => {
                self.handle_bundle_item_selected(
                    player,
                    &SBundleItemSelected::read(&mut payload, &version)?,
                );
            }
            id if id == SAttack::to_id(version) => {
                self.handle_attack(player, &SAttack::read(&mut payload, &version)?, server);
            }
            id if id == STeleportToEntity::to_id(version) => {
                self.handle_teleport_to_entity(
                    player,
                    &STeleportToEntity::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == pumpkin_protocol::java::server::play::SKeepAlive::to_id(version) => {
                self.handle_keep_alive(
                    player,
                    &pumpkin_protocol::java::server::play::SKeepAlive::read(
                        &mut payload,
                        &version,
                    )?,
                );
            }
            id if id == SClientTickEnd::to_id(version) => {
                self.handle_client_tick_end(player);
            }
            id if id == STestInstanceBlockAction::to_id(version) => {
                self.handle_test_instance_block_action(
                    player,
                    &STestInstanceBlockAction::read(&mut payload, &version)?,
                );
            }
            id if id == SSetTestBlock::to_id(version) => {
                self.handle_set_test_block(player, &SSetTestBlock::read(&mut payload, &version)?);
            }
            id if id == SDebugSubscriptionRequest::to_id(version) => {
                self.handle_debug_subscription_request(
                    player,
                    &SDebugSubscriptionRequest::read(&mut payload, &version)?,
                );
            }
            id if id == SDebugSampleSubscription::to_id(version) => {
                self.handle_debug_sample_subscription(
                    player,
                    &SDebugSampleSubscription::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayerPosition::to_id(version) => {
                self.handle_position(
                    player,
                    server,
                    &SPlayerPosition::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayerPositionRotation::to_id(version) => {
                self.handle_position_rotation(
                    player,
                    server,
                    &SPlayerPositionRotation::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayerRotation::to_id(version) => {
                self.handle_rotation(
                    player,
                    server,
                    &SPlayerRotation::read(&mut payload, &version)?,
                );
            }
            id if id == SSetPlayerGround::to_id(version) => {
                self.handle_player_ground(
                    player,
                    server,
                    &SSetPlayerGround::read(&mut payload, &version)?,
                );
            }
            id if id == SPickItemFromBlock::to_id(version) => {
                self.handle_pick_item_from_block(
                    player,
                    &SPickItemFromBlock::read(&mut payload, &version)?,
                );
            }
            id if id
                == pumpkin_protocol::java::server::play::SPickItemFromEntity::to_id(version) =>
            {
                self.handle_pick_item_from_entity(
                    player,
                    &pumpkin_protocol::java::server::play::SPickItemFromEntity::read(
                        &mut payload,
                        &version,
                    )?,
                );
            }
            id if id == SPlayerAbilities::to_id(version) => {
                self.handle_player_abilities(
                    player,
                    &SPlayerAbilities::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SPlayerAction::to_id(version) => {
                self.handle_player_action(
                    player,
                    &SPlayerAction::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SSetCommandBlock::to_id(version) => {
                self.handle_set_command_block(
                    player,
                    &SSetCommandBlock::read(&mut payload, &version)?,
                );
            }
            id if id == SSetJigsawBlock::to_id(version) => {
                self.handle_set_jigsaw_block(
                    player,
                    &SSetJigsawBlock::read(&mut payload, &version)?,
                );
            }
            id if id == SJigsawGenerate::to_id(version) => {
                self.handle_jigsaw_generate(
                    player,
                    &SJigsawGenerate::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayerCommand::to_id(version) => {
                self.handle_player_command(
                    player,
                    &SPlayerCommand::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SPlayerLoaded::to_id(version) => {
                Self::handle_player_loaded(player);
            }
            id if id == SPlayPingRequest::to_id(version) => {
                self.handle_play_ping_request(&SPlayPingRequest::read(&mut payload, &version)?);
            }
            id if id == SClickSlot::to_id(version) => {
                player.on_slot_click(SClickSlot::read(&mut payload, &version)?, server);
            }
            id if id == SContainerButtonClick::to_id(version) => {
                player.on_container_button_click(&SContainerButtonClick::read(
                    &mut payload,
                    &version,
                )?);
            }
            id if id == SSetHeldItem::to_id(version) => {
                self.handle_set_held_item(
                    server,
                    player,
                    &SSetHeldItem::read(&mut payload, &version)?,
                );
            }
            id if id == SSetCreativeSlot::to_id(version) => {
                self.handle_set_creative_slot(
                    player,
                    SSetCreativeSlot::read(&mut payload, &version)?,
                )?;
            }
            id if id == SSwingArm::to_id(version) => {
                self.handle_swing_arm(server, player, &SSwingArm::read(&mut payload, &version)?);
            }
            id if id == SUpdateSign::to_id(version) => {
                self.handle_sign_update(player, &SUpdateSign::read(&mut payload, &version)?);
            }
            id if id == SEditBook::to_id(version) => {
                self.handle_edit_book(player, &SEditBook::read(&mut payload, &version)?);
            }
            id if id == SUseItemOn::to_id(version) => {
                self.handle_use_item_on(
                    player,
                    &SUseItemOn::read(&mut payload, &version)?,
                    server,
                )?;
            }
            id if id == SUseItem::to_id(version) => {
                self.handle_use_item(player, &SUseItem::read(&mut payload, &version)?, server);
            }
            id if id == SCommandSuggestion::to_id(version) => {
                self.handle_command_suggestion(
                    player,
                    &SCommandSuggestion::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SPCookieResponse::to_id(version) => {
                self.handle_cookie_response(&SPCookieResponse::read(&mut payload, &version)?);
            }
            id if id == SCloseContainer::to_id(version) => {
                let _ = SCloseContainer::read(&mut payload, &version)?;
                self.handle_close_container(player);
            }
            id if id == SChunkBatch::to_id(version) => {
                self.handle_chunk_batch(player, &SChunkBatch::read(&mut payload, &version)?);
            }
            id if id == SPlayerSession::to_id(version) => {
                let session = SPlayerSession::read(&mut payload, &version)?;
                let client_platform = player.client.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                server.spawn_task(async move {
                    if let ClientPlatform::Java(client) = client_platform.as_ref() {
                        client
                            .handle_chat_session_update(&player_c, &server_c, session)
                            .await;
                    }
                });
            }
            id if id == SCustomPayload::to_id(version) => {
                let payload = SCustomPayload::read(&mut payload, &version)?;
                let channel_str = payload.channel.to_string();
                let event = PlayerCustomPayloadEvent::new(
                    player.clone(),
                    channel_str.clone(),
                    Bytes::copy_from_slice(payload.data),
                );
                server.plugin_manager.fire_blocking(server, event);

                if channel_str == "minecraft:register" {
                    if let Ok(channels_data) = std::str::from_utf8(payload.data) {
                        for ch in channels_data.split('\0') {
                            if !ch.is_empty() {
                                let mut reg_event = crate::plugin::api::events::player::player_register_channel::PlayerRegisterChannelEvent::new(
                                    player.clone(),
                                    ch.to_string(),
                                );
                                reg_event = server.plugin_manager.fire_blocking(server, reg_event);
                                let ch_event = crate::plugin::api::events::player::player_channel::PlayerChannelEvent {
                                    player: player.clone(),
                                    channel: ch.to_string(),
                                    cancelled: false,
                                };
                                server.plugin_manager.fire_blocking(server, ch_event);
                            }
                        }
                    }
                } else if channel_str == "minecraft:unregister"
                    && let Ok(channels_data) = std::str::from_utf8(payload.data)
                {
                    for ch in channels_data.split('\0') {
                        if !ch.is_empty() {
                            let mut unreg_event = crate::plugin::api::events::player::player_unregister_channel::PlayerUnregisterChannelEvent::new(
                                player.clone(),
                                ch.to_string(),
                            );
                            unreg_event = server.plugin_manager.fire_blocking(server, unreg_event);
                        }
                    }
                } else if channel_str == "minecraft:brand" {
                    use pumpkin_protocol::ser::NetworkReadSliceExt;
                    let mut brand_slice = payload.data;
                    if let Ok(brand) = brand_slice.get_str_bounded_borrowed(256) {
                        self.brand.store(Arc::new(Some(brand.to_string())));
                    }
                }
            }
            id if id == SRecipeBookChangeSettings::to_id(version) => {
                self.handle_recipe_book_change_settings(
                    server,
                    player,
                    &SRecipeBookChangeSettings::read(&mut payload, &version)?,
                );
            }
            id if id == SRecipeBookSeenRecipe::to_id(version) => {
                self.handle_recipe_book_seen_recipe(
                    server,
                    player,
                    &SRecipeBookSeenRecipe::read(&mut payload, &version)?,
                );
            }
            id if id == SRenameItem::to_id(version) => {
                player.on_rename_item(&SRenameItem::read(&mut payload, &version)?);
            }
            id if id == SPlaceRecipe::to_id(version) => {
                let packet = SPlaceRecipe::read(&mut payload, &version)?;
                self.handle_place_recipe(server, player, &packet);
            }
            id if id
                == pumpkin_protocol::java::server::play::SCustomClickAction::to_id(version) =>
            {
                let packet = pumpkin_protocol::java::server::play::SCustomClickAction::read(
                    &mut payload,
                    &version,
                )?;
                let event = crate::plugin::api::events::dialog::dialog_click_action::DialogClickActionEvent::new(
                    player.clone(),
                    packet.action_id.to_string(),
                    packet.payload.map(Bytes::copy_from_slice),
                );
                server.plugin_manager.fire_blocking(server, event);
            }
            id if id == SSelectTrade::to_id(version) => {
                self.handle_select_trade(player, &SSelectTrade::read(&mut payload, &version)?);
            }
            id if id == SSeenAdvancement::to_id(version) => {
                self.handle_seen_advancement(
                    player,
                    &SSeenAdvancement::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayResourcePack::to_id(version) => {
                self.handle_play_resource_pack_response(
                    server,
                    player,
                    &SPlayResourcePack::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayPong::to_id(version) => {
                self.handle_play_pong(player, &SPlayPong::read(&mut payload, &version)?);
            }
            id if id == SLockDifficulty::to_id(version) => {
                self.handle_lock_difficulty(
                    server,
                    player,
                    &SLockDifficulty::read(&mut payload, &version)?,
                );
            }
            id if id == SChangeDifficulty::to_id(version) => {
                self.handle_change_difficulty(
                    server,
                    player,
                    &SChangeDifficulty::read(&mut payload, &version)?,
                );
            }
            id if id == SSetBeacon::to_id(version) => {
                self.handle_set_beacon(player, &SSetBeacon::read(&mut payload, &version)?);
            }
            id if id == SContainerSlotStateChanged::to_id(version) => {
                self.handle_container_slot_state_changed(
                    player,
                    &SContainerSlotStateChanged::read(&mut payload, &version)?,
                );
            }
            id if id == SSpectateEntity::to_id(version) => {
                self.handle_spectate_entity(
                    player,
                    &SSpectateEntity::read(&mut payload, &version)?,
                );
            }
            id if id == SSetCommandMinecart::to_id(version) => {
                self.handle_set_command_minecart(
                    player,
                    &SSetCommandMinecart::read(&mut payload, &version)?,
                );
            }
            id if id == SSetStructureBlock::to_id(version) => {
                self.handle_set_structure_block(
                    player,
                    &SSetStructureBlock::read(&mut payload, &version)?,
                );
            }
            id if id == SSetGameRule::to_id(version) => {
                self.handle_set_game_rule(player, &SSetGameRule::read(&mut payload, &version)?);
            }
            id if id == SBlockEntityTagQuery::to_id(version) => {
                self.handle_block_entity_tag_query(
                    player,
                    &SBlockEntityTagQuery::read(&mut payload, &version)?,
                );
            }
            id if id == SEntityTagQuery::to_id(version) => {
                self.handle_entity_tag_query(
                    player,
                    &SEntityTagQuery::read(&mut payload, &version)?,
                );
            }
            id if id == SConfigurationAcknowledged::to_id(version) => {
                self.handle_configuration_acknowledged(player);
            }
            _ => {
                warn!("Failed to handle player packet id {}", packet_id);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::entities::sign::SignBlockEntity;
    use crate::entity::{
        EntityBase,
        ai::test_support::{java_sound_recipient, server, wait_for_java_packets},
    };
    use crate::plugin::{BoxFuture, EventRwHandler, api::events::EventPriority};
    use pumpkin_data::{dimension::Dimension, packet::clientbound::play::KEEP_ALIVE};
    use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};
    use pumpkin_world::chunk::ChunkData;
    use std::time::Duration;
    use tokio::{sync::Notify, time::timeout};

    const BLOCKING_KEEP_ALIVE_ID: i64 = 1;

    struct CenterChunkHandler {
        entered: Notify,
        resume: Notify,
        cancel_chunk: AtomicBool,
    }

    impl EventRwHandler<PacketSentEvent> for CenterChunkHandler {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == KEEP_ALIVE.0
                    && event.payload.as_ref() == BLOCKING_KEEP_ALIVE_ID.to_be_bytes()
                {
                    self.entered.notify_one();
                    self.resume.notified().await;
                } else if event.packet_id == CChunkData::to_id(CURRENT_MC_VERSION) {
                    event.cancelled = self.cancel_chunk.load(Ordering::Relaxed);
                }
            })
        }
    }

    #[derive(Default)]
    struct CountChunkSend(AtomicUsize);

    impl EventRwHandler<ChunkSend> for CountChunkSend {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            _event: &'a mut ChunkSend,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.fetch_add(1, Ordering::Relaxed);
            })
        }
    }

    #[derive(Default)]
    struct StallChunkBatch {
        stall_at_start: bool,
        stall_at_chunk: usize,
        stall_at_end: bool,
        chunks: AtomicUsize,
        entered: Notify,
        resume: Notify,
    }

    impl EventRwHandler<PacketSentEvent> for StallChunkBatch {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if (self.stall_at_start
                    && event.packet_id == CChunkBatchStart::to_id(CURRENT_MC_VERSION))
                    || (self.stall_at_end
                        && event.packet_id == CChunkBatchEnd::to_id(CURRENT_MC_VERSION))
                    || (event.packet_id == CChunkData::to_id(CURRENT_MC_VERSION)
                        && self.chunks.fetch_add(1, Ordering::Relaxed) + 1 == self.stall_at_chunk)
                {
                    self.entered.notify_one();
                    self.resume.notified().await;
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chunk_becomes_ready_while_the_next_chunk_or_batch_end_is_stalled()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "ChunkBatchTest")?;
        let center = player.get_entity().chunk_pos.load();
        let next = Vector2::new(center.x + 1, center.y);
        for pos in [center, next] {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
            player.chunk_sender.lock().unwrap().enqueue_chunk(pos);
        }

        let handler = Arc::new(StallChunkBatch {
            stall_at_chunk: 2,
            stall_at_end: true,
            ..Default::default()
        });
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);
        player.tick(&server);

        let deadline = Duration::from_secs(3);
        for pos in [center, next] {
            timeout(deadline, handler.entered.notified()).await?;
            let ready = timeout(deadline, async {
                while !player.chunk_sender.lock().unwrap().is_chunk_ready(&pos) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await;
            handler.resume.notify_one();
            ready?;
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_only_reveals_face_neighbors_after_an_opening()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use chunk_data::anti_xray::AntiXraySettings;
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_data::{
            Block,
            packet::clientbound::play::{BLOCK_UPDATE, SECTION_BLOCKS_UPDATE},
        };
        use pumpkin_protocol::java::{client::play::CMultiBlockUpdate, server::play::Status};
        use pumpkin_util::math::vector3::Vector3;
        use pumpkin_world::{
            chunk::palette::BlockPalette, cylindrical_chunk_iterator::Cylindrical,
            world::BlockFlags,
        };

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.anti_xray.store(Arc::new(AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )));
        let (player, peer) = java_sound_recipient(&server, &world, "Miner")?;
        player.set_client_loaded(true);
        player.get_entity().set_pos(Vector3::new(8.5, 3.0, 6.5));
        let client = player.client.java().ok_or("Expected Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let chunk = ChunkData::empty_sync(0, 0);
        let section = (-chunk.section.min_y) as usize / BlockPalette::SIZE;
        chunk.section.block_sections.write().unwrap()[section] =
            BlockPalette::from_fn(|x, y, z| match (x, y, z) {
                (8, 4, 8 | 9) => Block::DIAMOND_ORE.default_state.id,
                (7, 4, 8) => Block::BEDROCK.default_state.id,
                (8, 3 | 4, 6) => Block::AIR.default_state.id,
                _ => Block::STONE.default_state.id,
            });
        let ore = BlockPos::new(8, 4, 8);
        world
            .level
            .loaded_chunks
            .insert(ore.chunk_position(), chunk);
        player
            .watched_section
            .store(Cylindrical::new(ore.chunk_position(), 2u8.try_into()?));
        assert!(world.send_center_chunk(&player).await);

        let stone = ore.north();
        let block_packets = [BLOCK_UPDATE.0, SECTION_BLOCKS_UPDATE.0];
        for (status, position) in [
            (Status::ChangeDestroyDirection, stone),
            (Status::StartedDigging, stone.north()),
            (Status::StartedDigging, ore.west()),
            (Status::StartedDigging, stone),
            (Status::CancelledDigging, stone),
            (Status::StartedDigging, stone),
            (Status::FinishedDigging, stone),
        ] {
            client.handle_player_action(
                &player,
                &SPlayerAction {
                    status: VarInt(status as i32),
                    position,
                    face: 0,
                    sequence: VarInt(0),
                },
                &server,
            );
            world.flush_block_updates();
            assert!(client.try_send_packet(&CKeepAlive::new(1)));
            let packets =
                read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 1).await?;
            assert!(
                !packets.iter().any(|p| block_packets.contains(&p.id)),
                "action {}",
                status as i32
            );
        }

        let air = Block::AIR.default_state.id;
        world.set_block_state(&stone, air, BlockFlags::NOTIFY_ALL);
        world.flush_block_updates();
        assert!(client.try_send_packet(&CKeepAlive::new(2)));
        let packets = read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 2).await?;
        let mut updates = packets.iter().filter(|p| block_packets.contains(&p.id));
        let packet = updates.next().ok_or("Missing opening and ore update")?;
        assert_eq!(packet.id, SECTION_BLOCKS_UPDATE.0);
        assert!(updates.next().is_none());
        let section = CMultiBlockUpdate::read(&mut packet.payload.as_ref(), &CURRENT_MC_VERSION)?;
        assert_eq!(section.updates.len(), 2);
        assert!(section.updates.contains(&(stone, air)));
        assert!(
            section
                .updates
                .contains(&(ore, Block::DIAMOND_ORE.default_state.id))
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_updates_only_the_first_opening_and_last_closure_at_height_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use chunk_data::anti_xray::{AntiXraySettings, BYPASS_PERMISSION};
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_data::{
            Block,
            packet::clientbound::play::{BLOCK_UPDATE, SECTION_BLOCKS_UPDATE},
        };
        use pumpkin_world::{
            chunk::palette::BlockPalette, cylindrical_chunk_iterator::Cylindrical,
            world::BlockFlags,
        };

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.anti_xray.store(Arc::new(AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                use_permission: true,
                max_block_height: 64,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )));
        let ore = BlockPos::new(8, 63, 8);
        let diamond = Block::DIAMOND_ORE.default_state.id;
        let stone = Block::STONE.default_state.id;
        let air = Block::AIR.default_state.id;
        let chunk = ChunkData::empty_sync(0, 0);
        let section = (ore.0.y - chunk.section.min_y) as usize / BlockPalette::SIZE;
        chunk.section.block_sections.write().unwrap()[section..=section + 1]
            .fill(BlockPalette::Homogeneous(stone));
        chunk.section.set_block_absolute_y(8, 63, 8, diamond);
        world
            .level
            .loaded_chunks
            .insert(ore.chunk_position(), chunk);

        let mut viewers = Vec::new();
        for (name, bypass) in [("Miner", false), ("Bypass", true)] {
            let (player, peer) = java_sound_recipient(&server, &world, name)?;
            server.permission_manager.set_permission(
                player.gameprofile.id,
                BYPASS_PERMISSION,
                bypass,
            );
            player
                .watched_section
                .store(Cylindrical::new(ore.chunk_position(), 2u8.try_into()?));
            assert!(world.send_center_chunk(&player).await);
            let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
            let client = player.client.java().ok_or("Expected Java client")?;
            assert!(client.try_send_packet(&CKeepAlive::new(0)));
            read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 0).await?;
            viewers.push((player, decoder, bypass));
        }

        // Only the last step also sends a real change, which must use the viewer's own view.
        let gold = Block::GOLD_ORE.default_state.id;
        let silent = BlockFlags::empty();
        let notify = BlockFlags::NOTIFY_LISTENERS;
        world.set_block_state(&ore.up(), air, silent);
        for (marker, pos, state, flags, protected, raw) in [
            (1, ore.up(), stone, silent, Some(stone), None),
            (2, ore.up(), air, silent, Some(diamond), None),
            (3, ore.east(), air, silent, None, None),
            (4, ore.east(), stone, silent, None, None),
            (5, ore.up(), stone, silent, Some(stone), None),
            (6, ore, gold, notify, Some(stone), Some(gold)),
        ] {
            world.set_block_state(&pos, state, flags);
            world.flush_block_updates();
            for (player, decoder, bypass) in &mut viewers {
                let client = player.client.java().ok_or("Expected Java client")?;
                assert!(client.try_send_packet(&CKeepAlive::new(marker)));
                let packets =
                    read_java_packets_through_marker(decoder, CURRENT_MC_VERSION, marker).await?;
                let mut updates = packets.iter().filter(|p| {
                    [
                        BLOCK_UPDATE.0,
                        SECTION_BLOCKS_UPDATE.0,
                        CChunkData::to_id(CURRENT_MC_VERSION),
                    ]
                    .contains(&p.id)
                });
                let visible = if *bypass { raw } else { protected };
                if let Some(id) = visible {
                    let packet = updates.next().ok_or("Missing ore update")?;
                    assert_eq!(packet.id, BLOCK_UPDATE.0);
                    let mut payload = packet.payload.as_ref();
                    assert_eq!(payload.get_block_pos(&CURRENT_MC_VERSION)?, ore);
                    assert_eq!(payload.get_var_int()?.0, i32::from(id.as_u16()));
                }
                assert!(updates.next().is_none(), "step {marker}, bypass {bypass}");
            }
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_refreshes_held_chunks_only_when_bypass_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use chunk_data::anti_xray::{AntiXraySettings, BYPASS_PERMISSION};
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_data::Block;
        use pumpkin_world::chunk::palette::BlockPalette;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.anti_xray.store(Arc::new(AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                use_permission: true,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )));
        let (player, peer) = java_sound_recipient(&server, &world, "Bypass")?;
        let client = player.client.java().ok_or("Expected Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let pos = player.get_entity().chunk_pos.load();
        let chunk = ChunkData::empty_sync(pos.x, pos.y);
        let section = (-chunk.section.min_y) as usize / BlockPalette::SIZE;
        chunk.section.block_sections.write().unwrap()[section] =
            BlockPalette::Homogeneous(Block::STONE.default_state.id);
        chunk
            .section
            .set_block_absolute_y(8, 4, 5, Block::DIAMOND_ORE.default_state.id);
        let biomes = chunk_data::section_biomes(&chunk, &world.level);
        let mut raw = Vec::new();
        CChunkData::new(&chunk, &biomes, world.dimension.has_skylight)
            .write_packet_data(&mut raw, &CURRENT_MC_VERSION)?;
        world.level.loaded_chunks.insert(pos, chunk);
        assert!(world.send_center_chunk(&player).await);

        for (marker, bypass, expected) in [(1, false, 1), (2, true, 1), (3, true, 0), (4, false, 1)]
        {
            server.permission_manager.set_permission(
                player.gameprofile.id,
                BYPASS_PERMISSION,
                bypass,
            );
            player.tick(&server);
            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            let packets =
                read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker).await?;
            let chunks = packets
                .into_iter()
                .filter(|p| p.id == CChunkData::to_id(CURRENT_MC_VERSION));
            let mut received = 0;
            for chunk in chunks {
                assert_eq!(chunk.payload.as_ref() == raw.as_slice(), bypass);
                received += 1;
            }
            assert_eq!(received, expected);
            player
                .chunk_sender
                .lock()
                .unwrap()
                .on_batch_acknowledged(1.0);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_drops_a_queued_raw_chunk_after_bypass_is_revoked()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use chunk_data::anti_xray::{AntiXraySettings, BYPASS_PERMISSION};
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.anti_xray.store(Arc::new(AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                use_permission: true,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )));
        let (player, peer) = java_sound_recipient(&server, &world, "Bypass")?;
        server
            .permission_manager
            .set_permission(player.gameprofile.id, BYPASS_PERMISSION, true);
        let client = player.client.java().ok_or("Expected Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let center = player.get_entity().chunk_pos.load();
        player
            .watched_section
            .store(Cylindrical::new(center, 2u8.try_into()?));
        world
            .level
            .loaded_chunks
            .insert(center, ChunkData::empty_sync(center.x, center.y));

        let handler = Arc::new(StallChunkBatch {
            stall_at_chunk: 1,
            ..Default::default()
        });
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);
        let deadline = Duration::from_secs(3);
        timeout(deadline, async {
            tokio::join!(
                async {
                    assert!(world.send_center_chunk(&player).await);
                },
                async {
                    handler.entered.notified().await;
                    server.permission_manager.set_permission(
                        player.gameprofile.id,
                        BYPASS_PERMISSION,
                        false,
                    );
                    handler.resume.notify_one();
                }
            )
        })
        .await?;
        assert!(client.try_send_packet(&CKeepAlive::new(1)));
        let packets = read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 1).await?;
        assert!(
            !packets
                .iter()
                .any(|packet| packet.id == CChunkData::to_id(CURRENT_MC_VERSION))
        );
        server.shutdown().await;
        Ok(())
    }

    fn enclosed_campfire(
        world: &World,
        pos: BlockPos,
    ) -> Arc<dyn crate::block::entities::BlockEntity> {
        use crate::block::entities::campfire::CampfireBlockEntity;
        use pumpkin_data::Block;
        use pumpkin_world::chunk::palette::BlockPalette;

        let chunk = ChunkData::empty_sync(0, 0);
        let section = (-chunk.section.min_y) as usize / BlockPalette::SIZE;
        chunk.section.block_sections.write().unwrap()[section] =
            BlockPalette::Homogeneous(Block::STONE.default_state.id);
        chunk.section.set_block_absolute_y(
            pos.0.x as usize,
            pos.0.y,
            pos.0.z as usize,
            Block::CAMPFIRE.default_state.id,
        );
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), chunk);
        let entity = Arc::new(CampfireBlockEntity::new(pos));
        world.add_block_entity(entity.clone());
        entity
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_denied_predictions_match_and_direct_resets_use_the_view()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use chunk_data::anti_xray::{AntiXraySettings, BYPASS_PERMISSION};
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_data::{
            Block,
            packet::clientbound::play::{BLOCK_CHANGED_ACK, BLOCK_ENTITY_DATA, BLOCK_UPDATE},
        };

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let hidden = BlockPos::new(8, 4, 5);
        enclosed_campfire(&world, hidden);
        let stone = hidden.east().east();
        let (player, peer) = java_sound_recipient(&server, &world, "Rollback")?;
        let client = player.client.java().ok_or("Expected Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        world.anti_xray.store(Arc::new(AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                use_permission: true,
                hidden_blocks: vec!["campfire".into()],
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )));
        for (seq, pos) in [(7, hidden), (8, stone)] {
            player.sync_block_state(&world, pos);
            client.update_sequence(seq);
            player.process_inbound_packets();
            let marker = i64::from(seq);
            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            let packets =
                read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker).await?;
            let mut prediction = packets.iter().filter(|p| {
                [BLOCK_UPDATE.0, BLOCK_CHANGED_ACK.0, BLOCK_ENTITY_DATA.0].contains(&p.id)
            });
            let ack = prediction.next().ok_or("Missing prediction ACK")?;
            assert_eq!(ack.id, BLOCK_CHANGED_ACK.0);
            assert_eq!(ack.payload.as_ref().get_var_int()?.0, seq);
            assert!(prediction.next().is_none());
        }
        // A finish sent early must not keep mining through the last face closing.
        let opening = stone.up();
        let silent = pumpkin_world::world::BlockFlags::empty();
        world.set_block_state(&opening, Block::AIR.default_state.id, silent);
        player.start_delayed_destroy(stone);
        world.set_block_state(&opening, Block::STONE.default_state.id, silent);
        player.tick_delayed_destroy();
        assert!(!player.has_delayed_destroy.load(Ordering::Relaxed));
        assert_eq!(
            world.get_block_state_id(&stone),
            Block::STONE.default_state.id
        );

        let campfire = Block::CAMPFIRE.default_state.id;
        for (marker, bypass, expected) in [
            (9, false, Block::STONE.default_state.id),
            (10, true, campfire),
        ] {
            server.permission_manager.set_permission(
                player.gameprofile.id,
                BYPASS_PERMISSION,
                bypass,
            );
            player.reset_block_change(hidden);
            player.send_block_change(hidden, campfire.as_u16());
            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            let packets =
                read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker).await?;
            let mut updates = packets.iter().filter(|p| p.id == BLOCK_UPDATE.0);
            for _ in 0..2 {
                let mut data = updates
                    .next()
                    .ok_or("Missing projected block")?
                    .payload
                    .as_ref();
                assert_eq!(data.get_block_pos(&CURRENT_MC_VERSION)?, hidden);
                assert_eq!(data.get_var_int()?.0, i32::from(expected.as_u16()));
            }
            assert!(updates.next().is_none());
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_checks_block_picks_and_tag_queries_before_revealing_data()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use chunk_data::anti_xray::{AntiXraySettings, BYPASS_PERMISSION};
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_data::{
            Block,
            packet::clientbound::play::{SET_HELD_SLOT, TAG_QUERY},
        };
        use pumpkin_protocol::ser::NetworkReadSliceExt;
        use pumpkin_util::{GameMode, PermissionLvl, math::vector3::Vector3};

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.anti_xray.store(Arc::new(AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                use_permission: true,
                hidden_blocks: vec!["campfire".into()],
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )));
        let campfire = BlockPos::new(8, 4, 5);
        enclosed_campfire(&world, campfire);
        let (player, peer) = java_sound_recipient(&server, &world, "PickBlock")?;
        player.get_entity().set_pos(Vector3::new(8.5, 3.0, 3.5));
        player.gamemode.store(GameMode::Creative);
        player.permission_lvl.store(PermissionLvl::Two);
        let client = player.client.java().ok_or("Expected Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        for (seq, pos, bypass, visible) in [
            (0, campfire.east(), false, false), // the hidden campfire cannot serve as an opening
            (1, campfire.east().east(), false, false),
            (2, campfire, false, false),
            (3, campfire, true, true),
            (4, campfire, false, true),
        ] {
            server.permission_manager.set_permission(
                player.gameprofile.id,
                BYPASS_PERMISSION,
                bypass,
            );
            if seq == 4 {
                world
                    .level
                    .loaded_chunks
                    .get(&campfire.chunk_position())
                    .unwrap()
                    .section
                    .set_block_absolute_y(8, 4, 4, Block::AIR.default_state.id);
            }
            client.handle_pick_item_from_block(
                &player,
                &SPickItemFromBlock {
                    pos,
                    include_data: true,
                },
            );
            client.handle_block_entity_tag_query(
                &player,
                &SBlockEntityTagQuery {
                    transaction_id: VarInt(seq),
                    location: pos,
                },
            );
            let marker = i64::from(seq);
            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            let packets =
                read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker).await?;
            let mut replies = packets.iter().filter(|p| p.id == TAG_QUERY.0);
            let mut response = replies
                .next()
                .ok_or("Missing tag response")?
                .payload
                .as_ref();
            assert!(replies.next().is_none());
            assert_eq!(response.get_var_int()?.0, seq);
            let nbt = response
                .get_compound_nbt(&CURRENT_MC_VERSION)?
                .ok_or("Missing compound")?;
            assert_eq!(!nbt.is_empty(), visible, "query {seq}");
            assert_eq!(
                packets.iter().any(|p| p.id == SET_HELD_SLOT.0),
                visible,
                "pick {seq}"
            );
            let held = player.inventory().held_item();
            if visible {
                assert_eq!(held.item.id, Block::CAMPFIRE.item_id);
            } else {
                assert!(held.is_empty());
            }
        }
        server.shutdown().await;
        Ok(())
    }

    fn protected_campfire(
        world: &World,
        pos: BlockPos,
    ) -> Arc<dyn crate::block::entities::BlockEntity> {
        use chunk_data::anti_xray::AntiXraySettings;
        use pumpkin_config::world::AntiXrayConfig;

        world.anti_xray.store(Arc::new(AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                use_permission: true,
                hidden_blocks: vec!["campfire".into()],
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )));
        enclosed_campfire(world, pos)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_skips_reveals_after_a_permission_hook_moves_an_earlier_viewer()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use crate::plugin::player::player_permission_check::PlayerPermissionCheckEvent;
        use chunk_data::anti_xray::BYPASS_PERMISSION;
        use pumpkin_data::{
            Block,
            packet::clientbound::play::{BLOCK_ENTITY_DATA, BLOCK_UPDATE},
        };
        use pumpkin_world::{cylindrical_chunk_iterator::Cylindrical, world::BlockFlags};
        use std::sync::OnceLock;

        struct MoveFirstViewer(OnceLock<Arc<Player>>, Arc<World>);
        impl EventRwHandler<PlayerPermissionCheckEvent> for MoveFirstViewer {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PlayerPermissionCheckEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.permission == BYPASS_PERMISSION {
                        event.result = false;
                        let first = self.0.get_or_init(|| event.player.clone());
                        if !Arc::ptr_eq(first, &event.player) {
                            first.get_entity().set_world(self.1.clone());
                        }
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let other_folder = tempfile::tempdir()?;
        let other = test_support::world(&other_folder);
        let pos = BlockPos::new(8, 4, 5);
        protected_campfire(&world, pos);
        let mut viewers = Vec::new();
        for name in ["ViewerA", "ViewerB"] {
            let (player, peer) = java_sound_recipient(&server, &world, name)?;
            player
                .watched_section
                .store(Cylindrical::new(pos.chunk_position(), 2u8.try_into()?));
            player
                .chunk_sender
                .lock()
                .map_err(|_| "sender")?
                .mark_sent_out_of_band(pos.chunk_position());
            viewers.push((player, peer));
        }
        server.plugin_manager.register_blocking(
            Arc::new(MoveFirstViewer(OnceLock::new(), other)),
            EventPriority::Normal,
            None,
        );
        world.set_block_state(
            &pos.up(),
            Block::AIR.default_state.id,
            BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        world.flush_block_updates();
        assert!(!Arc::ptr_eq(&viewers[0].0.world(), &viewers[1].0.world()));
        for (player, peer) in viewers {
            let client = player.client.java().ok_or("Missing Java client")?;
            let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
            assert!(client.try_send_packet(&CKeepAlive::new(1)));
            let packets =
                test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 1)
                    .await?;
            let expected = usize::from(Arc::ptr_eq(&player.world(), &world));
            for id in [BLOCK_UPDATE.0, BLOCK_ENTITY_DATA.0] {
                assert_eq!(packets.iter().filter(|p| p.id == id).count(), expected);
            }
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_permission_listener_can_remove_a_reloading_block_entity()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use crate::plugin::player::player_permission_check::PlayerPermissionCheckEvent;
        use chunk_data::anti_xray::BYPASS_PERMISSION;
        use pumpkin_data::packet::clientbound::play::BLOCK_ENTITY_DATA;
        use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;

        struct RemoveOnBypass(BlockPos);
        impl EventRwHandler<PlayerPermissionCheckEvent> for RemoveOnBypass {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PlayerPermissionCheckEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.permission == BYPASS_PERMISSION {
                        event.player.world().remove_block_entity(&self.0);
                        event.result = true;
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 4, 5);
        protected_campfire(&world, pos);
        let (player, peer) = java_sound_recipient(&server, &world, "Remove")?;
        player
            .watched_section
            .store(Cylindrical::new(pos.chunk_position(), 2u8.try_into()?));
        server.plugin_manager.register_blocking(
            Arc::new(RemoveOnBypass(pos)),
            EventPriority::Normal,
            None,
        );

        world.load_block_entity_nbt(pos, &pumpkin_nbt::compound::NbtCompound::new());
        assert!(world.get_live_block_entity(&pos).is_none());
        // A stale pending copy would resurrect the entity on the next lookup.
        assert!(world.get_block_entity(&pos).is_none());
        let client = player.client.java().ok_or("Expected Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        assert!(client.try_send_packet(&CKeepAlive::new(1)));
        let packets = read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 1).await?;
        assert!(
            !packets
                .iter()
                .any(|packet| packet.id == BLOCK_ENTITY_DATA.0)
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_filters_hidden_block_entity_updates_by_view()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use chunk_data::anti_xray::BYPASS_PERMISSION;
        use pumpkin_data::{Block, packet::clientbound::play::BLOCK_ENTITY_DATA};
        use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 4, 5);
        let entity = protected_campfire(&world, pos);

        let (player, peer) = java_sound_recipient(&server, &world, "Campfire")?;
        player
            .watched_section
            .store(Cylindrical::new(pos.chunk_position(), 2u8.try_into()?));
        let client = player.client.java().ok_or("Expected Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        for (marker, bypass, exposed, expected) in [
            (1, false, false, false),
            (2, true, false, true),
            (3, false, true, true),
            (4, false, true, false), // old entity after the block was replaced
        ] {
            server.permission_manager.set_permission(
                player.gameprofile.id,
                BYPASS_PERMISSION,
                bypass,
            );
            if exposed {
                world
                    .level
                    .loaded_chunks
                    .get(&pos.chunk_position())
                    .unwrap()
                    .section
                    .set_block_absolute_y(8, 5, 5, Block::AIR.default_state.id);
            }
            if marker == 4 {
                world
                    .level
                    .loaded_chunks
                    .get(&pos.chunk_position())
                    .unwrap()
                    .section
                    .set_block_absolute_y(8, 4, 5, Block::STONE.default_state.id);
            }
            world.update_block_entity(&entity);
            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            let packets =
                read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker).await?;
            assert_eq!(
                packets.iter().any(|p| p.id == BLOCK_ENTITY_DATA.0),
                expected
            );
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_rechecks_prediction_repairs_at_ack() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::entity::ai::test_support::{self, read_java_packets_through_marker};
        use chunk_data::anti_xray::{AntiXraySettings, BYPASS_PERMISSION};
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_data::packet::clientbound::play::{
            BLOCK_CHANGED_ACK, BLOCK_ENTITY_DATA, BLOCK_UPDATE,
        };

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 4, 5);
        enclosed_campfire(&world, pos);
        let (player, peer) = java_sound_recipient(&server, &world, "Prediction")?;
        let client = player.client.java().ok_or("Expected Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let other_folder = tempfile::tempdir()?;
        let other = test_support::world(&other_folder);
        enclosed_campfire(&other, pos);
        let normal = [BLOCK_UPDATE.0, BLOCK_CHANGED_ACK.0, BLOCK_ENTITY_DATA.0];
        for (seq, bypass, expected) in [
            (1, false, &normal[..]),   // disabled
            (2, false, &normal[1..2]), // hidden
            (
                3,
                true,
                &[
                    BLOCK_UPDATE.0,
                    BLOCK_UPDATE.0,
                    BLOCK_CHANGED_ACK.0,
                    BLOCK_ENTITY_DATA.0,
                ][..],
            ),
            (4, true, &normal[..2]), // bypass revoked before ACK
            (5, true, &normal[..2]), // changed state with the same block entity type
            (6, true, &normal[..2]), // same coordinates in another world
        ] {
            if seq == 2 {
                world.anti_xray.store(Arc::new(AntiXraySettings::new(
                    AntiXrayConfig {
                        enabled: true,
                        use_permission: true,
                        update_radius: 0,
                        hidden_blocks: vec!["campfire".into()],
                        ..Default::default()
                    },
                    &Dimension::OVERWORLD,
                )));
            }
            server.permission_manager.set_permission(
                player.gameprofile.id,
                BYPASS_PERMISSION,
                bypass,
            );
            if seq == 3 {
                player.sync_block_state(&world, pos);
            }
            player.sync_block_state(&world, pos);
            client.update_sequence(seq);
            if seq == 4 {
                server.permission_manager.set_permission(
                    player.gameprofile.id,
                    BYPASS_PERMISSION,
                    false,
                );
            } else if seq == 5 {
                world
                    .level
                    .loaded_chunks
                    .get(&pos.chunk_position())
                    .unwrap()
                    .section
                    .set_block_absolute_y(
                        8,
                        4,
                        5,
                        pumpkin_data::Block::SOUL_CAMPFIRE.default_state.id,
                    );
            } else if seq == 6 {
                player.get_entity().set_world(other.clone());
            }
            player.process_inbound_packets();
            let marker = i64::from(seq);
            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            let packets =
                read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker).await?;
            let ids = packets
                .iter()
                .map(|p| p.id)
                .filter(|id| normal.contains(id))
                .collect::<Vec<_>>();
            assert_eq!(ids, expected, "prediction {seq}");
        }
        server.shutdown().await;
        Ok(())
    }

    fn exposed_sign(world: &World, pos: BlockPos, text: &str) -> Arc<SignBlockEntity> {
        use pumpkin_data::Block;
        use pumpkin_world::chunk::palette::BlockPalette;

        let chunk_pos = pos.chunk_position();
        let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
        let section = (-chunk.section.min_y) as usize / BlockPalette::SIZE;
        chunk.section.block_sections.write().unwrap()[section] =
            BlockPalette::Homogeneous(Block::STONE.default_state.id);
        let relative = pos.chunk_relative_position();
        chunk.section.set_block_absolute_y(
            relative.x as usize,
            pos.0.y,
            relative.z as usize,
            Block::OAK_SIGN.default_state.id,
        );
        chunk.section.set_block_absolute_y(
            relative.x as usize,
            pos.0.y + 1,
            relative.z as usize,
            Block::AIR.default_state.id,
        );
        world.level.loaded_chunks.insert(chunk_pos, chunk);
        let sign = Arc::new(SignBlockEntity::new(
            pos,
            true,
            [Box::from(text), Box::from(""), Box::from(""), Box::from("")],
        ));
        world.add_block_entity(sign.clone());
        sign
    }

    fn refresh_sign_on_bypass(server: &Arc<Server>, sign: Arc<SignBlockEntity>) {
        use crate::plugin::player::player_permission_check::PlayerPermissionCheckEvent;
        use chunk_data::anti_xray::BYPASS_PERMISSION;

        struct RefreshSignOnBypass {
            sign: Arc<SignBlockEntity>,
            done: AtomicBool,
        }
        impl EventRwHandler<PlayerPermissionCheckEvent> for RefreshSignOnBypass {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PlayerPermissionCheckEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.permission == BYPASS_PERMISSION
                        && !self.done.swap(true, Ordering::AcqRel)
                    {
                        self.sign
                            .front_text
                            .set_message(0, Box::from("FRESH_SIGN"), None);
                        let entity: Arc<dyn crate::block::entities::BlockEntity> =
                            self.sign.clone();
                        event.player.world().update_block_entity(&entity);
                    }
                })
            }
        }
        server.plugin_manager.register_blocking(
            Arc::new(RefreshSignOnBypass {
                sign,
                done: AtomicBool::new(false),
            }),
            EventPriority::Normal,
            None,
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_resync_samples_block_entity_after_permission_hook()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use chunk_data::anti_xray::AntiXraySettings;
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_data::packet::clientbound::play::{BLOCK_CHANGED_ACK, BLOCK_ENTITY_DATA};
        use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.anti_xray.store(Arc::new(AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                use_permission: true,
                update_radius: 0,
                hidden_blocks: vec!["campfire".into()],
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )));

        let pos = BlockPos::new(8, 4, 5);
        let sign = exposed_sign(&world, pos, "STALE_SIGN");
        let (player, peer) = java_sound_recipient(&server, &world, "ResyncSign")?;
        player
            .watched_section
            .store(Cylindrical::new(pos.chunk_position(), 2u8.try_into()?));
        refresh_sign_on_bypass(&server, sign);
        let client = player.client.java().ok_or("Expected Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        player.sync_block_state(&world, pos);
        client.update_sequence(1);
        player.process_inbound_packets();
        assert!(client.try_send_packet(&CKeepAlive::new(2)));
        let packets = read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 2).await?;

        let ack = packets
            .iter()
            .position(|packet| packet.id == BLOCK_CHANGED_ACK.0)
            .ok_or("missing block-change ACK")?;
        let block_entity_packets: Vec<_> = packets
            .iter()
            .filter(|packet| packet.id == BLOCK_ENTITY_DATA.0)
            .collect();
        assert!(
            !block_entity_packets.is_empty(),
            "missing block entity resync"
        );
        assert!(
            packets
                .iter()
                .enumerate()
                .filter(|(_, packet)| packet.id == BLOCK_ENTITY_DATA.0)
                .all(|(index, _)| index > ack),
            "block entity data must follow the ACK"
        );
        assert!(
            block_entity_packets.iter().all(|packet| !packet
                .payload
                .windows(10)
                .any(|bytes| bytes == b"STALE_SIGN")),
            "resync sent stale sign text"
        );
        assert!(
            block_entity_packets.iter().any(|packet| packet
                .payload
                .windows(10)
                .any(|bytes| bytes == b"FRESH_SIGN")),
            "resync did not include the updated text"
        );

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_replays_current_exposed_blocks_after_the_center_packet()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use chunk_data::anti_xray::AntiXraySettings;
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_data::{
            Block,
            packet::clientbound::play::{BLOCK_UPDATE, SECTION_BLOCKS_UPDATE},
        };
        use pumpkin_world::{
            chunk::palette::BlockPalette, cylindrical_chunk_iterator::Cylindrical,
        };

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.anti_xray.store(Arc::new(AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )));
        let (player, peer) = java_sound_recipient(&server, &world, "Reveal")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let client = player.client.java().ok_or("Expected Java client")?;
        let center = player.get_entity().chunk_pos.load();
        player
            .watched_section
            .store(Cylindrical::new(center, 2u8.try_into()?));
        let chunk = ChunkData::empty_sync(center.x, center.y);
        let neighbor = ChunkData::empty_sync(center.x + 1, center.y);
        for data in [&chunk, &neighbor] {
            let section = (-data.section.min_y) as usize / BlockPalette::SIZE;
            data.section.block_sections.write().unwrap()[section] =
                BlockPalette::Homogeneous(Block::STONE.default_state.id);
            world
                .level
                .loaded_chunks
                .insert(Vector2::new(data.x, data.z), data.clone());
        }
        let ore = BlockPos::new(center.x * 16 + 15, 4, center.y * 16 + 8);
        for y in [4, 5] {
            chunk
                .section
                .set_block_absolute_y(15, y, 8, Block::DIAMOND_ORE.default_state.id);
        }
        let handler = Arc::new(StallChunkBatch {
            stall_at_start: true,
            ..Default::default()
        });
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);
        let (sent, ()) = timeout(Duration::from_secs(3), async {
            tokio::join!(world.send_center_chunk(&player), async {
                // Both loaded faces have been sampled, but the chunk isn't in the FIFO yet.
                handler.entered.notified().await;
                for opening in [ore.east(), ore.east().up()] {
                    world.set_block_state(
                        &opening,
                        Block::AIR.default_state.id,
                        pumpkin_world::world::BlockFlags::empty(),
                    );
                }
                world.flush_block_updates();
                // The second ore still exists, but the opening closed before delivery.
                neighbor
                    .section
                    .set_block_absolute_y(0, 5, 8, Block::STONE.default_state.id);
                handler.resume.notify_one();
            })
        })
        .await?;
        assert!(sent);
        player.tick(&server);
        assert!(client.try_send_packet(&CKeepAlive::new(1)));
        let packets = read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 1).await?;
        let chunk_id = CChunkData::to_id(CURRENT_MC_VERSION);
        let updates: Vec<_> = packets
            .iter()
            .filter(|p| [chunk_id, BLOCK_UPDATE.0, SECTION_BLOCKS_UPDATE.0].contains(&p.id))
            .collect();
        assert_eq!(
            updates.iter().map(|p| p.id).collect::<Vec<_>>(),
            [chunk_id, BLOCK_UPDATE.0]
        );
        let mut update = updates[1].payload.as_ref();
        assert_eq!(update.get_block_pos(&CURRENT_MC_VERSION)?, ore);
        assert_eq!(
            update.get_var_int()?.0,
            i32::from(Block::DIAMOND_ORE.default_state.id.as_u16())
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anti_xray_layer_sends_the_center_once_across_ticks_and_late_loads()
    -> Result<(), Box<dyn std::error::Error>> {
        use chunk_data::anti_xray::AntiXraySettings;
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.anti_xray.store(Arc::new(AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                engine_mode: AntiXrayConfig::OBFUSCATE_LAYER,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )));
        let (player, mut peer) = java_sound_recipient(&server, &world, "LayerCenter")?;
        let center = player.get_entity().chunk_pos.load();
        player
            .watched_section
            .store(Cylindrical::new(center, 2u8.try_into()?));
        let chunk = ChunkData::empty_sync(center.x, center.y);
        world.level.loaded_chunks.insert(center, chunk.clone());
        player.chunk_sender.lock().unwrap().enqueue_chunk(center);
        let handler = Arc::new(StallChunkBatch {
            stall_at_chunk: 1,
            ..Default::default()
        });
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);

        let (sent, ()) = timeout(Duration::from_secs(3), async {
            tokio::join!(world.send_center_chunk(&player), async {
                handler.entered.notified().await;
                player.tick(&server);
                handler.resume.notify_one();
            })
        })
        .await?;
        assert!(sent);
        wait_for_java_packets(&player, &mut peer).await?;
        assert_eq!(handler.chunks.load(Ordering::Relaxed), 1);

        // Even a center with no provisional edges can get a delayed publication.
        world.level.chunk_listener.process_new_chunk(center, &chunk);
        player.tick(&server);
        wait_for_java_packets(&player, &mut peer).await?;
        assert_eq!(handler.chunks.load(Ordering::Relaxed), 1);

        let replacement = ChunkData::empty_sync(center.x, center.y);
        world
            .level
            .loaded_chunks
            .insert(center, replacement.clone());
        world
            .level
            .chunk_listener
            .process_new_chunk(center, &replacement);
        player.tick(&server);
        wait_for_java_packets(&player, &mut peer).await?;
        assert_eq!(handler.chunks.load(Ordering::Relaxed), 2);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn legacy_center_chunk_is_held_only_after_the_writer_sends_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, mut peer) = java_sound_recipient(&server, &world, "CenterChunkTest")?;
        let center = player.get_entity().chunk_pos.load();
        world
            .level
            .loaded_chunks
            .insert(center, ChunkData::empty_sync(center.x, center.y));
        player.chunk_sender.lock().unwrap().enqueue_chunk(center);

        let client = player.client.java().ok_or("Expected Java client")?;
        client.version.store(JavaMinecraftVersion::V_1_20);
        let handler = Arc::new(CenterChunkHandler {
            entered: Notify::new(),
            resume: Notify::new(),
            cancel_chunk: AtomicBool::new(true),
        });
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);

        let deadline = Duration::from_secs(3);
        assert!(client.try_send_packet(&CKeepAlive::new(BLOCKING_KEEP_ALIVE_ID)));
        timeout(deadline, handler.entered.notified()).await?;
        timeout(deadline, world.send_center_chunk(&player)).await?;
        assert!(!player.chunk_sender.lock().unwrap().is_chunk_sent(&center));

        handler.resume.notify_one();
        wait_for_java_packets(&player, &mut peer).await?;
        assert!(
            client
                .try_enqueue_raw_packet_direct(KEEP_ALIVE.0, &BLOCKING_KEEP_ALIVE_ID.to_be_bytes())
        );
        let mut decoder = TCPNetworkDecoder::new(&mut peer);
        let packet = timeout(deadline, decoder.get_raw_packet()).await??;
        assert_eq!(packet.id, KEEP_ALIVE.0);
        assert_eq!(
            packet.payload.as_ref(),
            BLOCKING_KEEP_ALIVE_ID.to_be_bytes()
        );

        timeout(deadline, world.send_center_chunk(&player)).await?;
        assert!(!player.chunk_sender.lock().unwrap().is_chunk_sent(&center));

        handler.cancel_chunk.store(false, Ordering::Relaxed);
        timeout(deadline, world.send_center_chunk(&player)).await?;
        assert!(player.chunk_sender.lock().unwrap().is_chunk_sent(&center));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn center_chunk_deferred_by_a_running_handler_skips_chunk_send()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, mut peer) = java_sound_recipient(&server, &world, "DeferredCenter")?;
        let center = player.get_entity().chunk_pos.load();
        world
            .level
            .loaded_chunks
            .insert(center, ChunkData::empty_sync(center.x, center.y));
        player.chunk_sender.lock().unwrap().enqueue_chunk(center);

        let client = player.client.java().ok_or("Expected Java client")?;
        let blocker = Arc::new(CenterChunkHandler {
            entered: Notify::new(),
            resume: Notify::new(),
            cancel_chunk: AtomicBool::new(false),
        });
        let chunk_sends = Arc::new(CountChunkSend::default());
        server
            .plugin_manager
            .register_blocking(blocker.clone(), EventPriority::Normal, None);
        server
            .plugin_manager
            .register_blocking(chunk_sends.clone(), EventPriority::Normal, None);

        let deadline = Duration::from_secs(3);
        assert!(client.try_send_packet(&CKeepAlive::new(BLOCKING_KEEP_ALIVE_ID)));
        timeout(deadline, blocker.entered.notified()).await?;
        timeout(deadline, world.send_center_chunk(&player)).await?;
        assert!(!player.chunk_sender.lock().unwrap().is_chunk_sent(&center));
        // The chunk stays pending, so the batch path fires `ChunkSend` for it later.
        assert_eq!(chunk_sends.0.load(Ordering::Relaxed), 0);

        blocker.resume.notify_one();
        wait_for_java_packets(&player, &mut peer).await?;
        player.tick(&server);
        wait_for_java_packets(&player, &mut peer).await?;
        assert_eq!(chunk_sends.0.load(Ordering::Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }
}
