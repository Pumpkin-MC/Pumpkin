use pumpkin_protocol::java::client::play::{CChunkBatchEnd, CChunkBatchStart, CPlayDisconnect};
use pumpkin_world::level::SyncChunk;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::Instant;
use std::{io::Write, sync::Arc};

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
    ClientPacket, ConnectionState, PacketDecodeError, RawPacket, ServerPacket,
    codec::var_int::VarInt,
    java::{
        client::{config::CConfigDisconnect, login::CLoginDisconnect, play::CBundleDelimiter},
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
    sync::mpsc::{Receiver, Sender},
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
use outgoing::{
    ChunkBatch, ChunkBatchPacket, DISCONNECT_FLUSH_TIMEOUT, OutgoingPacket, PacketGroup,
    TickPackets, Transform, Transformed, run_outgoing_packet_writer, wait_for_write,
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

use arc_swap::ArcSwap;
use pending::PendingConnection;

use crate::entity::player::Player;
use crate::net::chunk_sender::{ChunkSendOutcome, DeliveryFailure};
use crate::net::{ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig};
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
    Transformed { packet, extras }
}

pub(super) use outgoing::ChunkFrame;
pub(crate) use outgoing::{BatchRecipients, PacketBatch, SharedRecipients};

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
    /// Flushes and callbacks count toward the command limit even without payload bytes.
    outgoing_packet_queue_send: Sender<OutgoingPacket>,
    outgoing_packet_queue_recv: Option<Receiver<OutgoingPacket>>,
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
        let (send, recv) = tokio::sync::mpsc::channel(outgoing::MAX_PENDING_COMMANDS);

        Self {
            id: pending.id,
            gameprofile,
            config: ArcSwap::from_pointee(config),
            server_address: pending.server_address,
            address: pending.address,
            connection_state: pending.connection_state,
            tick_packets: Arc::new(TickPackets::new(&pending.close_token)),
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
        self.client_vehicle_is_floating
            .store(false, Ordering::Relaxed);
        self.above_ground_vehicle_tick_count
            .store(0, Ordering::Relaxed);
    }

    /// Flushes when the last tick using this connection finishes.
    pub fn resume_flushing(&self) {
        let previous = self.tick_packets.flush_holds.try_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |holds| holds.checked_sub(1),
        );
        if previous == Ok(1) {
            self.finish_packet_tick();
        }
    }

    /// Flushes Channel even while suspended.
    pub fn flush_channel(&self) {
        self.send_ordered(OutgoingPacket::Flush, false);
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
        let mut outcome = ChunkSendOutcome::default();
        // A handler calling back into this client cannot wait for its own writer. Checked
        // before `ChunkSend` and the encoding, which the retry would repeat. Unreported
        // chunks count as deferred.
        if self.writer_busy() {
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

        let valid_chunks = ChunkSend::filter(&server, &world, chunks).await;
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
    ) -> Option<(Bytes, Option<Transform>)> {
        if self.close_token.is_cancelled() {
            return None;
        }
        self.reserve_bytes(packet_data.len())?;
        Some((packet_data, self.outgoing_transform(observe)))
    }

    /// Adds `packet_len` to the pending bytes. `None` (and the connection closed) on overflow.
    fn reserve_bytes(&self, packet_len: usize) -> Option<usize> {
        if self.tick_packets.closing.load(Ordering::Acquire) {
            return None;
        }
        if let Err(bytes) = super::try_reserve(&self.pending_bytes, packet_len) {
            self.reject_outgoing(Some(bytes));
            return None;
        }
        Some(packet_len)
    }

    pub(crate) fn reject_outgoing(&self, overflow: Option<usize>) {
        if !super::defer_disconnect(
            &self.tick_packets.closing,
            &self.close_token,
            &self.rt_handle,
        ) {
            return;
        }
        self.tick_packets.invalidate_stream();
        if let Some(bytes) = overflow {
            warn!(
                "Client {} outbound packet buffer overflow ({} bytes > {} bytes). Closing connection.",
                self.id,
                bytes,
                crate::net::MAX_PENDING_BYTES
            );
        } else if self.outgoing_packet_queue_send.is_closed() {
            warn!("Client {} outbound packet queue closed", self.id);
        } else {
            warn!(
                "Client {} exceeded the limit of {} queued commands. Closing connection.",
                self.id,
                self.outgoing_packet_queue_send.max_capacity()
            );
        }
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
            if self.reserve_bytes(data.len()).is_some() {
                self.queue_outgoing(OutgoingPacket::normal(data));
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
        self.queue_outgoing(OutgoingPacket::Data {
            data,
            reserved,
            group,
            transform: Some(transform),
            completion: None,
            chunk_batch: None,
        });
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
        let Some((packet_data, transform)) = self.reserve_pending_bytes(packet_data, true) else {
            return false;
        };
        self.queue_outgoing(OutgoingPacket::normal(packet_data).with_transform(transform))
    }

    /// Queues the start and returns a prerequisite for the rest of the batch.
    pub(super) fn try_enqueue_chunk_batch_start(&self) -> Option<Arc<ChunkBatch>> {
        let data = self.serialize_packet(&CChunkBatchStart).ok()?;
        let (data, transform) = self.reserve_pending_bytes(data, true)?;
        let batch = Arc::new(ChunkBatch::new(transform.is_none()));
        let mut packet = OutgoingPacket::normal(data);
        if transform.is_some() {
            packet = packet
                .with_transform(transform)
                .with_chunk_batch(ChunkBatchPacket::Start(batch.clone()));
        }
        self.queue_outgoing(packet).then_some(batch)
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
        self.try_enqueue_tracked(
            end,
            Some(ChunkBatchPacket::End(batch.clone(), queued)),
            None,
            false,
            || true,
        )
    }

    /// Tracks packets that can still be dropped by the writer. The result resolves to
    /// `true` once written and `false` when cancelled or skipped.
    pub(super) fn try_enqueue_packet_data_tracked(&self, packet_data: Bytes) -> Enqueued {
        self.try_enqueue_tracked(packet_data, None, None, false, || true)
    }

    pub(super) fn enqueue_chunk(
        &self,
        data: Bytes,
        batch: Option<&Arc<ChunkBatch>>,
        frame: &Arc<ChunkFrame>,
        current: impl FnOnce() -> bool,
    ) -> Enqueued {
        self.try_enqueue_tracked(
            data,
            batch.map(|batch| ChunkBatchPacket::Chunk(batch.clone())),
            Some(frame),
            false,
            current,
        )
    }

    pub(crate) fn try_enqueue_position_sync(&self, data: Bytes) -> Enqueued {
        self.try_enqueue_packet_data_tracked(data)
    }

    pub(super) fn writer_busy(&self) -> bool {
        self.writer_in_transform.load(Ordering::Acquire)
    }

    pub(super) fn enqueue_center(
        &self,
        data: Bytes,
        frame: &Arc<ChunkFrame>,
        current: impl FnOnce() -> bool,
    ) -> (Enqueued, Option<Enqueued>) {
        let start = if self.version.load() >= JavaMinecraftVersion::V_1_20_2 {
            let Some(start) = self.try_enqueue_chunk_batch_start() else {
                return (Enqueued::Dropped, None);
            };
            Some(start)
        } else {
            None
        };
        let result = self.try_enqueue_tracked(
            data,
            start
                .as_ref()
                .map(|start| ChunkBatchPacket::Chunk(start.clone())),
            Some(frame),
            true,
            current,
        );
        let end = start.map(|start| {
            self.try_enqueue_chunk_batch_end(
                &start,
                u16::from(!matches!(result, Enqueued::Dropped)),
            )
        });
        (result, end)
    }

    fn try_enqueue_tracked(
        &self,
        data: Bytes,
        batch: Option<ChunkBatchPacket>,
        frame: Option<&Arc<ChunkFrame>>,
        confirm: bool,
        current: impl FnOnce() -> bool,
    ) -> Enqueued {
        let Some((packet_data, transform)) = self.reserve_pending_bytes(data, true) else {
            return Enqueued::Dropped;
        };
        let observed = transform.is_some();
        let (mut packet, outcome) =
            if !confirm && !observed && batch.as_ref().is_none_or(ChunkBatchPacket::has_started) {
                (OutgoingPacket::normal(packet_data), Enqueued::Queued)
            } else {
                let (tx, rx) = oneshot::channel();
                (
                    OutgoingPacket::high_priority(packet_data, tx).with_transform(transform),
                    Enqueued::Tracked(rx),
                )
            };
        if !observed
            && let Some(frame) = frame
            && self.version.load() == CURRENT_MC_VERSION
            && let OutgoingPacket::Data { group, .. } = &mut packet
        {
            *group = PacketGroup::Chunk(frame.clone());
        }
        if let Some(batch) = batch {
            packet = packet.with_chunk_batch(batch);
        }
        if self.send_ordered_if(packet, true, current) {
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
        let Some((data, transform)) = self.reserve_pending_bytes(packet_data, true) else {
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
        self.queue_outgoing(OutgoingPacket::normal(data).with_transform(transform))
    }

    /// Like [`Self::try_enqueue_packet_data`] but does not fire `PacketSentEvent` for
    /// current-version clients. For packets that a plugin already observed itself.
    pub fn try_enqueue_packet_data_unobserved(&self, packet_data: Bytes) -> bool {
        let Some((packet_data, transform)) = self.reserve_pending_bytes(packet_data, false) else {
            return false;
        };
        self.queue_outgoing(OutgoingPacket::normal(packet_data).with_transform(transform))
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
        if self.reserve_bytes(packet_data.len()).is_none() {
            return false;
        }
        self.queue_outgoing(OutgoingPacket::normal(packet_data))
    }

    fn queue_outgoing(&self, packet: OutgoingPacket) -> bool {
        self.send_ordered(packet, true)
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
                debug!(
                    "Disconnect packet for client {} dropped: writer unavailable",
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
        let Some((packet, transform)) = self.reserve_pending_bytes(packet, true) else {
            return false;
        };

        let (completion_tx, completion_rx) = oneshot::channel();
        if !self.queue_outgoing(make(packet, completion_tx).with_transform(transform)) {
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

    /// Closes the connection without sending a disconnect packet. Use `kick` to send a reason.
    /// The writer has up to `DISCONNECT_FLUSH_TIMEOUT` to flush queued packets.
    pub fn close(&self) {
        self.close_token.cancel();
    }

    pub fn is_closed(&self) -> bool {
        self.tick_packets.closing.load(Ordering::Acquire) || self.close_token.is_cancelled()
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
                self.handle_move_vehicle(player, &packet, server, regions);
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
    use crate::plugin::{
        BoxFuture, EventRwHandler, api::events::EventPriority,
        player::player_respawn::PlayerRespawnEvent,
    };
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
        let first = world.packet_batch(std::iter::once(player.as_ref()));
        let second = world.packet_batch(std::iter::once(player.as_ref()));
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
        cancel_end: bool,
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
                let end = event.packet_id == CChunkBatchEnd::to_id(CURRENT_MC_VERSION);
                if end
                    || (event.packet_id == CChunkData::to_id(CURRENT_MC_VERSION)
                        && self.saw_chunk.swap(true, Ordering::Relaxed))
                {
                    self.entered.notify_one();
                    self.resume.notified().await;
                    if end && self.cancel_end {
                        event.cancelled = true;
                    }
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
    async fn a_late_chunk_ack_leaves_the_destination_batch_in_flight()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let destination = server.create_world("landing".into(), Dimension::OVERWORLD);
        let (player, mut peer) = java_sound_recipient(&server, &source, "LateAck")?;
        let center = player.get_entity().chunk_pos.load();
        source
            .level
            .insert_loaded_chunk(center, ChunkData::empty_sync(center.x, center.y));
        destination
            .level
            .insert_loaded_chunk(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        assert!(source.send_center_chunk(&player).await);
        wait_for_java_packets(&player, &mut peer).await?;
        player
            .teleport_world(destination.clone(), Vector3::new(8., 64., 8.), None, None)
            .await;
        assert!(Arc::ptr_eq(&player.world(), &destination));
        assert!(destination.send_center_chunk(&player).await);
        wait_for_java_packets(&player, &mut peer).await?;

        let client = player.client.java().ok_or("Expected Java client")?;
        let ack = SChunkBatch {
            chunks_per_tick: 9.0,
        };
        client.handle_chunk_batch(&player, &ack);
        assert_eq!(player.chunk_sender.lock().unwrap().in_flight_batches, 1);
        client.handle_chunk_batch(&player, &ack);
        assert_eq!(player.chunk_sender.lock().unwrap().in_flight_batches, 0);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancelled_batch_end_releases_its_slot_after_a_world_change()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::regional_server;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let server = regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let destination = server.create_world("landing".into(), Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &source, "CancelledEnd")?;
        let center = player.get_entity().chunk_pos.load();
        source
            .level
            .insert_loaded_chunk(center, ChunkData::empty_sync(center.x, center.y));
        destination
            .level
            .insert_loaded_chunk(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        source.level.maintain_regions_for([center]).await?;
        destination
            .level
            .maintain_regions_for([Vector2::new(0, 0)])
            .await?;
        player.chunk_sender.lock().unwrap().enqueue_chunk(center);
        let hold = Arc::new(StallChunkBatch {
            cancel_end: true,
            ..Default::default()
        });
        server
            .plugin_manager
            .register_blocking(hold.clone(), EventPriority::Normal, None);
        let deadline = Duration::from_secs(5);
        player.tick(&server);
        timeout(deadline, hold.entered.notified()).await?;
        timeout(
            deadline,
            player.teleport_world(destination.clone(), Vector3::new(8., 64., 8.), None, None),
        )
        .await?;
        assert!(Arc::ptr_eq(&player.world(), &destination));
        assert!(source.get_player_by_id(player.entity_id()).is_none());
        assert_eq!(player.chunk_sender.lock().unwrap().in_flight_batches, 1);
        hold.resume.notify_one();
        timeout(deadline, async {
            while player.chunk_sender.lock().unwrap().in_flight_batches != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        server.shutdown().await;
        Ok(())
    }

    #[derive(Default)]
    struct HoldCenter {
        calls: AtomicUsize,
        entered: Notify,
        resume: Notify,
    }

    impl EventRwHandler<ChunkSend> for HoldCenter {
        fn handle<'a>(&'a self, _: &'a Arc<Server>, _: &'a mut ChunkSend) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.calls.fetch_add(1, Ordering::Relaxed) == 0 {
                    self.entered.notify_one();
                    self.resume.notified().await;
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_enqueued_center_keeps_its_reservation_if_the_waiter_leaves()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "CenterReceipt")?;
        let center = player.get_entity().chunk_pos.load();
        world
            .level
            .insert_loaded_chunk(center, ChunkData::empty_sync(center.x, center.y));
        player.chunk_sender.lock().unwrap().enqueue_chunk(center);
        let sent = Arc::new(CountChunkSend::default());
        let hold = Arc::new(StallChunkBatch {
            saw_chunk: AtomicBool::new(true),
            cancel_end: true,
            ..Default::default()
        });
        server
            .plugin_manager
            .register_blocking(sent.clone(), EventPriority::Normal, None);
        server
            .plugin_manager
            .register_blocking(hold.clone(), EventPriority::Normal, None);
        let mut send = Box::pin(world.send_center_chunk(&player));
        let deadline = Duration::from_secs(3);
        tokio::select! {
            result = &mut send => panic!("center finished before the writer: {result}"),
            entered = timeout(deadline, hold.entered.notified()) => entered?,
        }
        drop(send);
        player.tick(&server);
        hold.resume.notify_one();
        timeout(deadline, hold.entered.notified()).await?;
        assert_eq!(player.chunk_sender.lock().unwrap().in_flight_batches, 1);
        timeout(deadline, async {
            while !player.chunk_sender.lock().unwrap().is_chunk_ready(&center) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        hold.resume.notify_one();
        timeout(deadline, async {
            while player.chunk_sender.lock().unwrap().in_flight_batches != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        player.tick(&server);
        assert_eq!(sent.0.load(Ordering::Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_tick_cannot_repeat_a_center_send_and_can_retry_after_cancellation()
    -> Result<(), Box<dyn std::error::Error>> {
        for cancel in [false, true] {
            let folder = tempfile::tempdir()?;
            let server = server(&folder).await?;
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            let (player, _peer) = java_sound_recipient(&server, &world, "CenterHold")?;
            let center = player.get_entity().chunk_pos.load();
            world
                .level
                .insert_loaded_chunk(center, ChunkData::empty_sync(center.x, center.y));
            player.chunk_sender.lock().unwrap().enqueue_chunk(center);
            let handler = Arc::new(HoldCenter::default());
            server
                .plugin_manager
                .register_blocking(handler.clone(), EventPriority::Normal, None);
            let send = tokio::spawn({
                let world = world.clone();
                let player = player.clone();
                async move { world.send_center_chunk(&player).await }
            });
            let deadline = Duration::from_secs(3);
            timeout(deadline, handler.entered.notified()).await?;
            player.tick(&server);
            assert_eq!(handler.calls.load(Ordering::Relaxed), 1);
            if cancel {
                send.abort();
                assert!(send.await.unwrap_err().is_cancelled());
            } else {
                handler.resume.notify_one();
                assert!(timeout(deadline, send).await??);
            }
            player.tick(&server);
            assert_eq!(
                handler.calls.load(Ordering::Relaxed),
                1 + usize::from(cancel)
            );
            assert!(player.chunk_sender.lock().unwrap().is_chunk_ready(&center));
            server.shutdown().await;
        }
        Ok(())
    }

    #[derive(Default)]
    struct HoldRespawn {
        entered: Notify,
        resume: Notify,
    }

    impl EventRwHandler<PlayerRespawnEvent> for HoldRespawn {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut PlayerRespawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.entered.notify_one();
                self.resume.notified().await;
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn changing_view_distance_during_respawn_keeps_terrain_after_the_dimension_change()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::{read_java_packets_through_marker, regional_server};
        use pumpkin_protocol::java::client::play::{CCenterChunk, CRespawn};
        use pumpkin_util::math::position::BlockPos;

        let folder = tempfile::tempdir()?;
        let server = regional_server(&folder).await?;
        let source = server.create_world("nether".into(), Dimension::THE_NETHER);
        let destination = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, peer) = java_sound_recipient(&server, &source, "RespawnView")?;
        let client = player.client.java().ok_or("Expected Java client")?;
        let center = Vector2::new(0, 0);
        let neighbor = Vector2::new(1, 0);
        for pos in [center, neighbor] {
            destination
                .level
                .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        assert!(player.set_respawn_point(
            Dimension::OVERWORLD,
            BlockPos::new(8, 64, 8),
            0.0,
            0.0,
            true,
        ));
        player.living_entity.health.store(0.0);
        let hold = Arc::new(HoldRespawn::default());
        server
            .plugin_manager
            .register_blocking(hold.clone(), EventPriority::Normal, None);
        let respawn = tokio::spawn({
            let player = player.clone();
            async move { source.respawn_player(&player, false).await }
        });

        let deadline = Duration::from_secs(5);
        timeout(deadline, hold.entered.notified()).await?;
        assert!(Arc::ptr_eq(&player.world(), &destination));
        let settings = SClientInformationPlay {
            locale: "en_us",
            view_distance: 2,
            chat_mode: VarInt(0),
            chat_colors: true,
            skin_parts: 0x7f,
            main_hand: VarInt(1),
            text_filtering: false,
            server_listing: false,
        };
        let mut payload = Vec::new();
        settings.write_packet_data(&mut payload, &CURRENT_MC_VERSION)?;
        player.inbound_packets.push(RawPacket {
            id: SClientInformationPlay::to_id(CURRENT_MC_VERSION),
            payload: payload.into(),
        });
        timeout(deadline, server.tick_players_and_network()).await??;
        assert_eq!(player.config.load().view_distance.get(), 2);
        assert!(client.try_send_packet(&CKeepAlive::new(71)));
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let before = read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 71).await?;
        hold.resume.notify_one();
        timeout(deadline, respawn).await??;
        timeout(deadline, server.tick_players_and_network()).await??;
        assert!(client.try_send_packet(&CKeepAlive::new(72)));
        let mut after =
            read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 72).await?;
        assert!(
            after
                .iter()
                .any(|p| p.id == CChunkBatchEnd::to_id(CURRENT_MC_VERSION))
        );
        client.handle_chunk_batch(
            &player,
            &SChunkBatch {
                chunks_per_tick: 9.0,
            },
        );
        timeout(deadline, server.tick_players_and_network()).await??;
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        after.extend(read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 73).await?);

        let terrain = |packet: &RawPacket| {
            packet.id == CCenterChunk::to_id(CURRENT_MC_VERSION)
                || packet.id == CChunkData::to_id(CURRENT_MC_VERSION)
        };
        assert!(!before.iter().any(terrain));
        let index = after
            .iter()
            .position(|p| p.id == CRespawn::to_id(CURRENT_MC_VERSION))
            .ok_or("missing respawn")?;
        assert!(!after[..index].iter().any(terrain));
        let mut chunks = Vec::new();
        for packet in &after[index + 1..] {
            if packet.id == CChunkData::to_id(CURRENT_MC_VERSION) {
                let mut data = packet.payload.as_ref();
                chunks.push(Vector2::new(data.get_i32_be()?, data.get_i32_be()?));
            }
        }
        assert_eq!(chunks.first(), Some(&center));
        assert!(chunks.contains(&neighbor));
        assert_eq!(player.watched_section.load().view_distance.get(), 2);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stale_center_cannot_follow_a_respawn_to_the_writer()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let destination = server.create_world("another".into(), Dimension::OVERWORLD);
        let (player, peer) = java_sound_recipient(&server, &world, "CenterChange")?;
        let center = player.get_entity().chunk_pos.load();
        for target in [&world, &destination] {
            target
                .level
                .insert_loaded_chunk(center, ChunkData::empty_sync(center.x, center.y));
        }
        let handler = Arc::new(HoldCenter::default());
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);
        let pending = tokio::spawn({
            let world = world.clone();
            let player = player.clone();
            async move { world.send_center_chunk(&player).await }
        });
        let deadline = Duration::from_secs(3);
        timeout(deadline, handler.entered.notified()).await?;
        player
            .teleport_world(
                destination.clone(),
                Vector3::new(
                    f64::from(center.x * 16) + 0.5,
                    64.,
                    f64::from(center.y * 16) + 0.5,
                ),
                None,
                None,
            )
            .await;
        assert!(Arc::ptr_eq(&player.world(), &destination));
        handler.resume.notify_one();
        assert!(!timeout(deadline, pending).await??);
        let client = player.client.java().ok_or("Expected Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(71)));
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let packets =
            read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 71).await?;
        assert!(
            packets
                .iter()
                .all(|packet| packet.id != CChunkData::to_id(CURRENT_MC_VERSION))
        );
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
        assert_eq!(player.chunk_sender.lock().unwrap().in_flight_batches, 0);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_empty_center_batch_still_needs_its_own_ack()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, mut peer) = java_sound_recipient(&server, &world, "EmptyCenter")?;
        let pos = player.get_entity().chunk_pos.load();
        world
            .level
            .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
        let handler = Arc::new(CenterChunkHandler {
            entered: Notify::new(),
            resume: Notify::new(),
            cancel_chunk: AtomicBool::new(true),
        });
        server
            .plugin_manager
            .register_blocking(handler, EventPriority::Normal, None);
        assert!(world.send_center_chunk(&player).await);
        wait_for_java_packets(&player, &mut peer).await?;
        let accepted = {
            let mut sender = player.chunk_sender.lock().unwrap();
            assert!(!sender.is_chunk_sent(&pos));
            assert_eq!(sender.in_flight_batches, 1);
            [
                sender.on_batch_acknowledged(9.0),
                sender.on_batch_acknowledged(9.0),
            ]
        };
        assert_eq!(accepted, [true, false]);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_published_center_is_sent_once_and_a_replacement_is_sent_again()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "CenterOffer")?;
        let pos = player.get_entity().chunk_pos.load();
        player
            .watched_section
            .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
                pos,
                std::num::NonZero::new(3).unwrap(),
            ));
        player.chunk_sender.lock().unwrap().enqueue_chunk(pos);
        let sends = Arc::new(CountChunkSend::default());
        server
            .plugin_manager
            .register_blocking(sends.clone(), EventPriority::Normal, None);
        let first = ChunkData::empty_sync(pos.x, pos.y);
        world.level.insert_loaded_chunk(pos, first.clone());
        world.level.chunk_listener.process_new_chunk(pos, &first);
        assert!(world.send_center_chunk(&player).await);
        assert_eq!(player.chunk_sender.lock().unwrap().in_flight_batches, 1);
        player.chunk_send_epoch.fetch_add(1, Ordering::Relaxed);
        player.tick(&server);
        assert_eq!(sends.0.load(Ordering::Relaxed), 1);
        let replacement = ChunkData::empty_sync(pos.x, pos.y);
        world.level.insert_loaded_chunk(pos, replacement.clone());
        world
            .level
            .chunk_listener
            .process_new_chunk(pos, &replacement);
        player.tick(&server);
        assert_eq!(sends.0.load(Ordering::Relaxed), 1);
        assert!(
            player
                .chunk_sender
                .lock()
                .unwrap()
                .on_batch_acknowledged(9.0)
        );
        player.tick(&server);
        assert_eq!(sends.0.load(Ordering::Relaxed), 2);
        world.level.chunk_listener.process_new_chunk(pos, &first);
        player
            .chunk_sender
            .lock()
            .unwrap()
            .on_batch_acknowledged(9.0);
        player.tick(&server);
        assert_eq!(sends.0.load(Ordering::Relaxed), 2);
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
