use pumpkin_protocol::java::client::play::{
    CChunkBatchEnd, CChunkBatchStart, CPlayDisconnect, CPlayerPosition,
};
use pumpkin_world::level::SyncChunk;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::Instant;
use std::{
    io::Write,
    sync::{Arc, Mutex, OnceLock, Weak},
};

use bytes::Bytes;
use crossbeam::atomic::AtomicCell;
use futures::{StreamExt, stream};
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
    STestInstanceBlockAction, SUpdateSign, SUseItem, SUseItemOn, Status,
};
use pumpkin_protocol::packet::MultiVersionJavaPacket;
use pumpkin_protocol::{
    ClientPacket, ConnectionState, PacketDecodeError, PositionFlag, RawPacket, ServerPacket,
    codec::var_int::VarInt,
    java::{
        client::{config::CConfigDisconnect, login::CLoginDisconnect, play::CBundleDelimiter},
        packet_decoder::TCPNetworkDecoder,
        packet_encoder::TCPNetworkEncoder,
    },
    ser::{NetworkReadExt, NetworkWriteExt, WritingError},
};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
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
mod entity_motion;
pub mod handshake;
pub mod login;
mod outgoing;
pub mod pending;
pub mod play;
pub mod recipe_helper;
pub mod status;
pub mod versions;

pub use chunk_data::{CChunkData, ChunkLightExt};
use outgoing::{
    ChunkBatch, ChunkBatchPacket, DISCONNECT_FLUSH_TIMEOUT, OutgoingPacket, PacketGroup,
    TickPackets, Transform, Transformed, reserve_bytes, run_outgoing_packet_writer, wait_for_write,
};
pub use versions::JavaVersions;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RidingPosition {
    Seat,
    BoatExit,
    Exit,
    Retry,
}

type VehicleGuard<'a> = std::sync::MutexGuard<'a, Option<std::sync::Weak<dyn EntityBase>>>;

impl RidingPosition {
    const fn is_exit(self) -> bool {
        matches!(self, Self::BoatExit | Self::Exit)
    }

    fn lock_current(
        self,
        player: &Player,
        revision: u64,
        before: Vector3<f64>,
        original: Vector3<f64>,
    ) -> Option<VehicleGuard<'_>> {
        let entity = player.get_entity();
        let vehicle = entity
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = !entity.is_removed()
            && entity.riding_revision() == revision
            && match self {
                Self::Seat => true,
                // A plugin destination can differ from the server position.
                // Seat ticks may advance while the writer processes the retry.
                Self::Retry => entity.pos.load() == before || vehicle.is_some(),
                Self::BoatExit | Self::Exit => entity.pos.load() == original,
            };
        current.then_some(vehicle)
    }
}

/// What [`JavaClient::try_enqueue_packet_data_tracked`] did with a packet.
pub enum Enqueued {
    /// Not queued (closed, buffer full).
    Dropped,
    /// Queued; nothing can cancel it any more.
    Queued,
    /// Queued; a packet event or a dropped batch start can still cancel it.
    Tracked(oneshot::Receiver<bool>),
}

use arc_swap::ArcSwap;
use pending::PendingConnection;

use crate::entity::{EntityBase, player::Player};
use crate::net::chunk_sender::{ChunkSendOutcome, DeliveryFailure};
use crate::net::{
    ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig, decrement_pending_bytes,
};
use crate::plugin::api::events::world::chunk_send::ChunkSend;
use crate::plugin::player::player_custom_payload::PlayerCustomPayloadEvent;
use crate::plugin::server::packet::PacketSentEvent;
use crate::{error::PumpkinError, server::Server};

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
    Transformed {
        packet,
        extras,
        on_reserved: None,
    }
}

/// Regions can still be broadcasting after the server has flushed the tick.
pub(crate) struct PacketBatch(Vec<Arc<ClientPlatform>>);

impl PacketBatch {
    pub(crate) fn new<'a>(players: impl Iterator<Item = &'a Player>) -> Self {
        let mut batch = Self(Vec::with_capacity(players.size_hint().0));
        for player in players {
            if let Some(java) = player.client.java() {
                java.tick_packets.lock().holds += 1;
                batch.0.push(player.client.clone());
            }
        }
        batch
    }
}

impl Drop for PacketBatch {
    fn drop(&mut self) {
        for client in &self.0 {
            if let Some(java) = client.java() {
                let mut buffer = java.tick_packets.lock();
                buffer.holds -= 1;
                if buffer.holds == 0 && java.tick_packets.flush_holds.load(Ordering::Acquire) == 0 {
                    buffer.submit(java);
                }
            }
        }
    }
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
    pub(crate) spawn_pending: AtomicBool,
    pub(crate) join_event: AtomicCell<JoinEventState>,
    pub(crate) world_transfers: TaskTracker,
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
    vehicle_ride_endpoints: Mutex<rustc_hash::FxHashMap<u64, Weak<OnceLock<Vector3<f64>>>>>,
    vehicle_movement: AtomicCell<Option<play::move_vehicle::VehicleMovement>>,
    vehicle_correction_tick: AtomicI32,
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
    /// Vanilla `dropSpamThrottler`: creative item drops, raised per drop and lowered each tick.
    pub drop_spam_count: AtomicI32,
    /// Whether the player was floating on their last move packet.
    pub client_is_floating: AtomicBool,
    /// Consecutive ticks the player has been floating on foot.
    pub above_ground_tick_count: AtomicI32,
    /// The source and destination can both suspend a player's writer during a transfer.
    tick_packets: Arc<TickPackets>,
    /// Set by the outgoing writer while it runs a `PacketSentEvent` transform.
    writer_in_transform: Arc<AtomicBool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinEventState {
    Pending,
    Finished,
    Announced,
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
            spawn_pending: AtomicBool::new(false),
            join_event: AtomicCell::new(JoinEventState::Pending),
            world_transfers: TaskTracker::new(),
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
            vehicle_ride_endpoints: Mutex::default(),
            vehicle_movement: AtomicCell::new(None),
            vehicle_correction_tick: AtomicI32::new(0),
            keep_alive_id: AtomicCell::new(0),
            last_keep_alive_time: AtomicCell::new(Instant::now()),
            last_packet_time: AtomicCell::new(Instant::now()),
            pending_keep_alives: std::sync::Mutex::new(Vec::new()),
            packet_sequence: AtomicI32::new(-1),
            pending_block_entity_resync: std::sync::Mutex::new(Vec::new()),
            packet_limiter: pending.packet_limiter,
            drop_spam_count: AtomicI32::new(0),
            client_is_floating: AtomicBool::new(false),
            above_ground_tick_count: AtomicI32::new(0),
            tick_packets: Arc::default(),
            writer_in_transform: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Vanilla `ServerCommonPacketListenerImpl.suspendFlushing`.
    pub fn suspend_flushing(&self) {
        self.tick_packets
            .flush_holds
            .fetch_add(1, Ordering::Release);
    }

    pub fn reset_flying_ticks(&self) {
        self.client_is_floating.store(false, Ordering::Relaxed);
        self.above_ground_tick_count.store(0, Ordering::Relaxed);
        // Vehicle floating state expires with the teleport ID or riding revision.
    }

    /// Flushes when the last tick using this connection finishes.
    pub fn resume_flushing(&self) {
        let previous = self.tick_packets.flush_holds.try_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |holds| holds.checked_sub(1),
        );
        if previous == Ok(1) {
            self.flush_channel();
        }
    }

    /// Flushes Channel even while suspended.
    pub fn flush_channel(&self) {
        if !self.send_ordered(OutgoingPacket::Flush, false) && !self.close_token.is_cancelled() {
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

    async fn read_player_packet(
        &self,
        network_reader: &mut TCPNetworkDecoder<BufReader<JavaReadHalf>>,
        server: &Server,
    ) -> Result<Option<RawPacket>, TextComponent> {
        let packet = match network_reader.get_raw_packet().await {
            Ok(packet) => packet,
            Err(PacketDecodeError::ConnectionClosed) => return Ok(None),
            Err(err) => {
                debug!("Failed to decode packet from client {}: {}", self.id, err);
                let text = format!("Error while reading incoming packet {err}");
                return Err(TextComponent::text(text));
            }
        };
        self.last_packet_time.store(Instant::now());

        if !self.packet_limiter.check_packet() {
            warn!(
                "Client {} ({}) exceeded packet rate limit (rate: {}/s)",
                self.id,
                self.gameprofile.name,
                self.packet_limiter.max_rate()
            );
            return Err(TextComponent::text(
                server
                    .advanced_config
                    .networking
                    .java
                    .packet_limiter
                    .kick_message
                    .clone(),
            ));
        }
        Ok(Some(packet))
    }

    pub async fn progress_player_packets(&self, player: &Arc<Player>, server: &Arc<Server>) {
        self.progress_with_spawn(player, server, std::future::ready(true))
            .await;
    }

    pub(crate) async fn progress_with_spawn(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        spawn: impl Future<Output = bool>,
    ) {
        let Some(mut network_reader) = self
            .network_reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            return;
        };

        // Keep a partial frame alive across spawn completion.
        let packets = stream::unfold(&mut network_reader, |reader| async move {
            self.read_player_packet(reader, server)
                .await
                .transpose()
                .map(|packet| (packet, reader))
        });
        let keep_alives =
            self.send_keep_alives(server.advanced_config.networking.java.keep_alive_time);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
        let spawn_timeout = tokio::time::sleep_until(deadline);
        tokio::pin!(packets, spawn, spawn_timeout, keep_alives);
        let mut joining = true;
        let mut buffered = Vec::new();
        let mut buffered_bytes = 0;

        let timeout_reason = || {
            pumpkin_macros::translate_cross!(
                translation::java::DISCONNECT_TIMEOUT,
                translation::bedrock::DISCONNECT_TIMEOUT
            )
        };
        let kick_reason = loop {
            tokio::select! {
                biased;
                () = server.stop_token.cancelled(), if joining => break None,
                () = &mut spawn_timeout, if joining => {
                    break Some(timeout_reason());
                }
                spawned = &mut spawn, if joining => {
                    if !spawned || self.is_closed() || server.stop_token.is_cancelled() {
                        return;
                    }
                    joining = false;
                    if self.spawn_pending.swap(false, Ordering::AcqRel) {
                        self.last_packet_time.store(Instant::now());
                    }
                    for packet in std::mem::take(&mut buffered) {
                        player.inbound_packets.push(packet);
                    }
                }
                () = self.close_token.cancelled() => break None,
                () = &mut keep_alives, if !joining => {
                    break Some(timeout_reason());
                }
                result = packets.next() => {
                    let packet = match result {
                        Some(Ok(packet)) => packet,
                        Some(Err(reason)) => break Some(reason),
                        None => break None,
                    };
                    if joining {
                        buffered_bytes += size_of::<RawPacket>() + packet.payload.len();
                        if buffered_bytes > pumpkin_protocol::MAX_PACKET_DATA_SIZE {
                            warn!("Client {} exceeded the join packet buffer", self.id);
                            break None;
                        }
                        buffered.push(packet);
                    } else {
                        player.inbound_packets.push(packet);
                    }
                }
            }
        };

        // Stop admitting packets before waiting for the disconnect to flush.
        if let Some(reason) = kick_reason {
            if joining {
                self.try_kick(&reason);
            } else {
                self.kick(reason).await;
            }
        }
        if joining {
            drop(buffered);
            self.close();
            // Let a running join handler finish within the original spawn deadline.
            let grace = deadline.min(tokio::time::Instant::now() + DISCONNECT_FLUSH_TIMEOUT);
            let _ = tokio::time::timeout_at(grace, spawn).await;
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
    pub async fn send_chunks(&self, chunks: &[SyncChunk]) -> ChunkSendOutcome {
        self.send_chunks_for_epoch(chunks, None).await
    }

    pub(crate) async fn send_chunks_for_epoch(
        &self,
        chunks: &[SyncChunk],
        expected: Option<(&Player, u32)>,
    ) -> ChunkSendOutcome {
        let mut outcome = ChunkSendOutcome::default();
        // A handler calling back into this client cannot wait for its own writer. Checked
        // before `ChunkSend` and the encoding, which the retry would repeat. Unreported
        // chunks count as deferred.
        if self.writer_in_transform.load(Ordering::Acquire) {
            return outcome;
        }
        let session = self.player.load_full();
        let Some(player) = session.as_ref() else {
            return outcome;
        };
        let (owner, epoch) = expected.unwrap_or_else(|| {
            (
                player.as_ref(),
                player.chunk_send_epoch.load(Ordering::Acquire),
            )
        });
        let current = || {
            player.chunk_send_epoch.load(Ordering::Acquire) == epoch
                && Arc::ptr_eq(&session, &self.player.load_full())
        };
        if !std::ptr::eq(player.as_ref(), owner) || !current() {
            return outcome;
        }
        let world = player.world();
        let Some(server) = world.server.upgrade() else {
            return outcome;
        };

        let valid_chunks = ChunkSend::filter(&server, &world, chunks).await;
        // ChunkSend may have completed a dimension transfer before returning.
        if !current() {
            return outcome;
        }
        outcome.record_cancelled(chunks, &valid_chunks);
        if valid_chunks.is_empty() {
            return outcome;
        }
        let valid_positions: Vec<_> = valid_chunks
            .iter()
            .map(|chunk| Vector2::new(chunk.x, chunk.z))
            .collect();

        let has_skylight = world.dimension.has_skylight;
        let level = world.level.clone();
        let (tx, rx) = oneshot::channel();
        server.compute_executor.spawn(move || {
            let mut serialized = Vec::with_capacity(valid_chunks.len());
            for chunk in valid_chunks {
                let pos = Vector2::new(chunk.x, chunk.z);
                let mut buf = Vec::with_capacity(32 * 1024);
                let biomes = chunk_data::section_biomes(&chunk, &level);
                let packet = CChunkData::new(&chunk, &biomes, has_skylight);
                if let Err(err) = Self::write_packet(&packet, &mut buf) {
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
        if !current() {
            return ChunkSendOutcome::default();
        }
        self.send_encoded_chunks(serialized, outcome, current).await
    }

    async fn send_encoded_chunks(
        &self,
        serialized: Vec<(Vector2<i32>, Option<Bytes>)>,
        mut outcome: ChunkSendOutcome,
        current: impl Fn() -> bool,
    ) -> ChunkSendOutcome {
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
            outcome
                .failed
                .extend(serialized.into_iter().map(|(pos, data)| {
                    (
                        pos,
                        if data.is_some() {
                            failure
                        } else {
                            DeliveryFailure::Unencodable
                        },
                    )
                }));
            return outcome;
        }

        // One FIFO per connection: batch start/data/end stay in enqueue order.
        for (pos, chunk_data) in serialized {
            if !current() {
                break;
            }
            let Some(chunk_data) = chunk_data else {
                outcome.failed.push((pos, DeliveryFailure::Unencodable));
                continue;
            };
            match self.send_tracked_chunk_packet(chunk_data).await {
                Ok(()) => outcome.sent.push(pos),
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
        self.send_tracked_chunk_packet(start).await
    }

    async fn send_tracked_chunk_packet(&self, data: Bytes) -> Result<(), DeliveryFailure> {
        // The center chunk needs writer confirmation even without packet handlers.
        if self
            .send_and_wait(data, OutgoingPacket::high_priority, false)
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
                        on_reserved: None,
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
                            on_reserved: None,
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
                        on_reserved: None,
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
                    on_reserved: None,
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
                chunk_batch: None,
            },
            reserved,
        );
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_packet(&self, packet: Bytes) -> bool {
        self.send_and_wait(packet, OutgoingPacket::high_priority, false)
            .await
    }

    pub(crate) fn try_enqueue_inventory_update<P: ClientPacket>(
        &self,
        packet: &P,
        context: Option<pumpkin_inventory::sync_handler::ScreenUpdateContext<'_>>,
    ) {
        self.try_enqueue_inventory_update_validated(packet, context, || Some(()));
    }

    pub(crate) fn try_enqueue_inventory_update_validated<P: ClientPacket, T>(
        &self,
        packet: &P,
        context: Option<pumpkin_inventory::sync_handler::ScreenUpdateContext<'_>>,
        validate: impl FnOnce() -> Option<T>,
    ) {
        let Ok(data) = self.serialize_packet(packet) else {
            return;
        };
        // Java invokes packet listeners on the writer. Hold the validated
        // snapshot only through enqueue so a later change follows it in the FIFO.
        let Some(_guard) = (match context {
            Some(context) => context
                .lock_for_delivery(validate)
                .map(|(screen, state)| (Some(screen), state)),
            None => validate().map(|state| (None, state)),
        }) else {
            return;
        };
        let Some(context) = context.filter(|context| context.active.is_some()) else {
            self.try_enqueue_packet_data(data);
            return;
        };
        let Some(player) = self.player.load_full().as_ref().clone() else {
            self.try_enqueue_packet_data(data);
            return;
        };
        let current = player.screen_delivery_check(context.screen);
        let original = data.clone();
        self.try_enqueue_projected(data, move |frames| {
            if current() {
                return;
            }
            // A reentrant open can suppress the old menu's open packet.
            // Suppress its updates too, including a listener's replay.
            frames.packet = None;
            frames.extras.retain(|extra| extra != &original);
        });
    }

    pub fn try_enqueue_packet(&self, packet_data: Bytes) {
        self.try_enqueue_packet_data(packet_data);
    }

    /// `false` when the packet was dropped instead (closed, buffer full). A
    /// `PacketSentEvent` cancel happens later, on the writer; see
    /// [`Self::try_enqueue_packet_data_tracked`] to learn about it.
    pub fn try_enqueue_packet_data(&self, packet_data: Bytes) -> bool {
        let Some((packet_data, packet_len, transform)) =
            self.reserve_pending_bytes(packet_data, true)
        else {
            return false;
        };
        self.queue_outgoing(
            OutgoingPacket::normal(packet_data).with_transform(transform),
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
                .with_chunk_batch(ChunkBatchPacket::Start(batch.clone()));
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
        self.try_enqueue_tracked(end, Some(ChunkBatchPacket::End(batch.clone(), queued)))
    }

    /// Tracks packets that can still be dropped by the writer. The result resolves to
    /// `true` once written and `false` when cancelled or skipped.
    pub(super) fn try_enqueue_packet_data_tracked(
        &self,
        packet_data: Bytes,
        batch: Option<&Arc<ChunkBatch>>,
    ) -> Enqueued {
        self.try_enqueue_tracked(
            packet_data,
            batch.map(|batch| ChunkBatchPacket::Chunk(batch.clone())),
        )
    }

    pub(crate) fn try_enqueue_position_sync(&self, data: Bytes) -> Enqueued {
        self.try_enqueue_tracked(data, None)
    }

    fn try_enqueue_tracked(&self, data: Bytes, batch: Option<ChunkBatchPacket>) -> Enqueued {
        let Some((packet_data, packet_len, transform)) = self.reserve_pending_bytes(data, true)
        else {
            return Enqueued::Dropped;
        };
        let (mut packet, outcome) =
            if transform.is_none() && batch.as_ref().is_none_or(ChunkBatchPacket::has_started) {
                (OutgoingPacket::normal(packet_data), Enqueued::Queued)
            } else {
                let (tx, rx) = oneshot::channel();
                (
                    OutgoingPacket::high_priority(packet_data, tx).with_transform(transform),
                    Enqueued::Tracked(rx),
                )
            };
        if let Some(batch) = batch {
            packet = packet.with_chunk_batch(batch);
        }
        if self.queue_outgoing(packet, packet_len) {
            outcome
        } else {
            Enqueued::Dropped
        }
    }

    /// Queue motion under the current viewer guard. Only the writer can tell whether
    /// translation or cancellation invalidated the baseline for subsequent updates.
    pub(crate) fn try_enqueue_entity_motion<P: ClientPacket, T>(
        &self,
        packet: &P,
        data: Bytes,
        entity: &crate::entity::Entity,
        lock_if_current: impl FnOnce() -> Option<T>,
        retry: impl FnOnce(&crate::world::entity_tracker::TrackedEntity) + Send + 'static,
    ) -> bool {
        if self.is_closed() {
            return false;
        }
        let transform = self.outgoing_transform(true);
        let Some(_guard) = lock_if_current() else {
            return false;
        };
        let Some(transform) = transform else {
            return self
                .reserve_bytes(data.len())
                .is_some_and(|length| self.queue_outgoing(OutgoingPacket::normal(data), length));
        };
        let version = self.version.load();
        let entity_id = entity.entity_id;
        let world = Arc::downgrade(&entity.world.load_full());
        let expected = data.clone();
        let expected_kind =
            entity_motion::motion_frame_for_actor(&expected, CURRENT_MC_VERSION, entity_id)
                .map(|frame| frame.kind);
        let legacy_body = if version == CURRENT_MC_VERSION {
            None
        } else {
            let mut body = Vec::new();
            packet
                .write_packet_data(&mut body, &version)
                .ok()
                .map(|()| body)
        };
        self.try_enqueue_with_projection(data, Some(transform), move |frames| {
            let mut delivered = false;
            let mut wrote_position = false;
            for data in frames.packet.iter().chain(&frames.extras) {
                let Some((kind, outgoing)) = expected_kind.zip(
                    entity_motion::motion_frame_for_actor(data, version, entity_id),
                ) else {
                    continue;
                };
                if !outgoing.overlaps(kind, version) {
                    continue;
                }
                let verified = if version == CURRENT_MC_VERSION {
                    *data == expected
                } else {
                    legacy_body
                        .as_ref()
                        .is_some_and(|body| outgoing.verifies(version, kind, body))
                };
                // Later frames can overwrite a correction. A relative delta also
                // needs the original baseline, so it must move that position once.
                delivered = verified && (!kind.uses_relative_position() || !wrote_position);
                wrote_position |= outgoing.kind.writes_position();
            }
            if !delivered
                && let Some(world) = world.upgrade()
                && let Some(tracked) = world.entity_tracker.get_tracked_entity(entity_id)
            {
                retry(&tracked);
            }
        })
    }

    /// Recheck the translated frames on the writer. With no listener, the
    /// caller's validated packet goes straight into the FIFO.
    pub(crate) fn try_enqueue_projected(
        &self,
        data: Bytes,
        project: impl FnOnce(&mut Transformed) + Send + 'static,
    ) -> bool {
        self.try_enqueue_with_projection(data, self.outgoing_transform(true), project)
    }

    fn try_enqueue_with_projection(
        &self,
        data: Bytes,
        transform: Option<Transform>,
        project: impl FnOnce(&mut Transformed) + Send + 'static,
    ) -> bool {
        if self.is_closed() {
            return false;
        }
        let Some(length) = self.reserve_bytes(data.len()) else {
            return false;
        };
        let transform = transform.map(|translate| -> Transform {
            Box::new(move |data| {
                Box::pin(async move {
                    let mut frames = translate(data).await;
                    project(&mut frames);
                    frames
                })
            })
        });
        self.queue_outgoing(
            OutgoingPacket::normal(data).with_transform(transform),
            length,
        )
    }

    /// Recheck the packet after listeners that may have made it stale.
    pub fn try_enqueue_packet_data_if(
        &self,
        packet_data: Bytes,
        still_current: impl FnOnce() -> bool + Send + 'static,
    ) -> bool {
        self.try_enqueue_projected(packet_data, move |frames| {
            if !still_current() {
                frames.packet = None;
            }
        })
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
        if self.send_ordered(packet, true) {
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
            if !self.send_ordered(
                OutgoingPacket::normal(data).with_transform(transform),
                false,
            ) {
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
        make: fn(Bytes, oneshot::Sender<bool>) -> OutgoingPacket,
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

    /// A legacy turn can travel on an ordinary replacement teleport. Keep
    /// its look pending if translation cancels the position or only sends extras.
    pub(crate) fn try_send_legacy_position(
        &self,
        data: Bytes,
        player: &Player,
        id: VarInt,
    ) -> bool {
        let Some(transform) = self.outgoing_transform(true) else {
            let pending = player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if player.teleport_id_count.load(Ordering::Acquire) != id.0
                || !self.try_enqueue_with_projection(data, None, |_| {})
            {
                return false;
            }
            let changed = player.apply_legacy_look();
            player.clear_legacy_look();
            drop(pending);
            if changed {
                player.publish_accepted_look(id);
            }
            return true;
        };
        let Some(rider) = self.player.load_full().as_ref().clone() else {
            return false;
        };
        let version = self.version.load();
        self.try_enqueue_with_projection(data, Some(transform), move |frames| {
            let current = rider.teleport_id_count.load(Ordering::Acquire) == id.0;
            let position =
                Self::project_position(frames, version, id, rider.get_entity().pos.load(), current);
            frames.on_reserved = Some(Box::new(move |count| {
                let accepted = position.filter(|(index, _)| *index < count);
                let pending = rider
                    .awaiting_teleport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if rider.teleport_id_count.load(Ordering::Acquire) != id.0 {
                    return accepted.map(|(index, _)| index);
                }
                let changed = accepted.is_some() && rider.apply_legacy_look();
                if accepted.is_some() {
                    rider.clear_legacy_look();
                }
                drop(pending);
                if changed {
                    rider.publish_accepted_look(id);
                }
                None
            }));
        })
    }

    /// The rider writer owns translated destinations. Commit only a position
    /// that survived the plugin and the writer's pending-byte limit.
    pub(crate) fn try_send_riding_position(
        &self,
        packet: &CPlayerPosition,
        player: &Player,
        before: Vector3<f64>,
        revision: u64,
        placement: RidingPosition,
    ) -> bool {
        let id = packet.teleport_id;
        let original = packet.position;
        let exit_world = player.world();
        let version = self.version.load();
        let Ok(data) = self.serialize_packet(packet) else {
            return false;
        };
        let Some(transform) = self.outgoing_transform(true) else {
            let mut awaiting = player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *awaiting != Some((id, original)) {
                return false;
            }
            let Some(vehicle) = placement.lock_current(player, revision, before, original) else {
                if placement == RidingPosition::Retry {
                    player.sync_detached_exit(&exit_world, id.0, revision);
                }
                return false;
            };
            let sent = self.try_enqueue_with_projection(data, None, |_| {});
            let changed = sent && player.apply_legacy_look();
            if sent {
                player.finish_riding_teleport(&mut awaiting, id, Some((original, revision)));
            }
            drop(vehicle);
            if sent && placement.is_exit() {
                player.sync_vehicle_exit(original);
                drop(awaiting);
                player.finish_vehicle_exit(&exit_world, id.0, revision, before);
            } else if changed {
                drop(awaiting);
                player.publish_accepted_look(id);
            }
            return sent;
        };
        let Some(rider) = self.player.load_full().as_ref().clone() else {
            return false;
        };
        self.try_enqueue_with_projection(data, Some(transform), move |frames| {
            let pending = *rider
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                == Some((id, original));
            let current = pending
                && placement
                    .lock_current(&rider, revision, before, original)
                    .is_some();
            let destination = Self::project_position(frames, version, id, before, current);
            frames.on_reserved = Some(Box::new(move |count| {
                let accepted = destination.filter(|(index, _)| *index < count);
                let reject = accepted.map(|(index, _)| index);
                let mut awaiting = rider
                    .awaiting_teleport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if *awaiting != Some((id, original)) {
                    return reject;
                }
                let entity = rider.get_entity();
                let Some(vehicle) = placement.lock_current(&rider, revision, before, original)
                else {
                    rider.finish_riding_teleport(&mut awaiting, id, None);
                    if placement != RidingPosition::Seat {
                        rider.sync_detached_exit(&exit_world, id.0, revision);
                        drop(awaiting);
                        rider.finish_vehicle_exit(&exit_world, id.0, revision, before);
                    }
                    return reject;
                };
                let accepted = accepted.map(|(_, pos)| pos);
                let confirms = version >= JavaMinecraftVersion::V_1_9;
                let position = accepted.unwrap_or(original);
                let commit = placement == RidingPosition::BoatExit
                    || (placement != RidingPosition::Seat && !confirms && position != original);
                if commit {
                    entity.set_pos(position);
                }
                let changed = accepted.is_some() && rider.apply_legacy_look();
                rider.finish_riding_teleport(
                    &mut awaiting,
                    id,
                    accepted.map(|pos| (pos, revision)),
                );
                drop(vehicle);
                if placement.is_exit() || commit {
                    // A confirming non-boat rider applies a rewritten target on acknowledgement.
                    rider.sync_vehicle_exit(entity.pos.load());
                    drop(awaiting);
                    rider.finish_vehicle_exit(&exit_world, id.0, revision, before);
                } else if changed {
                    drop(awaiting);
                    rider.publish_accepted_look(id);
                }
                None
            }));
        })
    }

    fn project_position(
        frames: &mut Transformed,
        version: JavaMinecraftVersion,
        id: VarInt,
        before: Vector3<f64>,
        current: bool,
    ) -> Option<(usize, Vector3<f64>)> {
        let mut destination = None;
        let mut kept = 0;
        let mut keep = |data: &Bytes, primary| {
            let Ok(position) = Self::read_riding_destination(data, version, id, before) else {
                return false;
            };
            if (primary || position.is_some()) && (!current || destination.is_some()) {
                return false;
            }
            if let Some(position) = position {
                destination = Some((kept, position));
            }
            kept += 1;
            true
        };
        if !frames.packet.as_ref().is_some_and(|data| keep(data, true)) {
            frames.packet = None;
        }
        frames.extras.retain(|data| keep(data, false));
        destination
    }

    fn read_riding_destination(
        mut payload: &[u8],
        version: JavaMinecraftVersion,
        teleport_id: VarInt,
        before_teleport: Vector3<f64>,
    ) -> Result<Option<Vector3<f64>>, ()> {
        let id = payload.get_var_int().map_err(|_| ())?;
        if CPlayerPosition::wire_id(version) != Some(id.0) {
            return Ok(None);
        }
        let position = CPlayerPosition::read(&mut payload, &version).map_err(|_| ())?;
        if !payload.is_empty()
            || (version >= JavaMinecraftVersion::V_1_9 && position.teleport_id != teleport_id)
        {
            return Err(());
        }
        let mut destination = position.position;
        for relative in &position.relatives {
            match relative {
                PositionFlag::X => destination.x += before_teleport.x,
                PositionFlag::Y => destination.y += before_teleport.y,
                PositionFlag::Z => destination.z += before_teleport.z,
                _ => {}
            }
        }
        (destination.x.is_finite() && destination.y.is_finite() && destination.z.is_finite())
            .then_some(Some(destination))
            .ok_or(())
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
        let tick_packets = self.tick_packets.clone();
        let in_transform = self.writer_in_transform.clone();
        self.spawn_task(async move {
            run_outgoing_packet_writer(
                packet_receiver,
                writer,
                close_token,
                tick_packets,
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
    pub(crate) fn handle_play_packet(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: &RawPacket,
        regions: &mut crate::world::PacketRegions<'_>,
    ) -> Result<(), Box<dyn PumpkinError>> {
        // The multiversion plugin has already translated the packet to the server version.
        let version = CURRENT_MC_VERSION;
        let (packet_id, mut payload) = (packet.id, &packet.payload[..]);
        match packet_id {
            id if id == SConfirmTeleport::to_id(version) => {
                let packet = SConfirmTeleport::read(&mut payload, &version)?;
                if regions.teleport(player, packet.teleport_id) {
                    self.handle_confirm_teleport(player, &packet);
                }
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
                let packet = SMoveVehicle::read(&mut payload, &version)?;
                self.handle_move_vehicle(player, server, &packet, regions);
            }
            id if id == SPaddleBoat::to_id(version) => {
                self.handle_paddle_boat(player, &SPaddleBoat::read(&mut payload, &version)?);
            }
            id if id == SInteract::to_id(version) => {
                let packet = SInteract::read(&mut payload, &version)?;
                if let Some((target, action)) = regions.pending_interaction.take() {
                    Self::finish_interaction(player, &packet, target, action, server, regions);
                } else if regions.entity(packet.entity_id.0) {
                    self.handle_interact(player, &packet, server, regions);
                }
            }
            id if id == SBundleItemSelected::to_id(version) => {
                self.handle_bundle_item_selected(
                    player,
                    &SBundleItemSelected::read(&mut payload, &version)?,
                );
            }
            id if id == SAttack::to_id(version) => {
                let packet = SAttack::read(&mut payload, &version)?;
                if let Some((target, _)) = regions.pending_interaction.take() {
                    Self::finish_attack(player, packet.entity_id.0, target, server, regions);
                } else if regions.entity(packet.entity_id.0) {
                    self.handle_attack(player, &packet, server, regions);
                }
            }
            id if id == STeleportToEntity::to_id(version) => {
                let packet = STeleportToEntity::read(&mut payload, &version)?;
                if regions.spectator_target(server, packet.target) {
                    self.handle_teleport_to_entity(player, &packet, server);
                }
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
                let packet = STestInstanceBlockAction::read(&mut payload, &version)?;
                if regions.block(packet.pos) {
                    self.handle_test_instance_block_action(player, &packet);
                }
            }
            id if id == SSetTestBlock::to_id(version) => {
                let packet = SSetTestBlock::read(&mut payload, &version)?;
                if regions.block(packet.position) {
                    self.handle_set_test_block(player, &packet);
                }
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
                let packet = SPlayerPosition::read(&mut payload, &version)?;
                if regions.movement(packet.position) {
                    self.handle_position(player, server, &packet);
                }
            }
            id if id == SPlayerPositionRotation::to_id(version) => {
                let packet = SPlayerPositionRotation::read(&mut payload, &version)?;
                if regions.movement(packet.position) {
                    self.handle_position_rotation(player, server, &packet);
                }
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
                let packet = SPickItemFromBlock::read(&mut payload, &version)?;
                if regions.block(packet.pos) {
                    self.handle_pick_item_from_block(player, &packet);
                }
            }
            id if id
                == pumpkin_protocol::java::server::play::SPickItemFromEntity::to_id(version) =>
            {
                let packet = pumpkin_protocol::java::server::play::SPickItemFromEntity::read(
                    &mut payload,
                    &version,
                )?;
                if regions.entity(packet.id.0) {
                    self.handle_pick_item_from_entity(player, &packet);
                }
            }
            id if id == SPlayerAbilities::to_id(version) => {
                self.handle_player_abilities(
                    player,
                    &SPlayerAbilities::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SPlayerAction::to_id(version) => {
                let packet = SPlayerAction::read(&mut payload, &version)?;
                let digging = matches!(
                    Status::try_from(packet.status.0),
                    Ok(Status::StartedDigging | Status::CancelledDigging | Status::FinishedDigging)
                );
                if !digging || regions.block(packet.position) {
                    self.handle_player_action(player, &packet, server);
                }
            }
            id if id == SSetCommandBlock::to_id(version) => {
                let packet = SSetCommandBlock::read(&mut payload, &version)?;
                if regions.block(packet.pos) {
                    self.handle_set_command_block(player, &packet);
                }
            }
            id if id == SSetJigsawBlock::to_id(version) => {
                let packet = SSetJigsawBlock::read(&mut payload, &version)?;
                if regions.block(packet.pos) {
                    self.handle_set_jigsaw_block(player, &packet);
                }
            }
            id if id == SJigsawGenerate::to_id(version) => {
                let packet = SJigsawGenerate::read(&mut payload, &version)?;
                if regions.block(packet.pos) {
                    self.handle_jigsaw_generate(player, &packet);
                }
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
                let packet = SUpdateSign::read(&mut payload, &version)?;
                if regions.block(packet.location) {
                    self.handle_sign_update(player, &packet);
                }
            }
            id if id == SEditBook::to_id(version) => {
                self.handle_edit_book(player, &SEditBook::read(&mut payload, &version)?);
            }
            id if id == SUseItemOn::to_id(version) => {
                let packet = SUseItemOn::read(&mut payload, &version)?;
                if regions.block(packet.position) {
                    self.handle_use_item_on(player, &packet, server)?;
                }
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
                let packet = SSpectateEntity::read(&mut payload, &version)?;
                if packet
                    .target_entity_id()
                    .is_none_or(|id| regions.entity(id))
                {
                    self.handle_spectate_entity(player, &packet);
                }
            }
            id if id == SSetCommandMinecart::to_id(version) => {
                let packet = SSetCommandMinecart::read(&mut payload, &version)?;
                if regions.entity(packet.entity_id.0) {
                    self.handle_set_command_minecart(player, &packet);
                }
            }
            id if id == SSetStructureBlock::to_id(version) => {
                let packet = SSetStructureBlock::read(&mut payload, &version)?;
                if regions.block(packet.location) {
                    self.handle_set_structure_block(player, &packet);
                }
            }
            id if id == SSetGameRule::to_id(version) => {
                self.handle_set_game_rule(player, &SSetGameRule::read(&mut payload, &version)?);
            }
            id if id == SBlockEntityTagQuery::to_id(version) => {
                let packet = SBlockEntityTagQuery::read(&mut payload, &version)?;
                if regions.block(packet.location) {
                    self.handle_block_entity_tag_query(player, &packet);
                }
            }
            id if id == SEntityTagQuery::to_id(version) => {
                let packet = SEntityTagQuery::read(&mut payload, &version)?;
                if regions.entity(packet.entity_id.0) {
                    self.handle_entity_tag_query(player, &packet);
                }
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

    #[tokio::test]
    async fn flushing_stays_suspended_until_both_world_ticks_finish()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "FlushTest")?;
        let client = player.client.java().ok_or("Expected Java client")?;
        client.suspend_flushing();
        client.suspend_flushing();
        client.resume_flushing();
        assert_eq!(client.tick_packets.flush_holds.load(Ordering::Acquire), 1);
        client.resume_flushing();
        assert_eq!(client.tick_packets.flush_holds.load(Ordering::Acquire), 0);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn late_region_packets_flush_when_the_last_region_finishes()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, mut peer) = java_sound_recipient(&server, &world, "RegionBatch")?;
        let client = player.client.java().ok_or("Expected Java client")?;
        wait_for_java_packets(&player, &mut peer).await?;
        client.suspend_flushing();
        let first = PacketBatch::new(std::iter::once(player.as_ref()));
        let second = PacketBatch::new(std::iter::once(player.as_ref()));
        assert!(client.try_enqueue_raw_packet_direct(5, &[1]));
        client.resume_flushing();
        assert!(client.try_enqueue_raw_packet_direct(5, &[2]));
        drop(first);
        let mut reader = TCPNetworkDecoder::new(peer);
        let deadline = Duration::from_secs(3);
        let before = timeout(deadline, reader.get_raw_packet()).await??;
        assert_eq!(before.payload.as_ref(), &[1]);
        assert_eq!(client.pending_bytes.load(Ordering::Acquire), 2);
        drop(second);
        let after = timeout(deadline, reader.get_raw_packet()).await??;
        assert_eq!(after.payload.as_ref(), &[2]);
        assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
        server.shutdown().await;
        Ok(())
    }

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
        saw_chunk: AtomicBool,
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
                if event.packet_id == CChunkBatchEnd::to_id(CURRENT_MC_VERSION)
                    || (event.packet_id == CChunkData::to_id(CURRENT_MC_VERSION)
                        && self.saw_chunk.swap(true, Ordering::Relaxed))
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

        let handler = Arc::new(StallChunkBatch::default());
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
        let (player, _peer) = java_sound_recipient(&server, &world, "DeferredCenter")?;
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
        server.shutdown().await;
        Ok(())
    }
}
