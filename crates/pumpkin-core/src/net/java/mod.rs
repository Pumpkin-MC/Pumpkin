use pumpkin_protocol::java::client::play::{CChunkBatchEnd, CChunkBatchStart, CPlayDisconnect};
use pumpkin_world::level::SyncChunk;
use std::net::SocketAddr;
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
use pumpkin_protocol::packet::JavaPacket;
use pumpkin_protocol::{
    ClientPacket, ConnectionState, PacketDecodeError, RawPacket, ServerPacket,
    codec::var_int::VarInt,
    java::{
        client::{config::CConfigDisconnect, login::CLoginDisconnect},
        packet_decoder::TCPNetworkDecoder,
        packet_encoder::TCPNetworkEncoder,
    },
    ser::{NetworkReadExt, NetworkWriteExt, WritingError},
};
use pumpkin_util::math::vector2::Vector2;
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
use tracing::{debug, error, warn};

/// The client-to-server half of a Java connection: a TCP socket, or an in-memory pipe when the
/// server is embedded in a client.
pub type JavaReadHalf = Box<dyn AsyncRead + Send + Sync + Unpin>;
/// The server-to-client half of a Java connection.
pub type JavaWriteHalf = Box<dyn AsyncWrite + Send + Sync + Unpin>;

pub mod chunk_data;
pub mod handshake;
pub mod login;
mod outgoing;
pub mod pending;
pub mod play;
pub mod recipe_helper;
pub mod status;
pub mod versions;

pub use chunk_data::{CChunkData, ChunkLightExt};
use outgoing::{DISCONNECT_FLUSH_TIMEOUT, OutgoingPacket, run_outgoing_packet_writer};
pub use versions::JavaVersions;

use arc_swap::ArcSwap;
use pending::PendingConnection;

use crate::entity::player::Player;
use crate::net::chunk_sender::{ChunkSendOutcome, DeliveryFailure};
use crate::net::{
    ClientPlatform, GameProfile, MAX_PENDING_BYTES, PacketRateLimiter, PlayerConfig,
    decrement_pending_bytes,
};
use crate::plugin::PluginManager;
use crate::plugin::api::events::world::chunk_send::ChunkSend;
use crate::plugin::player::player_custom_payload::PlayerCustomPayloadEvent;
use crate::plugin::server::packet::{PacketReceivedEvent, PacketSentEvent};
use crate::{error::PumpkinError, server::Server};

/// Packet id followed by its payload, as the outgoing writer expects it.
pub(super) fn frame_packet(packet_id: i32, payload: &[u8]) -> Option<Bytes> {
    let mut framed = Vec::with_capacity(5 + payload.len());
    framed.write_var_int(&VarInt(packet_id)).ok()?;
    framed.extend_from_slice(payload);
    Some(framed.into())
}

#[repr(C)]
pub struct JavaClient {
    pub id: u64,
    /// The protocol the client speaks. Play packets are always encoded/decoded as
    /// `CURRENT_MC_VERSION`. Older clients only get in with the `pumpkin-java-multiversion`
    /// plugin, which converts at `PacketReceivedEvent` / `PacketSentEvent`.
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
    pub pending_block_entity_resync: std::sync::Mutex<Vec<pumpkin_util::math::position::BlockPos>>,
    /// Packet rate limiter for incoming client packets.
    pub packet_limiter: PacketRateLimiter,
    /// ID of the last vehicle ridden by this player.
    pub last_vehicle_id: AtomicCell<Option<i32>>,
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
    /// Packets waiting for `PacketSentEvent`, see `translation_queue`.
    translations: std::sync::OnceLock<UnboundedSender<PendingTranslation>>,
    /// Packets in `translations` that the writer has not got yet. While there are any, later
    /// packets go through the queue as well to keep the send order.
    queued_translations: AtomicUsize,
    /// Asked on every send whether a plugin listens, without touching the shared
    /// player, world and server refcounts.
    plugin_manager: Option<Arc<PluginManager>>,
}

/// Builds the outgoing packet that completes `done` once written.
type MakeOutgoing = fn(Bytes, oneshot::Sender<()>) -> OutgoingPacket;

/// A packet on its way through `PacketSentEvent`.
struct PendingTranslation {
    data: Bytes,
    /// Held in `pending_bytes` until the translated packet takes its place.
    reserved: usize,
    completion: Option<(MakeOutgoing, oneshot::Sender<()>)>,
    /// `false`: queued only to keep the send order, goes out unchanged.
    fire: bool,
}

impl JavaClient {
    #[must_use]
    pub fn from_pending(
        pending: PendingConnection,
        gameprofile: GameProfile,
        config: PlayerConfig,
    ) -> Self {
        let (send, recv) = tokio::sync::mpsc::unbounded_channel();
        let plugin_manager = pending.plugin_manager();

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
            client_is_floating: AtomicBool::new(false),
            above_ground_tick_count: AtomicI32::new(0),
            client_vehicle_is_floating: AtomicBool::new(false),
            above_ground_vehicle_tick_count: AtomicI32::new(0),
            suspend_flushing: Arc::new(AtomicBool::new(false)),
            translations: std::sync::OnceLock::new(),
            queued_translations: AtomicUsize::new(0),
            plugin_manager,
        }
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

    /// Queues the chunks and reports which were sent and why the others were not.
    pub async fn send_chunks(&self, chunks: &[SyncChunk]) -> ChunkSendOutcome {
        let mut outcome = ChunkSendOutcome::default();
        let player = self.player.load_full();
        let Some(player) = player.as_ref() else {
            return outcome;
        };
        let Some(server) = player.world().server.upgrade() else {
            return outcome;
        };

        let valid_chunks = ChunkSend::filter(&server, &player.world(), chunks).await;
        outcome.record_cancelled(chunks, &valid_chunks);
        if valid_chunks.is_empty() {
            return outcome;
        }
        let valid_positions: Vec<_> = valid_chunks
            .iter()
            .map(|chunk| Vector2::new(chunk.x, chunk.z))
            .collect();

        let (tx, rx) = oneshot::channel();
        server.compute_pool.spawn(move || {
            let mut serialized = Vec::with_capacity(valid_chunks.len());
            for chunk in valid_chunks {
                let pos = Vector2::new(chunk.x, chunk.z);
                let mut buf = Vec::with_capacity(32 * 1024);
                if let Err(err) = buf.write_var_int(&VarInt(CChunkData::PACKET_ID)) {
                    error!("Failed to write chunk data id: {err:?}");
                    serialized.push((pos, None));
                    continue;
                }
                if let Err(err) = CChunkData(&chunk).write_packet_data(&mut buf) {
                    error!("Failed to write chunk data: {err:?}");
                    serialized.push((pos, None));
                    continue;
                }
                serialized.push((pos, Some(Bytes::from(buf))));
            }
            let _ = tx.send(serialized);
        });

        let Ok(serialized) = rx.await else {
            // Encoding task died -> counts as an encode failure for every chunk
            outcome.failed.extend(
                valid_positions
                    .into_iter()
                    .map(|pos| (pos, DeliveryFailure::Unencodable)),
            );
            return outcome;
        };
        if serialized.iter().all(|(_, data)| data.is_none()) {
            outcome.failed.extend(
                serialized
                    .into_iter()
                    .map(|(pos, _)| (pos, DeliveryFailure::Unencodable)),
            );
            return outcome;
        }

        self.send_packet(&CChunkBatchStart).await;

        // One FIFO per connection: batch start/data/end stay in enqueue order.
        for (pos, chunk_data) in serialized {
            let Some(chunk_data) = chunk_data else {
                outcome.failed.push((pos, DeliveryFailure::Unencodable));
                continue;
            };
            if self.send_packet_now_data(chunk_data).await {
                outcome.sent.push(pos);
            } else {
                outcome.failed.push((pos, DeliveryFailure::Deferred));
            }
        }

        // Count only queued chunks -> a `PacketSentEvent` cancel drops one without closing.
        self.send_packet(&CChunkBatchEnd::new(outcome.sent.len() as u16))
            .await;
        outcome
    }

    pub async fn enqueue_packet(&self, packet_data: Bytes) {
        self.enqueue_packet_data(packet_data).await;
    }

    #[allow(clippy::unused_async)]
    pub async fn enqueue_packet_data(&self, packet_data: Bytes) {
        self.try_enqueue_packet_data(packet_data);
    }

    /// Outbound choke point of all enqueue/send paths, after `translate_outgoing`.
    /// `None` when the packet must be dropped.
    fn reserve_pending_bytes(&self, packet_data: Bytes) -> Option<(Bytes, usize)> {
        if self.close_token.is_cancelled() {
            return None;
        }
        let packet_len = self.reserve_bytes(packet_data.len())?;
        Some((packet_data, packet_len))
    }

    /// Adds `packet_len` to the pending bytes. `None` (and the connection closed) on overflow.
    fn reserve_bytes(&self, packet_len: usize) -> Option<usize> {
        // Reserve first, release again if it does not fit.
        let prev_bytes = self.pending_bytes.fetch_add(packet_len, Ordering::AcqRel);
        let new_bytes = prev_bytes.saturating_add(packet_len);

        if new_bytes > MAX_PENDING_BYTES {
            decrement_pending_bytes(&self.pending_bytes, packet_len);
            if !self.close_token.is_cancelled() {
                warn!(
                    "Client {} outbound packet buffer overflow ({} bytes > {} bytes). Closing connection.",
                    self.id, new_bytes, MAX_PENDING_BYTES
                );
                self.close();
            }
            return None;
        }
        Some(packet_len)
    }

    /// Whether `PacketSentEvent` fires for a packet: always below `CURRENT_MC_VERSION`
    /// (the plugin rewrites it), on `CURRENT_MC_VERSION` as an observation in play when
    /// `observe` is set. `observe` is `false` for packets a plugin injected itself.
    fn fires_packet_sent(&self, observe: bool) -> bool {
        self.version.load() != CURRENT_MC_VERSION
            || (observe && matches!(self.connection_state.load(), ConnectionState::Play))
    }

    /// Player and server when packets to this client go through `PacketSentEvent`
    /// and a plugin listens.
    fn translation_target(&self, observe: bool) -> Option<(Arc<Player>, Arc<Server>)> {
        if self.close_token.is_cancelled()
            || !self.fires_packet_sent(observe)
            || !self
                .plugin_manager
                .as_ref()
                .is_some_and(|manager| manager.has_handlers::<PacketSentEvent>())
        {
            return None;
        }
        let player = Option::clone(&self.player.load())?;
        let server = player.world().server.upgrade()?;
        Some((player, server))
    }

    /// Per-connection FIFO that fires `PacketSentEvent` off the sender's thread.
    fn translation_queue(&self, observe: bool) -> Option<&UnboundedSender<PendingTranslation>> {
        if let Some(queue) = self.translations.get() {
            return Some(queue);
        }
        let (player, server) = self.translation_target(observe)?;
        let mut receiver = None;
        let queue = self.translations.get_or_init(|| {
            let (send, recv) = tokio::sync::mpsc::unbounded_channel();
            receiver = Some(recv);
            send
        });
        if let Some(receiver) = receiver {
            self.tasks.spawn_on(
                run_translations(
                    Arc::downgrade(&player),
                    server,
                    receiver,
                    self.close_token.clone(),
                ),
                &self.rt_handle,
            );
        }
        Some(queue)
    }

    /// The translation queue when `PacketSentEvent` can't fire on the sender's thread: inside
    /// a plugin call it would wait on the caller's own plugin chain, and packets still queued
    /// there must go out first.
    fn deferral_queue(&self, observe: bool) -> Option<&UnboundedSender<PendingTranslation>> {
        if self.queued_translations.load(Ordering::Acquire) == 0 && !self.in_plugin_call() {
            return None;
        }
        self.translation_queue(observe)
    }

    /// Fires `PacketSentEvent` on the sender's thread. The packet is `None` when cancelled.
    fn translate_outgoing(&self, packet_data: Bytes, observe: bool) -> (Option<Bytes>, Vec<Bytes>) {
        let Some((player, server)) = self.translation_target(observe) else {
            return (Some(packet_data), Vec::new());
        };
        let Some(event) = packet_sent_event(&player, &packet_data) else {
            return (Some(packet_data), Vec::new());
        };
        let event = server.plugin_manager.fire_blocking(&server, event);
        packet_sent_result(
            &event,
            packet_data,
            self.version.load() == CURRENT_MC_VERSION,
        )
    }

    /// Fires `PacketSentEvent` on the sender's thread and queues the result.
    /// `false` when the packet was dropped instead (cancelled, closed, buffer full).
    fn enqueue_now(&self, packet_data: Bytes, observe: bool) -> bool {
        let (packet, extra) = self.translate_outgoing(packet_data, observe);
        let queued = packet.is_some_and(|packet| self.enqueue_translated(packet));
        for packet in extra {
            self.enqueue_translated(packet);
        }
        queued
    }

    /// Counts the untranslated packet against `MAX_PENDING_BYTES` while it waits.
    fn defer_translation(
        &self,
        queue: &UnboundedSender<PendingTranslation>,
        data: Bytes,
        completion: Option<(MakeOutgoing, oneshot::Sender<()>)>,
        observe: bool,
    ) -> bool {
        let Some((data, reserved)) = self.reserve_pending_bytes(data) else {
            return false;
        };
        let pending = PendingTranslation {
            data,
            reserved,
            completion,
            fire: self.fires_packet_sent(observe),
        };
        self.send_deferred(queue, pending)
    }

    fn send_deferred(
        &self,
        queue: &UnboundedSender<PendingTranslation>,
        pending: PendingTranslation,
    ) -> bool {
        let reserved = pending.reserved;
        self.queued_translations.fetch_add(1, Ordering::AcqRel);
        if queue.send(pending).is_err() {
            self.queued_translations.fetch_sub(1, Ordering::AcqRel);
            decrement_pending_bytes(&self.pending_bytes, reserved);
            return false;
        }
        true
    }

    /// Queues a translation result: the packet (`None` when cancelled), then the extras.
    fn queue_translated(
        &self,
        packet: Option<Bytes>,
        extra: Vec<Bytes>,
        completion: Option<(MakeOutgoing, oneshot::Sender<()>)>,
    ) {
        match (
            packet.and_then(|p| self.reserve_pending_bytes(p)),
            completion,
        ) {
            (Some((packet, len)), Some((make, done))) => {
                self.queue_outgoing(make(packet, done), len);
            }
            (Some((packet, len)), None) => {
                self.queue_outgoing(OutgoingPacket::normal(packet), len);
            }
            // Nothing to wait for.
            (None, Some((_, done))) => {
                let _ = done.send(());
            }
            (None, None) => {}
        }
        for packet in extra {
            self.enqueue_translated(packet);
        }
    }

    /// Whether the caller runs inside a plugin call. Waiting for a translation
    /// there would wait for the caller's own plugin chain to end.
    fn in_plugin_call(&self) -> bool {
        self.plugin_manager
            .as_ref()
            .is_some_and(|manager| manager.in_plugin_call())
    }

    /// Translated clients: the disconnect goes through the translation queue and the
    /// connection closes once it is flushed. The caller does not wait.
    fn kick_deferred(
        &self,
        queue: &UnboundedSender<PendingTranslation>,
        data: Option<Bytes>,
        observe: bool,
    ) {
        let (done, flushed) = oneshot::channel();
        let queued = data.is_some_and(|data| {
            self.defer_translation(queue, data, Some((OutgoingPacket::flushed, done)), observe)
        });
        if !queued {
            self.close();
            return;
        }
        let close = self.close_token.clone();
        self.rt_handle.spawn(async move {
            // Stalled peer: never flushes -> Close anyway.
            let _ = tokio::time::timeout(DISCONNECT_FLUSH_TIMEOUT, flushed).await;
            close.cancel();
        });
    }

    pub fn try_enqueue_packet(&self, packet_data: Bytes) {
        self.try_enqueue_packet_data(packet_data);
    }

    /// `false` when the packet was dropped instead (closed, buffer full). Deferred counts as
    /// queued: a later `PacketSentEvent` cancel is not reported.
    pub fn try_enqueue_packet_data(&self, packet_data: Bytes) -> bool {
        match self.deferral_queue(true) {
            Some(queue) => self.defer_translation(queue, packet_data, None, true),
            None => self.enqueue_now(packet_data, true),
        }
    }

    /// Like [`Self::try_enqueue_packet_data`] but does not fire `PacketSentEvent` for
    /// current-version clients. For packets that a plugin already observed itself.
    pub fn try_enqueue_packet_data_unobserved(&self, packet_data: Bytes) -> bool {
        match self.deferral_queue(false) {
            Some(queue) => self.defer_translation(queue, packet_data, None, false),
            None => self.enqueue_now(packet_data, false),
        }
    }

    /// Queues a packet already in the client's format.
    fn enqueue_translated(&self, packet_data: Bytes) -> bool {
        let Some((packet_data, packet_len)) = self.reserve_pending_bytes(packet_data) else {
            return false;
        };
        self.queue_outgoing(OutgoingPacket::normal(packet_data), packet_len)
    }

    /// Queues a packet already in the client's format (`packet_id` + payload) without firing
    /// `PacketSentEvent`. Keeps its place behind packets still being translated.
    pub fn try_enqueue_raw_packet_direct(&self, packet_id: i32, payload: &[u8]) -> bool {
        let Some(packet_data) = frame_packet(packet_id, payload) else {
            return false;
        };
        let queue = self
            .translations
            .get()
            .filter(|_| self.queued_translations.load(Ordering::Acquire) > 0);
        let Some(queue) = queue else {
            return self.enqueue_translated(packet_data);
        };
        let Some((data, reserved)) = self.reserve_pending_bytes(packet_data) else {
            return false;
        };
        let pending = PendingTranslation {
            data,
            reserved,
            completion: None,
            fire: false,
        };
        self.send_deferred(queue, pending)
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
        if let Some(queue) = self.deferral_queue(false) {
            warn!(
                "Closing connection for {}: {}",
                self.id,
                reason.clone().get_text()
            );
            self.kick_deferred(queue, self.serialize_disconnect(reason), false);
            return;
        }
        if let Some(data) = self
            .serialize_disconnect(reason)
            .and_then(|data| self.translate_outgoing(data, false).0)
        {
            let packet_len = data.len();
            let _ = self.pending_bytes.fetch_add(packet_len, Ordering::AcqRel);
            // The writer drains and flushes it after `close()`
            if self
                .outgoing_packet_queue_send
                .send(OutgoingPacket::normal(data))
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
        if send_packet && let Some(queue) = self.deferral_queue(true) {
            warn!(
                "Closing connection for {}: {}",
                self.id,
                reason.clone().get_text()
            );
            self.kick_deferred(queue, self.serialize_disconnect(reason), true);
            return;
        }
        if send_packet && let Some(data) = self.serialize_disconnect(reason) {
            // Stalled peer: never flushes -> Close anyway.
            let _ = tokio::time::timeout(
                DISCONNECT_FLUSH_TIMEOUT,
                self.send_and_wait(data, OutgoingPacket::flushed),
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

    /// Enqueue on the per-connection FIFO and wait until the writer has
    /// `write_frame`d into the `BufWriter`. Never waits for a TCP flush.
    /// `false` when the packet was dropped instead (cancelled, closed, buffer full).
    pub async fn send_packet_now_data(&self, packet: Bytes) -> bool {
        self.send_and_wait(packet, OutgoingPacket::high_priority)
            .await
    }

    /// Enqueue and wait for the writer's completion, `Framed` or `Flushed` per `make`.
    /// `false` when the packet was dropped instead of queued.
    async fn send_and_wait(
        &self,
        packet: Bytes,
        make: fn(Bytes, oneshot::Sender<()>) -> OutgoingPacket,
    ) -> bool {
        let (completion_tx, completion_rx) = oneshot::channel();
        if let Some(queue) = self.deferral_queue(true) {
            if !self.defer_translation(queue, packet, Some((make, completion_tx)), true) {
                return false;
            }
            // Waiting inside a plugin call would wait on the caller's own chain.
            if self.in_plugin_call() {
                return true;
            }
        } else {
            let (packet, extra) = match self.translation_target(true) {
                Some((player, server)) => {
                    let observe_only = self.version.load() == CURRENT_MC_VERSION;
                    fire_packet_sent(&server, &player, packet, observe_only).await
                }
                None => (Some(packet), Vec::new()),
            };
            let queued = packet
                .and_then(|packet| self.reserve_pending_bytes(packet))
                .is_some_and(|(packet, packet_len)| {
                    self.queue_outgoing(make(packet, completion_tx), packet_len)
                });
            for packet in extra {
                self.enqueue_translated(packet);
            }
            if !queued {
                return false;
            }
        }

        if completion_rx.await.is_err() && !self.close_token.is_cancelled() {
            // The outgoing packet task dropped before confirming the write.
            self.close();
        }
        true
    }

    pub fn encode_packet<P: ClientPacket>(
        packet: &P,
        write: impl Write,
    ) -> Result<(), WritingError> {
        pumpkin_protocol::java::packet_encoder::write_packet(packet, write)
    }

    pub fn serialize_packet<P: ClientPacket>(&self, packet: &P) -> Result<Bytes, WritingError> {
        pumpkin_protocol::java::packet_encoder::serialize_packet(packet)
    }

    /// `false` when the packet was dropped instead (cancelled, closed, buffer full).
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

    pub fn write_packet<P: ClientPacket>(
        &self,
        packet: &P,
        write: impl Write,
    ) -> Result<(), WritingError> {
        Self::encode_packet(packet, write)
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
        self.spawn_task(async move {
            run_outgoing_packet_writer(
                packet_receiver,
                writer,
                close_token,
                suspend_flushing,
                pending_bytes,
                id,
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
        // Decode as `CURRENT_MC_VERSION`. `PacketReceivedEvent` can rewrite or cancel first.
        let event_payload;
        let (packet_id, mut payload) =
            if server.plugin_manager.has_handlers::<PacketReceivedEvent>() {
                let mut event =
                    PacketReceivedEvent::new(player.clone(), packet.id, packet.payload.clone());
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
            id if id == SConfirmTeleport::PACKET_ID => {
                self.handle_confirm_teleport(player, &SConfirmTeleport::read(&mut payload)?);
            }
            id if id == SChangeGameMode::PACKET_ID => {
                self.handle_change_game_mode(player, &SChangeGameMode::read(&mut payload)?);
            }
            id if id == SChatAck::PACKET_ID => {
                let packet = SChatAck::read(&mut payload)?;
                self.handle_chat_ack(player, &packet);
            }
            id if id == SChatCommand::PACKET_ID => {
                let packet = SChatCommand::read(&mut payload)?;
                let cmd = packet.command.to_string();
                let client_platform = player.client.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                server.spawn_task(async move {
                    if let ClientPlatform::Java(client) = client_platform.as_ref() {
                        let packet = SChatCommand { command: &cmd };
                        client
                            .handle_chat_command(&player_c, &server_c, &packet)
                            .await;
                    }
                });
            }
            id if id == SChatCommandSigned::PACKET_ID => {
                let mut signed_payload = payload;
                let cmd = if let Ok(signed) = SChatCommandSigned::read(&mut signed_payload) {
                    signed.command.to_string()
                } else {
                    SChatCommand::read(&mut payload)?.command.to_string()
                };
                let client_platform = player.client.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                server.spawn_task(async move {
                    if let ClientPlatform::Java(client) = client_platform.as_ref() {
                        let packet = SChatCommand { command: &cmd };
                        client
                            .handle_chat_command(&player_c, &server_c, &packet)
                            .await;
                    }
                });
            }
            id if id == SChatMessage::PACKET_ID => {
                let packet = SChatMessage::read(&mut payload)?;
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
            id if id == SClientInformationPlay::PACKET_ID => {
                self.handle_client_information(
                    server,
                    player,
                    &SClientInformationPlay::read(&mut payload)?,
                );
            }
            id if id == SClientCommand::PACKET_ID => {
                self.handle_client_status(player, &SClientCommand::read(&mut payload)?);
            }
            id if id == SPlayerInput::PACKET_ID => {
                self.handle_player_input(player, &SPlayerInput::read(&mut payload)?, server);
            }
            id if id == SMoveVehicle::PACKET_ID => {
                self.handle_move_vehicle(player, &SMoveVehicle::read(&mut payload)?, server);
            }
            id if id == SPaddleBoat::PACKET_ID => {
                self.handle_paddle_boat(player, &SPaddleBoat::read(&mut payload)?);
            }
            id if id == SInteract::PACKET_ID => {
                self.handle_interact(player, &SInteract::read(&mut payload)?, server);
            }
            id if id == SBundleItemSelected::PACKET_ID => {
                self.handle_bundle_item_selected(player, &SBundleItemSelected::read(&mut payload)?);
            }
            id if id == SAttack::PACKET_ID => {
                self.handle_attack(player, &SAttack::read(&mut payload)?, server);
            }
            id if id == STeleportToEntity::PACKET_ID => {
                self.handle_teleport_to_entity(
                    player,
                    &STeleportToEntity::read(&mut payload)?,
                    server,
                );
            }
            id if id == pumpkin_protocol::java::server::play::SKeepAlive::PACKET_ID => {
                self.handle_keep_alive(
                    player,
                    &pumpkin_protocol::java::server::play::SKeepAlive::read(&mut payload)?,
                );
            }
            id if id == SClientTickEnd::PACKET_ID => {
                self.handle_client_tick_end(player);
            }
            id if id == STestInstanceBlockAction::PACKET_ID => {
                self.handle_test_instance_block_action(
                    player,
                    &STestInstanceBlockAction::read(&mut payload)?,
                );
            }
            id if id == SSetTestBlock::PACKET_ID => {
                self.handle_set_test_block(player, &SSetTestBlock::read(&mut payload)?);
            }
            id if id == SDebugSubscriptionRequest::PACKET_ID => {
                self.handle_debug_subscription_request(
                    player,
                    &SDebugSubscriptionRequest::read(&mut payload)?,
                );
            }
            id if id == SDebugSampleSubscription::PACKET_ID => {
                self.handle_debug_sample_subscription(
                    player,
                    &SDebugSampleSubscription::read(&mut payload)?,
                );
            }
            id if id == SPlayerPosition::PACKET_ID => {
                self.handle_position(player, server, &SPlayerPosition::read(&mut payload)?);
            }
            id if id == SPlayerPositionRotation::PACKET_ID => {
                self.handle_position_rotation(
                    player,
                    server,
                    &SPlayerPositionRotation::read(&mut payload)?,
                );
            }
            id if id == SPlayerRotation::PACKET_ID => {
                self.handle_rotation(player, server, &SPlayerRotation::read(&mut payload)?);
            }
            id if id == SSetPlayerGround::PACKET_ID => {
                self.handle_player_ground(player, server, &SSetPlayerGround::read(&mut payload)?);
            }
            id if id == SPickItemFromBlock::PACKET_ID => {
                self.handle_pick_item_from_block(player, &SPickItemFromBlock::read(&mut payload)?);
            }
            id if id == pumpkin_protocol::java::server::play::SPickItemFromEntity::PACKET_ID => {
                self.handle_pick_item_from_entity(
                    player,
                    &pumpkin_protocol::java::server::play::SPickItemFromEntity::read(&mut payload)?,
                );
            }
            id if id == SPlayerAbilities::PACKET_ID => {
                self.handle_player_abilities(
                    player,
                    &SPlayerAbilities::read(&mut payload)?,
                    server,
                );
            }
            id if id == SPlayerAction::PACKET_ID => {
                self.handle_player_action(player, &SPlayerAction::read(&mut payload)?, server);
            }
            id if id == SSetCommandBlock::PACKET_ID => {
                self.handle_set_command_block(player, &SSetCommandBlock::read(&mut payload)?);
            }
            id if id == SSetJigsawBlock::PACKET_ID => {
                self.handle_set_jigsaw_block(player, &SSetJigsawBlock::read(&mut payload)?);
            }
            id if id == SJigsawGenerate::PACKET_ID => {
                self.handle_jigsaw_generate(player, &SJigsawGenerate::read(&mut payload)?);
            }
            id if id == SPlayerCommand::PACKET_ID => {
                self.handle_player_command(player, &SPlayerCommand::read(&mut payload)?, server);
            }
            id if id == SPlayerLoaded::PACKET_ID => {
                Self::handle_player_loaded(player);
            }
            id if id == SPlayPingRequest::PACKET_ID => {
                self.handle_play_ping_request(&SPlayPingRequest::read(&mut payload)?);
            }
            id if id == SClickSlot::PACKET_ID => {
                player.on_slot_click(SClickSlot::read(&mut payload)?, server);
            }
            id if id == SContainerButtonClick::PACKET_ID => {
                player.on_container_button_click(&SContainerButtonClick::read(&mut payload)?);
            }
            id if id == SSetHeldItem::PACKET_ID => {
                self.handle_set_held_item(server, player, &SSetHeldItem::read(&mut payload)?);
            }
            id if id == SSetCreativeSlot::PACKET_ID => {
                self.handle_set_creative_slot(player, SSetCreativeSlot::read(&mut payload)?)?;
            }
            id if id == SSwingArm::PACKET_ID => {
                self.handle_swing_arm(server, player, &SSwingArm::read(&mut payload)?);
            }
            id if id == SUpdateSign::PACKET_ID => {
                self.handle_sign_update(player, &SUpdateSign::read(&mut payload)?);
            }
            id if id == SEditBook::PACKET_ID => {
                self.handle_edit_book(player, &SEditBook::read(&mut payload)?);
            }
            id if id == SUseItemOn::PACKET_ID => {
                self.handle_use_item_on(player, &SUseItemOn::read(&mut payload)?, server)?;
            }
            id if id == SUseItem::PACKET_ID => {
                self.handle_use_item(player, &SUseItem::read(&mut payload)?, server);
            }
            id if id == SCommandSuggestion::PACKET_ID => {
                self.handle_command_suggestion(
                    player,
                    &SCommandSuggestion::read(&mut payload)?,
                    server,
                );
            }
            id if id == SPCookieResponse::PACKET_ID => {
                self.handle_cookie_response(&SPCookieResponse::read(&mut payload)?);
            }
            id if id == SCloseContainer::PACKET_ID => {
                let _ = SCloseContainer::read(&mut payload)?;
                self.handle_close_container(player);
            }
            id if id == SChunkBatch::PACKET_ID => {
                self.handle_chunk_batch(player, &SChunkBatch::read(&mut payload)?);
            }
            id if id == SPlayerSession::PACKET_ID => {
                let session = SPlayerSession::read(&mut payload)?;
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
            id if id == SCustomPayload::PACKET_ID => {
                let payload = SCustomPayload::read(&mut payload)?;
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
            id if id == SRecipeBookChangeSettings::PACKET_ID => {
                self.handle_recipe_book_change_settings(
                    server,
                    player,
                    &SRecipeBookChangeSettings::read(&mut payload)?,
                );
            }
            id if id == SRecipeBookSeenRecipe::PACKET_ID => {
                self.handle_recipe_book_seen_recipe(
                    server,
                    player,
                    &SRecipeBookSeenRecipe::read(&mut payload)?,
                );
            }
            id if id == SRenameItem::PACKET_ID => {
                player.on_rename_item(&SRenameItem::read(&mut payload)?);
            }
            id if id == SPlaceRecipe::PACKET_ID => {
                let packet = SPlaceRecipe::read(&mut payload)?;
                self.handle_place_recipe(server, player, &packet);
            }
            id if id == pumpkin_protocol::java::server::play::SCustomClickAction::PACKET_ID => {
                let packet =
                    pumpkin_protocol::java::server::play::SCustomClickAction::read(&mut payload)?;
                let event = crate::plugin::api::events::dialog::dialog_click_action::DialogClickActionEvent::new(
                    player.clone(),
                    packet.action_id.to_string(),
                    packet.payload.map(Bytes::copy_from_slice),
                );
                server.plugin_manager.fire_blocking(server, event);
            }
            id if id == SSelectTrade::PACKET_ID => {
                self.handle_select_trade(player, &SSelectTrade::read(&mut payload)?);
            }
            id if id == SSeenAdvancement::PACKET_ID => {
                self.handle_seen_advancement(player, &SSeenAdvancement::read(&mut payload)?);
            }
            id if id == SPlayResourcePack::PACKET_ID => {
                self.handle_play_resource_pack_response(
                    server,
                    player,
                    &SPlayResourcePack::read(&mut payload)?,
                );
            }
            id if id == SPlayPong::PACKET_ID => {
                self.handle_play_pong(player, &SPlayPong::read(&mut payload)?);
            }
            id if id == SLockDifficulty::PACKET_ID => {
                self.handle_lock_difficulty(server, player, &SLockDifficulty::read(&mut payload)?);
            }
            id if id == SChangeDifficulty::PACKET_ID => {
                self.handle_change_difficulty(
                    server,
                    player,
                    &SChangeDifficulty::read(&mut payload)?,
                );
            }
            id if id == SSetBeacon::PACKET_ID => {
                self.handle_set_beacon(player, &SSetBeacon::read(&mut payload)?);
            }
            id if id == SContainerSlotStateChanged::PACKET_ID => {
                self.handle_container_slot_state_changed(
                    player,
                    &SContainerSlotStateChanged::read(&mut payload)?,
                );
            }
            id if id == SSpectateEntity::PACKET_ID => {
                self.handle_spectate_entity(player, &SSpectateEntity::read(&mut payload)?);
            }
            id if id == SSetCommandMinecart::PACKET_ID => {
                self.handle_set_command_minecart(player, &SSetCommandMinecart::read(&mut payload)?);
            }
            id if id == SSetStructureBlock::PACKET_ID => {
                self.handle_set_structure_block(player, &SSetStructureBlock::read(&mut payload)?);
            }
            id if id == SSetGameRule::PACKET_ID => {
                self.handle_set_game_rule(player, &SSetGameRule::read(&mut payload)?);
            }
            id if id == SBlockEntityTagQuery::PACKET_ID => {
                self.handle_block_entity_tag_query(
                    player,
                    &SBlockEntityTagQuery::read(&mut payload)?,
                );
            }
            id if id == SEntityTagQuery::PACKET_ID => {
                self.handle_entity_tag_query(player, &SEntityTagQuery::read(&mut payload)?);
            }
            id if id == SConfigurationAcknowledged::PACKET_ID => {
                self.handle_configuration_acknowledged(player);
            }
            _ => {
                warn!("Failed to handle player packet id {packet_id}");
            }
        }
        Ok(())
    }
}

/// Fires `PacketSentEvent` for each queued packet in order and queues the result.
async fn run_translations(
    player: std::sync::Weak<Player>,
    server: Arc<Server>,
    mut queue: UnboundedReceiver<PendingTranslation>,
    close: CancellationToken,
) {
    loop {
        // Nothing is translated after close
        let pending = tokio::select! {
            biased;
            () = close.cancelled() => break,
            pending = queue.recv() => match pending {
                Some(pending) => pending,
                None => break,
            },
        };
        let Some(player) = player.upgrade() else {
            break;
        };
        let ClientPlatform::Java(client) = player.client.as_ref() else {
            break;
        };
        let (packet, extra) = if pending.fire {
            let observe_only = client.version.load() == CURRENT_MC_VERSION;
            fire_packet_sent(&server, &player, pending.data, observe_only).await
        } else {
            (Some(pending.data), Vec::new())
        };
        decrement_pending_bytes(&client.pending_bytes, pending.reserved);
        client.queue_translated(packet, extra, pending.completion);
        client.queued_translations.fetch_sub(1, Ordering::AcqRel);
    }
}

/// `PacketSentEvent` for a framed packet. `None` when it has no readable id.
fn packet_sent_event(player: &Arc<Player>, packet_data: &Bytes) -> Option<PacketSentEvent> {
    let mut reader = &packet_data[..];
    let packet_id = reader.get_var_int().ok()?;
    let payload = packet_data.slice(packet_data.len() - reader.len()..);
    Some(PacketSentEvent::new_raw(
        player.clone(),
        packet_id.0,
        payload,
    ))
}

/// The packet after `PacketSentEvent`, `None` when cancelled, and the extra packets that go
/// right after it, as is. Clients below `CURRENT_MC_VERSION` get the packet as the
/// multiversion plugin rewrote it. For `observe_only` clients the event is an observation, so
/// their packet goes out unchanged.
fn packet_sent_result(
    event: &PacketSentEvent,
    packet_data: Bytes,
    observe_only: bool,
) -> (Option<Bytes>, Vec<Bytes>) {
    let extra = event
        .extra_packets
        .iter()
        .filter_map(|(id, payload)| frame_packet(*id, payload))
        .collect();
    if event.cancelled {
        return (None, extra);
    }
    if observe_only {
        return (Some(packet_data), extra);
    }
    (frame_packet(event.packet_id, &event.payload), extra)
}

/// Fires `PacketSentEvent` without blocking, see [`packet_sent_result`].
async fn fire_packet_sent(
    server: &Arc<Server>,
    player: &Arc<Player>,
    packet_data: Bytes,
    observe_only: bool,
) -> (Option<Bytes>, Vec<Bytes>) {
    let Some(event) = packet_sent_event(player, &packet_data) else {
        return (Some(packet_data), Vec::new());
    };
    let event = server.plugin_manager.fire(server, event).await;
    packet_sent_result(&event, packet_data, observe_only)
}
