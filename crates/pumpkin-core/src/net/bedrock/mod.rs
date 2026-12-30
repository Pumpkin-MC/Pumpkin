use pumpkin_inventory::sync_handler::ScreenUpdateContext;
pub mod nethernet;
pub mod play;
pub(crate) mod recipe;
use crossbeam::atomic::AtomicCell;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{Cursor, Error, Write},
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::Instant,
};

use tracing::{debug, error, warn};

use bytes::Bytes;
use pumpkin_config::networking::compression::CompressionInfo;
use pumpkin_protocol::{
    BClientPacket, PacketDecodeError, RawPacket,
    bedrock::{
        BEDROCK_GAME_PACKET, SubClient,
        client::{
            client_cache_miss_response::{CClientCacheMissResponse, MissingBlobData},
            disconnect::CDisconnect,
            move_actor_absolute::CMoveActorAbsolute,
            move_actor_delta::CMoveActorDelta,
            move_player::CMovePlayer,
            set_actor_motion::CSetActorMotion,
            set_time::CSetTime,
        },
        network_stack_latency::NetworkStackLatency,
        packet_decoder::BedrockBatchDecoder,
        packet_encoder::BedrockBatchEncoder,
        server::{
            actor_event::SActorEvent,
            animate::SAnimate,
            block_actor_data::SBlockActorData,
            block_pick_request::SBlockPickRequest,
            client_cache_blob_status::SClientCacheBlobStatus,
            client_cache_status::SClientCacheStatus,
            client_movement_prediction_sync::SClientMovementPredictionSync,
            command_request::SCommandRequest,
            container_close::SContainerClose,
            cursor_item_drag::SCursorItemDrag,
            disconnect::SDisconnect,
            emote::SEmote,
            emote_list::SEmoteList,
            interact::SInteract,
            inventory_transaction::SInventoryTransaction,
            item_stack_request::SItemStackRequest,
            loading_screen::SLoadingScreen,
            login::SLogin,
            matchmaking_cancel::SMatchmakingCancel,
            mob_equipment::SMobEquipment,
            modal_form_response::SModalFormResponse,
            packet_violation_warning::SPacketViolationWarning,
            player_action::{PlayerActionType, SPlayerAction},
            player_auth_input::SPlayerAuthInput,
            player_hotbar::SPlayerHotbar,
            register_audio_content::SRegisterAudioContent,
            request_ability::SRequestAbility,
            request_chunk_radius::SRequestChunkRadius,
            request_network_settings::SRequestNetworkSettings,
            resource_pack_chunk_request::SResourcePackChunkRequest,
            resource_pack_client_response::SResourcePackClientResponse,
            respawn::SRespawn,
            set_local_player_as_initialized::SSetLocalPlayerAsInitialized,
            set_player_inventory_options::SSetPlayerInventoryOptions,
            show_credits::SShowCredits,
            stonecutter_set_recipe::SStonecutterSetRecipe,
            sub_client_login::SSubClientLogin,
            text::SText,
        },
    },
    codec::{var_int::VarInt, var_ulong::VarULong},
    packet::Packet,
    serial::{PacketRead, PacketReadSlice, PacketWrite},
};
use tokio::{
    sync::mpsc::{
        Receiver, Sender, UnboundedReceiver, UnboundedSender,
        error::{TryRecvError, TrySendError},
    },
    sync::{Mutex, RwLock, oneshot},
    task::JoinHandle,
};

use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub mod blob_cache;
pub mod level_chunk;
pub mod login;
pub mod versions;
use self::level_chunk::CLevelChunk;
use self::nethernet::NetherNetSession;
use crate::{
    entity::{EntityBase, player::Player},
    net::{
        ClientPlatform, DisconnectReason, MAX_PENDING_BYTES, PacketHandlerResult,
        PacketRateLimiter,
        chunk_sender::{ChunkSendOutcome, DeliveryFailure},
        decrement_pending_bytes,
    },
    plugin::{
        api::events::world::chunk_send::ChunkSend,
        server::packet::{
            BedrockConnectionPacketReceivedEvent, BedrockConnectionPacketSentEvent, PacketSentEvent,
        },
    },
    server::Server,
};
use arc_swap::ArcSwap;
use pumpkin_protocol::{bedrock::server::login::ClientData, codec::var_uint::VarUInt};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::version::BedrockMinecraftVersion;
use pumpkin_world::{CURRENT_BEDROCK_MC_PROTOCOL, level::SyncChunk};
pub use versions::BedrockVersions;

tokio::task_local! {
    static PACKET_WRITER: u64;
}

/// Identifies the Bedrock writer awaiting the current packet callback.
#[must_use]
pub fn current_packet_writer() -> Option<u64> {
    PACKET_WRITER.try_with(|writer| *writer).ok()
}

/// Restores the writer identity when a Wasm packet callback calls back into the server.
pub async fn scope_packet_writer<T>(writer: u64, operation: impl Future<Output = T>) -> T {
    PACKET_WRITER.scope(writer, operation).await
}

pub struct OutgoingPacket {
    pub data: Bytes,
    pub target_sub_client: SubClient,
    pub sender_client_id: u64,
    pub completion: Option<oneshot::Sender<()>>,
    event_recipient: Option<std::sync::Weak<BedrockClient>>,
}

impl OutgoingPacket {
    pub const fn normal(data: Bytes, target_sub_client: SubClient, sender_client_id: u64) -> Self {
        Self {
            data,
            target_sub_client,
            sender_client_id,
            completion: None,
            event_recipient: None,
        }
    }

    pub const fn priority(
        data: Bytes,
        target_sub_client: SubClient,
        sender_client_id: u64,
        completion: oneshot::Sender<()>,
    ) -> Self {
        Self {
            data,
            target_sub_client,
            sender_client_id,
            completion: Some(completion),
            event_recipient: None,
        }
    }
}

/// Active resource pack staged for chunk streaming to this client.
#[derive(Clone)]
pub struct BedrockStreamingPack {
    pub pack_id: String,
    pub chunk_size: u32,
    pub chunk_count: u32,
    pub total_size: u64,
    pub data: Arc<Vec<u8>>,
}

type TranslatedPacket = (Option<Bytes>, Vec<Bytes>);

/// Frames a raw Bedrock packet as `VarUInt(packet_id) + payload` for the outgoing queue.
#[must_use]
pub fn frame_raw_packet(packet_id: i32, payload: &[u8]) -> Option<Bytes> {
    let id = u16::try_from(packet_id).ok()?;
    let id_varint = VarUInt(u32::from(id));
    let mut buf = Vec::with_capacity(id_varint.written_size() + payload.len());
    id_varint.write(&mut buf).ok()?;
    buf.extend_from_slice(payload);
    Some(Bytes::from(buf))
}

/// Splits an internal `VarUInt(packet_id) + payload` buffer back into `(packet_id, payload)`.
#[must_use]
pub fn split_raw_packet(packet_data: &Bytes) -> Option<(u16, Bytes)> {
    let mut reader = &packet_data[..];
    let packet_id = VarUInt::read(&mut reader).ok()?.0;
    let packet_id = u16::try_from(packet_id).ok()?;
    let payload = packet_data.slice(packet_data.len() - reader.len()..);
    Some((packet_id, payload))
}

pub(crate) type TemporaryListEntries = std::sync::Mutex<HashMap<uuid::Uuid, Arc<()>>>;

fn bedrock_teleport_position(
    packet: &Bytes,
    rider: VarULong,
) -> Option<pumpkin_util::math::vector3::Vector3<f32>> {
    use pumpkin_util::math::vector3::Vector3;

    let (id, payload) = split_raw_packet(packet)?;
    let mut payload = payload.as_ref();
    if i32::from(id) != CMovePlayer::PACKET_ID || VarULong::read(&mut payload).ok()?.0 != rider.0 {
        return None;
    }
    let position = Vector3::<f32>::read(&mut payload).ok()?;
    for _ in 0..3 {
        f32::read(&mut payload).ok()?;
    }
    (u8::read(&mut payload).ok()? == CMovePlayer::MODE_TELEPORT).then_some(position)
}

fn inventory_update_scope(data: &Bytes) -> Option<super::InventoryUpdateScope> {
    use super::InventoryUpdateScope::{Content, Cursor, Property, Slot};
    use pumpkin_protocol::{
        bedrock::client::{
            container_set_data::CContainerSetData, inventory_content::CInventoryContent,
            inventory_slot::CInventorySlot,
        },
        bedrock::network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
        serial::PacketRead,
    };

    let (id, payload) = split_raw_packet(data)?;
    let id = i32::from(id);
    let mut payload = payload.as_ref();
    if id == CContainerSetData::PACKET_ID {
        return Some(Property {
            window: i32::from(u8::read(&mut payload).ok()?),
            property: VarInt::read(&mut payload).ok()?.0,
        });
    }
    if id == CInventoryContent::PACKET_ID || id == CInventorySlot::PACKET_ID {
        let window = i32::try_from(VarUInt::read(&mut payload).ok()?.0).ok()?;
        if id == CInventorySlot::PACKET_ID {
            let slot = i32::try_from(VarUInt::read(&mut payload).ok()?.0).ok()?;
            if window == 59
                && Option::<FullContainerName>::read(&mut payload).is_ok_and(|name| {
                    name.is_some_and(|name| name.container_name == ContainerName::Cursor)
                })
            {
                return Some(Cursor);
            }
            return Some(Slot { window, slot });
        }
        if window == 59
            && VarUInt::read(&mut payload).is_ok_and(|count| count.0 == 1)
            && NetworkItemStackDescriptor::read(&mut payload).is_ok()
            && FullContainerName::read(&mut payload)
                .is_ok_and(|name| name.container_name == ContainerName::Cursor)
        {
            return Some(Cursor);
        }
        return Some(Content {
            window,
            includes_cursor: false,
        });
    }
    None
}

#[derive(Clone, Copy)]
enum TeleportDelivery {
    RetryArrival(u64),
    Sent(u64),
}

pub struct BedrockClient {
    pub id: u64,
    /// Sub-client slot (`Main` for the primary player, `SubClient0..=2` for split-screen players).
    pub sub_client_id: SubClient,
    /// Primary client that owns the underlying `NetherNetSession` when this is a sub-client.
    parent: Option<std::sync::Weak<Self>>,
    /// Active split-screen sub-clients multiplexed over this connection (main client only).
    sub_clients: std::sync::Mutex<HashMap<SubClient, Arc<Self>>>,
    /// Sub-client UUIDs currently mid-teardown until their final save completes (main client only).
    saving_sub_clients: std::sync::Mutex<HashSet<uuid::Uuid>>,
    pending_actor_removals: std::sync::Mutex<HashSet<i32>>,
    pub(crate) temporary_list_entries: TemporaryListEntries,
    /// Serializes sub-client admission (`can_complete_login` + `add_player`) on this connection.
    sub_client_login_lock: Mutex<()>,
    session: Arc<NetherNetSession>,
    /// The client's IP address.
    pub address: SocketAddr,
    pub player: ArcSwap<Option<Arc<Player>>>,
    pub protocol_version: AtomicU32,
    pub version: AtomicCell<BedrockMinecraftVersion>,
    pub client_data: ArcSwap<Option<Arc<ClientData>>>,
    server: std::sync::Weak<Server>,
    /// All Bedrock clients
    /// This list is used to remove the client if the connection gets closed
    pub be_clients: Arc<Mutex<HashMap<SocketAddr, Arc<Self>>>>,

    tasks: TaskTracker,
    rt_handle: tokio::runtime::Handle,
    outgoing_packet_queue_send: UnboundedSender<OutgoingPacket>,
    /// FIFO queue of serialized packets for the network
    outgoing_packet_queue_recv: Mutex<Option<UnboundedReceiver<OutgoingPacket>>>,
    writer_id: u64,
    writer_callback: Arc<Mutex<()>>,

    /// Tracks total buffered payload bytes in the outgoing queues.
    pub pending_bytes: Arc<AtomicUsize>,

    /// The packet encoder for outgoing packets.
    network_writer: Arc<RwLock<BedrockBatchEncoder>>,
    /// The packet decoder for incoming packets.
    network_reader: Mutex<BedrockBatchDecoder>,

    /// The next form ID to use for custom forms.
    pub next_form_id: AtomicU32,
    pub inventory_opened: AtomicBool,
    /// Last processed `PlayerAuthInput` tick. Motion for the own player must carry it.
    pub input_tick: AtomicU64,
    /// Client predicted velocity from the last `PlayerAuthInput`. Pushes build on it.
    pub client_delta: AtomicCell<pumpkin_util::math::vector3::Vector3<f64>>,
    /// World age of the last server motion sent to the own player.
    pub own_motion_age: AtomicCell<i64>,
    /// `PlayerAuthInput` tick tagged on that last own-player `SetActorMotion`.
    pub own_motion_tick: AtomicU64,
    /// Push velocity the client carries from the server's motions.
    pub push_residual: std::sync::Mutex<crate::entity::player::client_push::PushResidual>,
    /// Ids and send times of unanswered `NetworkStackLatency` probes, oldest first.
    pending_latencies: std::sync::Mutex<VecDeque<(u64, Instant)>>,
    next_latency_id: AtomicU64,
    last_latency_send: AtomicCell<Instant>,
    /// Inputs since the last teleport without handling it. Resent past a threshold.
    pub teleport_unconfirmed_inputs: AtomicU32,
    /// Only a queued teleport owns the transmitted position. Access under `awaiting_teleport`.
    teleport_delivery: AtomicCell<Option<(VarInt, TeleportDelivery)>>,
    /// Network position of the last own teleport `MovePlayer`, which the client must reach.
    pub teleport_sent_pos: AtomicCell<pumpkin_util::math::vector3::Vector3<f32>>,
    /// Separate from normal vitals caching so the first rejected use always gets corrected.
    last_food_rejection_tick: AtomicCell<Option<i32>>,
    pub client_cache_supported: AtomicBool,
    /// The dynamic stonecutter recipes last sent to the client.
    pub(crate) stonecutter_recipes: ArcSwap<Box<[pumpkin_data::bedrock_recipe::StonecutterRecipe]>>,
    pub blob_cache: std::sync::Mutex<blob_cache::BlobCache>,
    pub streaming_packs: std::sync::Mutex<HashMap<String, BedrockStreamingPack>>,
    /// An notifier that is triggered when this client is closed.
    close_token: CancellationToken,
    last_seen: Arc<AtomicCell<std::time::Instant>>,
    incoming_game_packet_send: Sender<RawPacket>,
    incoming_game_packet_recv: Mutex<Option<Receiver<RawPacket>>>,
    /// Packet rate limiter for incoming client packets.
    pub packet_limiter: PacketRateLimiter,
}

const fn action_targets_block(action: PlayerActionType) -> bool {
    matches!(
        action,
        PlayerActionType::StartDestroyBlock
            | PlayerActionType::CreativeDestroyBlock
            | PlayerActionType::ContinueDestroyBlock
            | PlayerActionType::PredictDestroyBlock
            | PlayerActionType::StopDestroyBlock
    )
}

impl BedrockClient {
    #[cfg(test)]
    pub(crate) async fn test_outgoing_queue(
        server: &Arc<Server>,
    ) -> Result<(Arc<Self>, UnboundedReceiver<OutgoingPacket>), Box<dyn std::error::Error>> {
        let address = "127.0.0.1:0".parse()?;
        let session = nethernet::test_session(address).await?;
        let client = Self::new(
            0,
            session,
            address,
            Arc::new(Mutex::new(HashMap::new())),
            PacketRateLimiter::new(false, 0.0, 0.0),
            Arc::downgrade(server),
        );
        let receiver = client
            .outgoing_packet_queue_recv
            .lock()
            .await
            .take()
            .ok_or("Missing outgoing queue")?;
        Ok((Arc::new(client), receiver))
    }

    #[must_use]
    pub fn new(
        id: u64,
        session: Arc<NetherNetSession>,
        address: SocketAddr,
        be_clients: Arc<Mutex<HashMap<SocketAddr, Arc<Self>>>>,
        packet_limiter: PacketRateLimiter,
        server: std::sync::Weak<Server>,
    ) -> Self {
        let (send, recv) = tokio::sync::mpsc::unbounded_channel();
        let (incoming_send, incoming_recv) = tokio::sync::mpsc::channel(4096);
        let rt_handle = tokio::runtime::Handle::current();
        Self {
            id,
            sub_client_id: SubClient::Main,
            parent: None,
            sub_clients: std::sync::Mutex::new(HashMap::new()),
            saving_sub_clients: std::sync::Mutex::new(HashSet::new()),
            pending_actor_removals: std::sync::Mutex::default(),
            temporary_list_entries: std::sync::Mutex::default(),
            sub_client_login_lock: Mutex::new(()),
            session,
            player: ArcSwap::new(Arc::new(None)),
            address,
            protocol_version: AtomicU32::new(0),
            version: AtomicCell::new(BedrockMinecraftVersion::Unknown),
            client_data: ArcSwap::new(Arc::new(None)),
            server,
            be_clients,
            network_writer: Arc::new(RwLock::new(BedrockBatchEncoder::new())),
            network_reader: Mutex::new(BedrockBatchDecoder::new()),
            tasks: TaskTracker::new(),
            rt_handle,
            outgoing_packet_queue_send: send,
            outgoing_packet_queue_recv: Mutex::new(Some(recv)),
            writer_id: id,
            writer_callback: Arc::new(Mutex::new(())),
            pending_bytes: Arc::new(AtomicUsize::new(0)),
            next_form_id: AtomicU32::new(0),
            inventory_opened: AtomicBool::new(false),
            input_tick: AtomicU64::new(0),
            client_delta: AtomicCell::new(pumpkin_util::math::vector3::Vector3::default()),
            own_motion_age: AtomicCell::new(i64::MIN),
            own_motion_tick: AtomicU64::new(0),
            push_residual: std::sync::Mutex::default(),
            pending_latencies: std::sync::Mutex::new(VecDeque::new()),
            next_latency_id: AtomicU64::new(1),
            last_latency_send: AtomicCell::new(Instant::now()),
            teleport_unconfirmed_inputs: AtomicU32::new(0),
            teleport_delivery: AtomicCell::new(None),
            teleport_sent_pos: AtomicCell::new(pumpkin_util::math::vector3::Vector3::default()),
            last_food_rejection_tick: AtomicCell::new(None),
            client_cache_supported: AtomicBool::new(false),
            blob_cache: std::sync::Mutex::new(blob_cache::BlobCache::new()),
            stonecutter_recipes: ArcSwap::default(),
            streaming_packs: std::sync::Mutex::new(HashMap::new()),
            close_token: CancellationToken::new(),
            last_seen: Arc::new(AtomicCell::new(std::time::Instant::now())),
            incoming_game_packet_send: incoming_send,
            incoming_game_packet_recv: Mutex::new(Some(incoming_recv)),
            packet_limiter,
        }
    }

    /// Returns `true` if this client represents a split-screen sub-client (`SubClient0..=2`).
    #[must_use]
    pub const fn is_sub_client(&self) -> bool {
        self.sub_client_id.is_sub_client()
    }

    fn new_sub_client(
        self: &Arc<Self>,
        sub_client_id: SubClient,
        server: &Arc<Server>,
    ) -> Arc<Self> {
        static NEXT_SUB_CLIENT_ID: AtomicU64 = AtomicU64::new(1 << 62);
        let id = NEXT_SUB_CLIENT_ID.fetch_add(1, Ordering::Relaxed);
        let (incoming_send, incoming_recv) = tokio::sync::mpsc::channel(4096);
        let packet_limiter = PacketRateLimiter::from_config(
            &server.advanced_config.networking.bedrock.packet_limiter,
        );
        Arc::new(Self {
            id,
            sub_client_id,
            parent: Some(Arc::downgrade(self)),
            sub_clients: std::sync::Mutex::new(HashMap::new()),
            saving_sub_clients: std::sync::Mutex::new(HashSet::new()),
            pending_actor_removals: std::sync::Mutex::default(),
            temporary_list_entries: std::sync::Mutex::default(),
            sub_client_login_lock: Mutex::new(()),
            session: self.session.clone(),
            player: ArcSwap::new(Arc::new(None)),
            address: self.address,
            protocol_version: AtomicU32::new(self.protocol_version.load(Ordering::Relaxed)),
            version: AtomicCell::new(self.version.load()),
            client_data: ArcSwap::new(Arc::new(None)),
            server: self.server.clone(),
            be_clients: self.be_clients.clone(),
            network_writer: self.network_writer.clone(),
            network_reader: Mutex::new(BedrockBatchDecoder::new()),
            tasks: TaskTracker::new(),
            rt_handle: self.rt_handle.clone(),
            outgoing_packet_queue_send: self.outgoing_packet_queue_send.clone(),
            outgoing_packet_queue_recv: Mutex::new(None),
            writer_id: self.writer_id,
            writer_callback: Arc::clone(&self.writer_callback),
            pending_bytes: self.pending_bytes.clone(),
            next_form_id: AtomicU32::new(0),
            inventory_opened: AtomicBool::new(false),
            input_tick: AtomicU64::new(0),
            client_delta: AtomicCell::new(pumpkin_util::math::vector3::Vector3::default()),
            own_motion_age: AtomicCell::new(i64::MIN),
            own_motion_tick: AtomicU64::new(0),
            push_residual: std::sync::Mutex::default(),
            pending_latencies: std::sync::Mutex::new(VecDeque::new()),
            next_latency_id: AtomicU64::new(1),
            last_latency_send: AtomicCell::new(Instant::now()),
            teleport_unconfirmed_inputs: AtomicU32::new(0),
            teleport_delivery: AtomicCell::new(None),
            teleport_sent_pos: AtomicCell::new(pumpkin_util::math::vector3::Vector3::default()),
            last_food_rejection_tick: AtomicCell::new(None),
            client_cache_supported: AtomicBool::new(false),
            blob_cache: std::sync::Mutex::new(blob_cache::BlobCache::new()),
            stonecutter_recipes: ArcSwap::default(),
            streaming_packs: std::sync::Mutex::new(HashMap::new()),
            close_token: CancellationToken::new(),
            last_seen: self.last_seen.clone(),
            incoming_game_packet_send: incoming_send,
            incoming_game_packet_recv: Mutex::new(Some(incoming_recv)),
            packet_limiter,
        })
    }

    pub async fn get_packet(&self) -> Option<RawPacket> {
        let mut guard = self.incoming_game_packet_recv.lock().await;
        let recv = guard.as_mut()?;
        tokio::select! {
            () = self.await_close_interrupt() => None,
            packet = recv.recv() => packet,
        }
    }

    pub fn start_outgoing_packet_task(self: &Arc<Self>) {
        const MAX_BATCH_SIZE: usize = 64;

        let client = self.clone();
        self.spawn_task(async move {
            let Some(mut packet_receiver) = client.outgoing_packet_queue_recv.lock().await.take()
            else {
                return;
            };
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(100));

            loop {
                let recv_result = tokio::select! {
                    biased;
                    res = packet_receiver.recv() => res,
                    _ = interval.tick() => {
                        if !client.tick_connection().await {
                            break;
                        }
                        continue;
                    }
                    () = client.close_token.cancelled() => {
                        packet_receiver.try_recv().ok()
                    }
                };

                let Some(packet) = recv_result else {
                    break;
                };

                let mut packet_batch = Vec::with_capacity(MAX_BATCH_SIZE);
                packet_batch.push(packet);

                while packet_batch.len() < MAX_BATCH_SIZE {
                    match packet_receiver.try_recv() {
                        Ok(packet) => packet_batch.push(packet),
                        Err(TryRecvError::Disconnected | TryRecvError::Empty) => break,
                    }
                }

                let mut wire_buf = Vec::new();
                for packet in packet_batch {
                    let packet_len = packet.data.len();
                    let (data, extras) = client.prepare_queued_packet(&packet).await;
                    for data in data.into_iter().chain(extras) {
                        let extra_bytes = data.len().saturating_sub(packet_len);
                        if extra_bytes != 0 && client.reserve_bytes(extra_bytes).is_none() {
                            break;
                        }
                        let written = client
                            .write_outgoing_packet(&packet, &data, &mut wire_buf)
                            .await;
                        if extra_bytes != 0 {
                            decrement_pending_bytes(&client.pending_bytes, extra_bytes);
                        }
                        if !written {
                            decrement_pending_bytes(&client.pending_bytes, packet_len);
                            client.close().await;
                            return;
                        }
                    }
                    decrement_pending_bytes(&client.pending_bytes, packet_len);
                    if let Some(completion) = packet.completion {
                        let _ = completion.send(());
                    }
                }
            }
        });
    }

    async fn prepare_queued_packet(&self, packet: &OutgoingPacket) -> TranslatedPacket {
        let data = packet.data.clone();
        let Some(recipient) = &packet.event_recipient else {
            return (Some(data), Vec::new());
        };
        let Some(recipient) = recipient.upgrade().filter(|client| !client.is_closed()) else {
            return (None, Vec::new());
        };
        let Some((server, event, current_version)) = recipient.prepare_play_sent_event(&data, true)
        else {
            return (Some(data), Vec::new());
        };
        let callback = self.writer_callback.lock().await;
        let event =
            scope_packet_writer(self.writer_id, server.plugin_manager.fire(&server, event)).await;
        drop(callback);
        Self::finish_play_sent_event(data, &event, current_version)
    }

    async fn write_outgoing_packet(
        &self,
        packet: &OutgoingPacket,
        data: &Bytes,
        wire_buf: &mut Vec<u8>,
    ) -> bool {
        let Some((packet_id, payload)) = split_raw_packet(data) else {
            warn!(
                "Dropping malformed outgoing Bedrock packet for {}",
                self.address
            );
            return true;
        };
        if self.should_skip_stale_sub_client_packet(packet, packet_id) {
            return true;
        }

        wire_buf.clear();
        let encode_res = self.network_writer.read().await.write_game_packet(
            packet_id,
            SubClient::Main,
            packet.target_sub_client,
            &payload,
            &mut *wire_buf,
        );
        if let Err(error) = encode_res {
            error!(
                "Failed to encode Bedrock packet {packet_id} for {}: {error}",
                self.address
            );
            return true;
        }
        let Some(data) = wire_buf.strip_prefix(&[BEDROCK_GAME_PACKET]) else {
            return true;
        };
        if let Err(error) = self.session.send(Bytes::copy_from_slice(data)).await {
            warn!(
                "Failed to send NetherNet packet to {}: {error}",
                self.address
            );
            return false;
        }
        true
    }

    fn should_skip_stale_sub_client_packet(&self, packet: &OutgoingPacket, packet_id: u16) -> bool {
        if !packet.target_sub_client.is_sub_client() {
            return false;
        }
        let subs = self
            .sub_clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        subs.get(&packet.target_sub_client).map_or_else(
            || i32::from(packet_id) != CDisconnect::PACKET_ID && packet.sender_client_id != self.id,
            |active| active.id != packet.sender_client_id,
        )
    }

    async fn tick_connection(&self) -> bool {
        if self.last_seen.load().elapsed() > std::time::Duration::from_secs(10) {
            debug!("Bedrock client {} timed out", self.address);
            self.close().await;
            return false;
        }
        true
    }

    pub async fn process_nethernet_packet(self: &Arc<Self>, server: &Arc<Server>, packet: Bytes) {
        self.last_seen.store(std::time::Instant::now());
        let mut batch = Vec::with_capacity(packet.len() + 1);
        batch.push(BEDROCK_GAME_PACKET);
        batch.extend_from_slice(&packet);
        if let Err(error) = self.process_batch(server, batch).await {
            error!(
                "Failed to handle NetherNet payload for {}: {error}",
                self.address
            );
            self.kick(DisconnectReason::BadPacket, error.to_string())
                .await;
        }
    }

    pub fn nethernet_public_key(&self) -> Option<&pumpkin_auth::p384::PublicKey> {
        self.session.client_public_key()
    }

    pub async fn set_compression(&self, compression: CompressionInfo) {
        self.network_reader
            .lock()
            .await
            .set_compression(compression.threshold as usize);

        self.network_writer
            .write()
            .await
            .set_compression((compression.threshold as usize, compression.level));
    }

    pub async fn set_prefixed_compression(&self, prefixed: bool) {
        self.network_reader
            .lock()
            .await
            .set_prefixed_compression(prefixed);

        self.network_writer
            .write()
            .await
            .set_prefixed_compression(prefixed);
    }

    pub fn try_kick(&self, reason: DisconnectReason, message: String) {
        warn!("Closing connection for {}: {message}", self.address);
        let packet = CDisconnect::new(reason as i32, message);
        if let Some(data) = self
            .serialize_packet(&packet)
            .ok()
            .and_then(|data| self.translate_outgoing(data, false).0)
        {
            let packet_len = data.len();
            let _ = self.pending_bytes.fetch_add(packet_len, Ordering::AcqRel);
            let _ = self.outgoing_packet_queue_send.send(OutgoingPacket::normal(
                data,
                self.sub_client_id,
                self.id,
            ));
        }
        if !self.close_token.is_cancelled() {
            self.close_token.cancel();
        }
    }

    pub async fn kick(self: &Arc<Self>, reason: DisconnectReason, message: String) {
        warn!("Closing connection for {}: {message}", self.address);
        self.send_disconnect_and_close(CDisconnect::new(reason as i32, message))
            .await;
    }

    pub async fn kick_explicit(
        self: &Arc<Self>,
        reason: DisconnectReason,
        message: String,
        skip_message: bool,
        filtered_message: String,
        send_packet: bool,
    ) {
        warn!("Closing connection for {}: {message}", self.address);
        if send_packet {
            self.send_disconnect_and_close(CDisconnect {
                reason: pumpkin_protocol::codec::var_int::VarInt(reason as i32),
                skip_message,
                message,
                filtered_message,
            })
            .await;
        } else {
            self.close().await;
        }
    }

    async fn send_disconnect_and_close(self: &Arc<Self>, packet: CDisconnect) {
        if self.is_in_writer_callback() {
            let client = Arc::clone(self);
            self.spawn_task(async move {
                // Let the callback return before sending, flushing and closing its connection.
                drop(client.writer_callback.lock().await);
                client.finish_disconnect(packet).await;
            });
        } else {
            self.finish_disconnect(packet).await;
        }
    }

    async fn finish_disconnect(&self, packet: CDisconnect) {
        self.send_packet(&packet).await;
        let _ = self
            .session
            .flush_reliable(std::time::Duration::from_secs(1))
            .await;
        self.close().await;
    }

    fn is_in_writer_callback(&self) -> bool {
        current_packet_writer() == Some(self.writer_id)
    }

    /// Queues the chunks and reports which were sent and why the others were not.
    /// With an `epoch`, chunks are dropped if the player's chunk epoch moved on (world change)
    /// while they were being encoded.
    pub async fn send_chunks(&self, chunks: &[SyncChunk], epoch: Option<u32>) -> ChunkSendOutcome {
        let mut outcome = ChunkSendOutcome::default();
        let player = self.player.load_full();
        let Some(player) = player.as_ref() else {
            debug!(
                "send_chunks: player not set yet, deferring {} chunks",
                chunks.len()
            );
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

        let bedrock_dimension =
            if player.world().dimension == pumpkin_data::dimension::Dimension::THE_NETHER {
                1
            } else if player.world().dimension == pumpkin_data::dimension::Dimension::THE_END {
                2
            } else {
                0
            };

        let cache_enabled = server.advanced_config.networking.bedrock.chunk_caching
            && self.client_cache_supported.load(Ordering::Relaxed);

        let world = player.world();
        let (tx, rx) = tokio::sync::oneshot::channel();
        server.compute_executor.spawn(move || {
            let mut encoded_payloads = Vec::with_capacity(valid_chunks.len());
            let mut new_blobs = Vec::new();
            for chunk in valid_chunks {
                let block_actors = world.bedrock_chunk_block_actors(&chunk);
                match CLevelChunk::encode_chunk(
                    &chunk,
                    bedrock_dimension,
                    cache_enabled,
                    &block_actors,
                ) {
                    Ok((payload, blobs)) => {
                        encoded_payloads.push((Vector2::new(chunk.x, chunk.z), Some(payload)));
                        new_blobs.extend(blobs);
                    }
                    Err(e) => {
                        error!("Failed to serialize Bedrock chunk: {:?}", e);
                        encoded_payloads.push((Vector2::new(chunk.x, chunk.z), None));
                    }
                }
            }
            let _ = tx.send((encoded_payloads, new_blobs));
        });

        let Ok((encoded_payloads, new_blobs)) = rx.await else {
            // Encoding task died -> counts as an encode failure for every chunk
            outcome.failed.extend(
                valid_positions
                    .into_iter()
                    .map(|pos| (pos, DeliveryFailure::Unencodable)),
            );
            return outcome;
        };

        let translated_chunks = self.translate_chunk_payloads(encoded_payloads).await;

        // Checked and queued under the sender lock: a world change resets the sender under it
        // before queueing `CChangeDimension`, so no old-world chunk can land behind that packet
        let _sender = epoch.map(|_| {
            player
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if epoch.is_some_and(|epoch| player.chunk_send_epoch.load(Ordering::Relaxed) != epoch) {
            outcome.failed.extend(
                valid_positions
                    .into_iter()
                    .map(|pos| (pos, DeliveryFailure::Deferred)),
            );
            return outcome;
        }

        if !new_blobs.is_empty() {
            let mut cache = self
                .blob_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (hash, blob) in new_blobs {
                cache.insert(hash, blob);
            }
        }

        self.queue_translated_chunks(translated_chunks, &mut outcome);
        outcome
    }

    async fn translate_chunk_payloads(
        &self,
        encoded_payloads: Vec<(Vector2<i32>, Option<Vec<u8>>)>,
    ) -> Vec<(Vector2<i32>, Option<TranslatedPacket>)> {
        let mut translated_chunks = Vec::with_capacity(encoded_payloads.len());
        for (pos, payload) in encoded_payloads {
            let Some(framed) = payload.and_then(|p| frame_raw_packet(CLevelChunk::PACKET_ID, &p))
            else {
                translated_chunks.push((pos, None));
                continue;
            };
            let translated = self.translate_outgoing_async(framed, true).await;
            translated_chunks.push((pos, Some(translated)));
        }
        translated_chunks
    }

    fn queue_translated_chunks(
        &self,
        translated_chunks: Vec<(Vector2<i32>, Option<TranslatedPacket>)>,
        outcome: &mut ChunkSendOutcome,
    ) {
        for (pos, translated) in translated_chunks {
            let queued = match translated {
                Some((Some(packet), extras)) => Some(self.queue_translated_packet(packet, extras)),
                // Cancelled by a PacketSentEvent handler: queue any replacement packets and mark
                // sent so the chunk sender does not endlessly retry an intentionally replaced chunk.
                Some((None, extras)) => Some(self.queue_extra_packets(extras)),
                None => None,
            };
            match queued {
                Some(true) => outcome.sent.push(pos),
                Some(false) => outcome.failed.push((pos, DeliveryFailure::Deferred)),
                None => outcome.failed.push((pos, DeliveryFailure::Unencodable)),
            }
        }
    }

    pub fn set_player(&self, player: Arc<Player>) {
        self.player.store(Arc::new(Some(player)));
    }

    pub fn clear_player(&self) {
        self.player.store(Arc::new(None));
    }

    pub(crate) fn pending_actor_removals(&self) -> std::sync::MutexGuard<'_, HashSet<i32>> {
        self.pending_actor_removals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn is_current_protocol(&self) -> bool {
        let protocol = self.protocol_version.load(Ordering::Relaxed);
        protocol == 0 || protocol == CURRENT_BEDROCK_MC_PROTOCOL
    }

    fn prepare_play_sent_event(
        &self,
        packet_data: &Bytes,
        observe: bool,
    ) -> Option<(Arc<Server>, PacketSentEvent, bool)> {
        let current_version = self.is_current_protocol();
        if current_version && !observe {
            return None;
        }
        let player_guard = self.player.load();
        let player = (**player_guard).as_ref()?;
        let server = player
            .world()
            .server
            .upgrade()
            .or_else(|| self.server.upgrade())?;
        if !server.plugin_manager.has_handlers::<PacketSentEvent>() {
            return None;
        }
        let (packet_id, payload) = split_raw_packet(packet_data)?;
        let event = PacketSentEvent::new_raw(player.clone(), i32::from(packet_id), payload);
        Some((server, event, current_version))
    }

    fn finish_play_sent_event(
        packet_data: Bytes,
        event: &PacketSentEvent,
        current_version: bool,
    ) -> TranslatedPacket {
        let extras = event
            .extra_packets
            .iter()
            .filter_map(|(id, payload)| frame_raw_packet(*id, payload))
            .collect();
        if event.cancelled {
            return (None, extras);
        }
        if current_version {
            return (Some(packet_data), extras);
        }
        (frame_raw_packet(event.packet_id, &event.payload), extras)
    }

    fn prepare_connection_sent_event(
        &self,
        packet_data: &Bytes,
    ) -> Option<(Arc<Server>, BedrockConnectionPacketSentEvent)> {
        if self.is_current_protocol() || self.player.load().is_some() {
            return None;
        }
        let server = self.server.upgrade()?;
        if !server
            .plugin_manager
            .has_handlers::<BedrockConnectionPacketSentEvent>()
        {
            return None;
        }
        let (packet_id, payload) = split_raw_packet(packet_data)?;
        let event = BedrockConnectionPacketSentEvent::new(
            self.id,
            self.protocol_version.load(Ordering::Relaxed),
            self.version.load(),
            i32::from(packet_id),
            payload,
        );
        Some((server, event))
    }

    fn finish_connection_sent_event(event: &BedrockConnectionPacketSentEvent) -> TranslatedPacket {
        let extras = event
            .extra_packets
            .iter()
            .filter_map(|(id, payload)| frame_raw_packet(*id, payload))
            .collect();
        if event.cancelled {
            return (None, extras);
        }
        (frame_raw_packet(event.packet_id, &event.payload), extras)
    }

    fn translate_outgoing(&self, packet_data: Bytes, observe: bool) -> TranslatedPacket {
        if let Some((server, mut event, current_version)) =
            self.prepare_play_sent_event(&packet_data, observe)
        {
            event = server.plugin_manager.fire_blocking(&server, event);
            return Self::finish_play_sent_event(packet_data, &event, current_version);
        }
        if let Some((server, mut event)) = self.prepare_connection_sent_event(&packet_data) {
            event = server.plugin_manager.fire_blocking(&server, event);
            return Self::finish_connection_sent_event(&event);
        }
        (Some(packet_data), Vec::new())
    }

    async fn translate_outgoing_async(
        &self,
        packet_data: Bytes,
        observe: bool,
    ) -> TranslatedPacket {
        if let Some((server, mut event, current_version)) =
            self.prepare_play_sent_event(&packet_data, observe)
        {
            event = server.plugin_manager.fire(&server, event).await;
            return Self::finish_play_sent_event(packet_data, &event, current_version);
        }
        if let Some((server, mut event)) = self.prepare_connection_sent_event(&packet_data) {
            event = server.plugin_manager.fire(&server, event).await;
            return Self::finish_connection_sent_event(&event);
        }
        (Some(packet_data), Vec::new())
    }

    fn reserve_bytes(&self, packet_len: usize) -> Option<usize> {
        if self.is_closed() {
            return None;
        }
        let prev_bytes = self.pending_bytes.fetch_add(packet_len, Ordering::AcqRel);
        let new_bytes = prev_bytes.saturating_add(packet_len);

        if new_bytes > MAX_PENDING_BYTES {
            decrement_pending_bytes(&self.pending_bytes, packet_len);
            if !self.is_closed() {
                warn!(
                    "Bedrock client {} outbound packet buffer overflow ({} bytes > {} bytes). Closing connection.",
                    self.address, new_bytes, MAX_PENDING_BYTES
                );
                self.close_token.cancel();
            }
            return None;
        }
        Some(packet_len)
    }

    fn queue_outgoing(&self, packet: OutgoingPacket, packet_len: usize) -> bool {
        if let Err(err) = self.outgoing_packet_queue_send.send(packet) {
            decrement_pending_bytes(&self.pending_bytes, packet_len);
            if !self.is_closed() {
                error!("Failed to add packet to the outgoing packet queue for client: {err}");
            }
            return false;
        }
        true
    }

    fn queue_extra_packets(&self, extras: impl IntoIterator<Item = Bytes>) -> bool {
        for extra in extras {
            let Some(packet_len) = self.reserve_bytes(extra.len()) else {
                return false;
            };
            if !self.queue_outgoing(
                OutgoingPacket::normal(extra, self.sub_client_id, self.id),
                packet_len,
            ) {
                return false;
            }
        }
        !self.is_closed()
    }

    fn queue_translated_packet(&self, packet_data: Bytes, extras: Vec<Bytes>) -> bool {
        let Some(packet_len) = self.reserve_bytes(packet_data.len()) else {
            return false;
        };
        if !self.queue_outgoing(
            OutgoingPacket::normal(packet_data, self.sub_client_id, self.id),
            packet_len,
        ) {
            return false;
        }
        self.queue_extra_packets(extras);
        true
    }

    pub async fn enqueue_packet(&self, packet_data: Bytes) {
        self.enqueue_packet_data(packet_data).await;
    }

    pub fn try_enqueue_packet(&self, packet_data: Bytes) {
        self.try_enqueue_packet_data(packet_data);
    }

    /// Queues a clientbound packet to be sent to the connected client.
    pub async fn enqueue_packet_data(&self, packet_data: Bytes) -> bool {
        if self.is_closed() {
            return false;
        }
        let (packet_data, extras) = self.translate_outgoing_async(packet_data, true).await;
        match packet_data {
            Some(packet_data) => self.queue_translated_packet(packet_data, extras),
            None => self.queue_extra_packets(extras),
        }
    }

    /// `false` when the packet was dropped instead of queued.
    pub fn try_enqueue_packet_data(&self, packet_data: Bytes) -> bool {
        self.try_enqueue_packet_data_inner(packet_data, true, |_| true, |_| Some(()), |_| None)
    }

    pub(crate) fn try_enqueue_inventory_update<P: BClientPacket>(
        &self,
        packet: &P,
        is_current: Option<ScreenUpdateContext<'_>>,
    ) {
        if is_current.is_some() {
            self.try_enqueue_inventory_update_validated(packet, is_current, || Some(()));
        } else {
            self.try_enqueue_client_packet(packet);
        }
    }

    pub(crate) fn try_enqueue_inventory_update_validated<P: BClientPacket, T>(
        &self,
        packet: &P,
        context: Option<ScreenUpdateContext<'_>>,
        validate: impl FnOnce() -> Option<T>,
    ) {
        if context.is_some_and(|context| context.lock_if_current().is_none()) {
            return;
        }
        let Ok(data) = self.serialize_packet(packet) else {
            return;
        };
        let origin = inventory_update_scope(&data);
        let dropped_content = std::cell::Cell::new(false);
        self.try_enqueue_packet_data_filtering(
            data,
            |_| match context {
                Some(context) => context
                    .lock_for_delivery(validate)
                    .map(|(menu, state)| (Some(menu), state)),
                None => validate().map(|state| (None, state)),
            },
            |data| {
                let scope = inventory_update_scope(&data);
                let overlaps = origin
                    .zip(scope)
                    .is_some_and(|(origin, extra)| origin.overlaps(extra));
                if overlaps && matches!(scope, Some(super::InventoryUpdateScope::Content { .. })) {
                    dropped_content.set(true);
                }
                (!overlaps).then_some(data)
            },
        );
        if context.is_none()
            && dropped_content.get()
            && let Some(player) = self.player.load().as_ref()
        {
            player
                .inventory_packet_repair_pending
                .store(true, Ordering::Relaxed);
        }
    }

    /// Validate after observers and hold the guard through enqueue. Only a native
    /// primary can be refreshed here. Translated packets belong to the translator.
    pub(crate) fn try_enqueue_packet_data_filtering<T>(
        &self,
        packet_data: Bytes,
        lock_if_current: impl FnOnce(Option<&mut Bytes>) -> Option<T>,
        filter_stale_extra: impl FnMut(Bytes) -> Option<Bytes>,
    ) -> bool {
        self.try_enqueue_packet_data_inner(
            packet_data,
            true,
            |_| true,
            lock_if_current,
            filter_stale_extra,
        )
    }

    pub(crate) fn enqueue_list_cleanup<T>(
        &self,
        data: Bytes,
        validate: impl FnOnce(bool, &mut Vec<Bytes>) -> (bool, T),
    ) {
        if self.is_closed() {
            return;
        }
        let (packet, mut extras) = self.translate_outgoing(data, true);
        let (remove, _guard) = validate(self.is_current_protocol(), &mut extras);
        if let Some(packet) = packet.filter(|_| remove) {
            self.queue_translated_packet(packet, extras);
        } else {
            self.queue_extra_packets(extras);
        }
    }

    pub(crate) fn try_enqueue_with_replacement<T>(
        &self,
        data: Bytes,
        lock_if_current: impl FnOnce() -> Option<T>,
        replaces_packet: impl Fn(&Bytes) -> bool,
        filter_stale: impl FnMut(Bytes) -> Option<Bytes>,
    ) -> bool {
        self.try_enqueue_packet_data_inner(
            data,
            true,
            |extras| extras.iter().any(replaces_packet),
            |_| lock_if_current(),
            filter_stale,
        )
    }

    /// Validate a packet and its replacements after their observer callbacks.
    pub(crate) fn try_enqueue_packet_data_if<T>(
        &self,
        packet_data: Bytes,
        replacement_id: i32,
        matches_replacement: impl Fn(&[u8]) -> bool,
        lock_if_current: impl FnOnce() -> Option<T>,
    ) {
        self.try_enqueue_packet_data_filtering(
            packet_data,
            |_| lock_if_current(),
            |data| {
                let mut payload = data.as_ref();
                (!VarUInt::read(&mut payload).is_ok_and(|id| {
                    i32::try_from(id.0) == Ok(replacement_id) && matches_replacement(payload)
                }))
                .then_some(data)
            },
        );
    }

    /// Queue the current actor movement and report whether its sampled frame was delivered.
    pub(crate) fn try_enqueue_actor_movement<T>(
        &self,
        packet_data: Bytes,
        entity_id: u64,
        lock_if_current: impl FnOnce() -> Option<T>,
    ) -> bool {
        let channel = |mut payload: &[u8]| {
            let id = i32::try_from(VarUInt::read(&mut payload).ok()?.0).ok()?;
            if VarULong::read(&mut payload).ok()?.0 != entity_id {
                return None;
            }
            match id {
                CMoveActorAbsolute::PACKET_ID | CMoveActorDelta::PACKET_ID => Some(false),
                CSetActorMotion::PACKET_ID => Some(true),
                _ => None,
            }
        };
        let expected_channel = channel(&packet_data);
        let expected = packet_data.clone();
        let mut delivered = false;
        self.try_enqueue_packet_data_projecting(
            packet_data,
            lock_if_current,
            |data, primary, guard| {
                (guard.is_some() || (!primary && channel(&data).is_none())).then_some(data)
            },
            |data, primary, guard| {
                // Translators can change both the ID and payload of the primary.
                if guard.is_some() && (primary || channel(data) == expected_channel) {
                    delivered = *data == expected || (primary && !self.is_current_protocol());
                }
            },
        );
        delivered
    }

    pub(crate) fn try_enqueue_packet_data_projecting<T>(
        &self,
        packet_data: Bytes,
        validate: impl FnOnce() -> T,
        mut project: impl FnMut(Bytes, bool, &T) -> Option<Bytes>,
        mut delivered: impl FnMut(&Bytes, bool, &mut T),
    ) {
        if self.is_closed() {
            return;
        }
        let (primary, extras) = self.translate_outgoing(packet_data, true);
        let mut guard = validate();
        let packets = primary
            .into_iter()
            .map(|data| (data, true))
            .chain(extras.into_iter().map(|data| (data, false)));
        for (data, is_primary) in packets {
            let Some(data) = project(data, is_primary, &guard) else {
                continue;
            };
            let Some(length) = self.reserve_bytes(data.len()) else {
                break;
            };
            if !self.queue_outgoing(
                OutgoingPacket::normal(data.clone(), self.sub_client_id, self.id),
                length,
            ) {
                break;
            }
            delivered(&data, is_primary, &mut guard);
        }
    }

    pub(crate) fn sent_teleport_revision(&self, id: VarInt) -> Option<u64> {
        match self.teleport_delivery.load() {
            Some((sent, TeleportDelivery::Sent(revision))) if sent == id => Some(revision),
            _ => None,
        }
    }

    // Called under the player's teleport lock. No position was sent for this ID.
    pub(crate) fn retry_arrival(&self, id: VarInt, revision: u64) {
        self.teleport_unconfirmed_inputs.store(0, Ordering::Relaxed);
        self.teleport_delivery
            .store(Some((id, TeleportDelivery::RetryArrival(revision))));
    }

    /// Keep the waiter for a queued teleport or a current dimension arrival awaiting
    /// its first delivery. Only the former can be acknowledged by the client.
    pub(crate) fn try_send_teleport_position(
        &self,
        player: &Player,
        id: VarInt,
        revision: u64,
        publish_java: impl FnOnce(),
        still_current: impl FnOnce() -> bool,
    ) -> bool {
        if self.is_closed() || player.living_entity.entity.riding_revision() != revision {
            return false;
        }
        let pending = *player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((_, target)) = pending.filter(|(pending_id, _)| *pending_id == id) else {
            return false;
        };
        let mut packet = player.bedrock_move_packet(
            CMovePlayer::MODE_TELEPORT,
            false,
            self.input_tick.load(Ordering::Relaxed),
        );
        // A retry still targets the pending destination even if the player moved.
        packet.position = target
            .add_raw(0.0, player.bedrock_y_offset(), 0.0)
            .to_f32_lossy();
        let Ok(data) = self.serialize_packet(&packet) else {
            return false;
        };
        let (primary, extras) = self.translate_outgoing(data, true);
        let awaiting = player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Translation can remount the player. Keep the attachment stable from
        // the final revision check through enqueue and delivery publication.
        let vehicle = player
            .living_entity
            .entity
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owns_teleport = *awaiting == pending && still_current();
        let mut sent = false;
        let packets = primary
            .into_iter()
            .map(|data| (data, true))
            .chain(extras.into_iter().map(|data| (data, false)));
        for (data, is_primary) in packets {
            let position = bedrock_teleport_position(&data, packet.player_runtime_id);
            if (is_primary || position.is_some()) && !owns_teleport {
                continue;
            }
            let Some(length) = self.reserve_bytes(data.len()) else {
                break;
            };
            if !self.queue_outgoing(
                OutgoingPacket::normal(data, self.sub_client_id, self.id),
                length,
            ) {
                break;
            }
            if let Some(position) = position {
                self.teleport_unconfirmed_inputs.store(0, Ordering::Relaxed);
                self.teleport_sent_pos.store(position);
                self.teleport_delivery
                    .store(Some((id, TeleportDelivery::Sent(revision))));
                sent = true;
            }
        }
        if !sent
            && owns_teleport
            && player.is_changing_dimension.load(Ordering::Relaxed)
            && !self.is_closed()
            && self.sent_teleport_revision(id).is_none()
        {
            // A cancelled first MovePlayer must not leave the player waiting for
            // an acknowledgement with no destination to retry.
            self.retry_arrival(id, revision);
            sent = true;
        }
        // Publish before a push or acknowledgement can acquire the waiter.
        // Bedrock observer callbacks must run outside both locks.
        drop(vehicle);
        if sent {
            publish_java();
        }
        sent
    }

    /// Like [`Self::try_enqueue_packet_data`] without firing `PacketSentEvent` on current-version
    /// clients, while still running version translation for legacy clients.
    pub fn try_enqueue_packet_data_unobserved(&self, packet_data: Bytes) -> bool {
        self.try_enqueue_packet_data_inner(packet_data, false, |_| true, |_| Some(()), |_| None)
    }

    /// Queues an already-formatted raw Bedrock packet (`packet_id` + client-version `payload`)
    /// directly onto the wire queue without firing `PacketSentEvent`.
    /// Use this for packets independent of a tracking event.
    pub fn try_enqueue_raw_packet_direct(&self, packet_id: u16, payload: &[u8]) -> bool {
        let Some(packet_data) = frame_raw_packet(i32::from(packet_id), payload) else {
            return false;
        };
        let Some(packet_len) = self.reserve_bytes(packet_data.len()) else {
            return false;
        };
        self.queue_outgoing(
            OutgoingPacket::normal(packet_data, self.sub_client_id, self.id),
            packet_len,
        )
    }

    /// Reports whether the primary packet was queued, even if a hook queued extra packets.
    pub(super) fn try_queue_packet_data(&self, packet_data: Bytes) -> bool {
        self.try_enqueue_packet_data_inner(packet_data, true, |_| false, |_| Some(()), |_| None)
    }

    fn try_enqueue_packet_data_inner<T>(
        &self,
        packet_data: Bytes,
        observe: bool,
        accept_replacement: impl FnOnce(&[Bytes]) -> bool,
        lock_if_current: impl FnOnce(Option<&mut Bytes>) -> Option<T>,
        filter_stale_extra: impl FnMut(Bytes) -> Option<Bytes>,
    ) -> bool {
        if self.is_closed() {
            return false;
        }
        let (mut packet_data, extras) = self.translate_outgoing(packet_data, observe);
        let Some(_guard) = lock_if_current(packet_data.as_mut()) else {
            self.queue_extra_packets(super::stale_tracking_extras(
                self.is_current_protocol(),
                extras,
                filter_stale_extra,
            ));
            return false;
        };
        if let Some(packet_data) = packet_data {
            self.queue_translated_packet(packet_data, extras)
        } else {
            let accepted = accept_replacement(&extras);
            self.queue_extra_packets(extras) && accepted
        }
    }

    pub fn write_raw_packet<P: BClientPacket>(
        packet: &P,
        mut writer: impl Write,
    ) -> Result<(), Error> {
        VarUInt(P::PACKET_ID as u32).write(&mut writer)?;
        packet.write_packet(writer)
    }

    pub async fn write_game_packet<P: BClientPacket>(
        &self,
        packet: &P,
        write: impl Write,
    ) -> Result<(), Error> {
        let mut packet_payload = Vec::new();
        packet.write_packet(&mut packet_payload)?;

        let encoder = self.network_writer.read().await;
        encoder.write_game_packet(
            P::PACKET_ID as u16,
            SubClient::Main,
            self.sub_client_id,
            &packet_payload,
            write,
        )
    }

    pub fn serialize_packet<P: BClientPacket>(&self, packet: &P) -> Result<Bytes, Error> {
        let mut buf = Vec::new();
        Self::write_raw_packet(packet, &mut buf)?;
        Ok(buf.into())
    }

    pub async fn send_packet<P: BClientPacket>(&self, packet: &P) {
        match self.serialize_packet(packet) {
            Ok(data) => self.send_game_packet(data).await,
            Err(err) => error!("Failed to serialize Bedrock packet: {err}"),
        }
    }

    pub async fn enqueue_client_packet<P: BClientPacket>(&self, packet: &P) {
        match self.serialize_packet(packet) {
            Ok(data) => self.enqueue_packet(data).await,
            Err(err) => error!("Failed to serialize Bedrock packet: {err}"),
        }
    }

    pub fn try_enqueue_client_packet<P: BClientPacket>(&self, packet: &P) {
        match self.serialize_packet(packet) {
            Ok(data) => self.try_enqueue_packet(data),
            Err(err) => error!("Failed to serialize Bedrock packet: {err}"),
        }
    }

    pub(crate) fn try_enqueue_broadcast_packet<P: BClientPacket>(&self, packet: &P) {
        match self.serialize_packet(packet) {
            // A synchronous plugin call can broadcast a message or change the clock.
            // Calling the same plugin back here would wait for its own call to return.
            Ok(data) => match P::PACKET_ID {
                CSetTime::PACKET_ID | SText::PACKET_ID => self.try_enqueue_packet_on_writer(data),
                _ => self.try_enqueue_packet(data),
            },
            Err(err) => error!(
                "Failed to serialize Bedrock packet {}: {err}",
                std::any::type_name::<P>()
            ),
        }
    }

    /// Scoreboard transitions queue their packets under a lock. Run plugin callbacks on the writer.
    pub(crate) fn try_enqueue_scoreboard_packet<P: BClientPacket>(&self, packet: &P) {
        match self.serialize_packet(packet) {
            Ok(data) => self.try_enqueue_packet_on_writer(data),
            Err(err) => error!("Failed to serialize Bedrock packet: {err}"),
        }
    }

    fn try_enqueue_packet_on_writer(&self, data: Bytes) {
        let Some(packet_len) = self.reserve_bytes(data.len()) else {
            return;
        };
        let mut packet = OutgoingPacket::normal(data, self.sub_client_id, self.id);
        packet.event_recipient = self
            .player
            .load()
            .as_ref()
            .as_ref()
            .and_then(|player| player.client.bedrock())
            .map(Arc::downgrade);
        self.queue_outgoing(packet, packet_len);
    }

    async fn send_and_wait_translated(&self, (packet_data, extras): (Option<Bytes>, Vec<Bytes>)) {
        if self.is_closed() {
            return;
        }
        let mut packets = Vec::with_capacity(usize::from(packet_data.is_some()) + extras.len());
        if let Some(packet_data) = packet_data {
            packets.push(packet_data);
        }
        packets.extend(extras);
        let Some(last_packet) = packets.pop() else {
            return;
        };
        for packet in packets {
            let Some(packet_len) = self.reserve_bytes(packet.len()) else {
                return;
            };
            if !self.queue_outgoing(
                OutgoingPacket::normal(packet, self.sub_client_id, self.id),
                packet_len,
            ) {
                return;
            }
        }
        let Some(last_len) = self.reserve_bytes(last_packet.len()) else {
            return;
        };
        let (tx, rx) = oneshot::channel();
        if self.queue_outgoing(
            OutgoingPacket::priority(last_packet, self.sub_client_id, self.id, tx),
            last_len,
        ) && !self.is_in_writer_callback()
        {
            let _ = rx.await;
        }
    }

    pub async fn send_game_packet(&self, packet_data: Bytes) {
        if self.is_closed() {
            return;
        }
        let translated = self.translate_outgoing_async(packet_data, true).await;
        self.send_and_wait_translated(translated).await;
    }

    fn is_registered_in_parent(&self) -> bool {
        let Some(parent) = self.parent.as_ref().and_then(std::sync::Weak::upgrade) else {
            return false;
        };
        let subs = parent
            .sub_clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        subs.get(&self.sub_client_id)
            .is_some_and(|entry| entry.id == self.id)
    }

    fn detach_from_parent(&self) {
        if let Some(parent) = self.parent.as_ref().and_then(std::sync::Weak::upgrade) {
            let mut subs = parent
                .sub_clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if subs
                .get(&self.sub_client_id)
                .is_some_and(|entry| entry.id == self.id)
            {
                subs.remove(&self.sub_client_id);
            }
        }
    }

    pub(super) fn is_sub_client_saving(&self, uuid: uuid::Uuid) -> bool {
        let Some(parent) = self.parent.as_ref().and_then(std::sync::Weak::upgrade) else {
            return false;
        };
        parent
            .saving_sub_clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&uuid)
    }

    pub async fn close(&self) {
        self.close_token.cancel();
        if self.parent.is_some() {
            // Always detach the slot even when `try_kick()` already cancelled the token.
            self.detach_from_parent();
            return;
        }
        // Always drain and cancel active sub-clients even when `try_kick()` already cancelled
        // the main token, so idle sub-clients do not keep `await_tasks()` blocked.
        let active_subs: Vec<Arc<Self>> = {
            let mut subs = self
                .sub_clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            subs.drain().map(|(_, sub)| sub).collect()
        };
        for sub in active_subs {
            sub.close_token.cancel();
        }
        // try_kick stops the writer but does not close the primary transport.
        // A newer connection may already have reused this address.
        self.session.close().await;
        let mut clients = self.be_clients.lock().await;
        if clients
            .get(&self.address)
            .is_some_and(|client| std::ptr::eq(client.as_ref(), self))
        {
            clients.remove(&self.address);
        }
    }

    pub async fn await_tasks(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    pub fn is_closed(&self) -> bool {
        self.close_token.is_cancelled() || self.session.is_closed()
    }

    pub fn enqueue_spawn_packet(&self, entity: &dyn crate::entity::EntityBase) {
        entity.send_bedrock_spawn_packets(self, false, &mut |data| self.try_enqueue_packet(data));
    }

    async fn process_batch(
        self: &Arc<Self>,
        server: &Arc<Server>,
        payload: Vec<u8>,
    ) -> Result<(), Error> {
        let decompressed_payload = self
            .get_packet_payload(payload)
            .await
            .ok_or_else(|| Error::other("Failed to decompress game packet batch"))?;
        let mut cursor = Cursor::new(decompressed_payload);

        while (cursor.position() as usize) < cursor.get_ref().len() {
            let game_packet = self
                .network_reader
                .lock()
                .await
                .get_game_packet_with_subclient(&mut cursor)
                .map_err(|e| Error::other(e.to_string()))?;

            // Apply the connection-wide rate limit before slot dispatch so SubClientLogin
            // floods and inactive-slot packets cannot bypass the limiter.
            if !self.packet_limiter.check_packet() {
                warn!(
                    "Bedrock client {} exceeded packet rate limit (rate: {}/s)",
                    self.address,
                    self.packet_limiter.max_rate()
                );
                self.kick(
                    DisconnectReason::Kicked,
                    server
                        .advanced_config
                        .networking
                        .bedrock
                        .packet_limiter
                        .kick_message
                        .clone(),
                )
                .await;
                return Err(Error::other("Packet rate limit exceeded"));
            }

            if game_packet.sender_sub_client == SubClient::Main {
                if game_packet.packet.id == SDisconnect::PACKET_ID {
                    self.close().await;
                    return Ok(());
                }

                self.handle_game_packet(game_packet.packet).await?;
                continue;
            }

            self.route_sub_client_packet(server, game_packet.sender_sub_client, game_packet.packet)
                .await;
        }

        Ok(())
    }

    async fn route_sub_client_packet(
        self: &Arc<Self>,
        server: &Arc<Server>,
        sub_client_id: SubClient,
        packet: RawPacket,
    ) {
        if packet.id == SSubClientLogin::PACKET_ID {
            self.handle_incoming_sub_client_login(server, sub_client_id, packet);
            return;
        }

        let sub_client = {
            let subs = self
                .sub_clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            subs.get(&sub_client_id).cloned()
        };
        let Some(sub_client) = sub_client else {
            debug!(
                "Ignoring Bedrock game packet {} for inactive sub-client {:?} from {}",
                packet.id, sub_client_id, self.address
            );
            return;
        };

        if !sub_client.packet_limiter.check_packet() {
            warn!(
                "Bedrock sub-client {:?} on {} exceeded packet rate limit (rate: {}/s)",
                sub_client_id,
                self.address,
                sub_client.packet_limiter.max_rate()
            );
            sub_client
                .kick(
                    DisconnectReason::Kicked,
                    server
                        .advanced_config
                        .networking
                        .bedrock
                        .packet_limiter
                        .kick_message
                        .clone(),
                )
                .await;
            return;
        }

        if packet.id == SDisconnect::PACKET_ID {
            sub_client.close().await;
            return;
        }

        match sub_client.incoming_game_packet_send.try_send(packet) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                warn!(
                    "Bedrock sub-client {:?} on {} overflowed incoming packet queue",
                    sub_client_id, self.address
                );
                sub_client
                    .kick(
                        DisconnectReason::Kicked,
                        "Incoming packet queue overflow".into(),
                    )
                    .await;
            }
            Err(TrySendError::Closed(_)) => {
                debug!(
                    "Sub-client {:?} incoming packet channel closed for {}",
                    sub_client_id, self.address
                );
            }
        }
    }

    fn send_sub_client_rejection(
        &self,
        sub_client_id: SubClient,
        reason: DisconnectReason,
        message: String,
    ) {
        let packet = CDisconnect::new(reason as i32, message);
        if let Ok(data) = self.serialize_packet(&packet) {
            let packet_len = data.len();
            if let Some(reserved) = self.reserve_bytes(packet_len) {
                let _ = self.queue_outgoing(
                    OutgoingPacket::normal(data, sub_client_id, self.id),
                    reserved,
                );
            }
        }
    }

    fn handle_incoming_sub_client_login(
        self: &Arc<Self>,
        server: &Arc<Server>,
        sub_client_id: SubClient,
        packet: RawPacket,
    ) {
        if self.player.load().is_none() {
            warn!(
                "Rejecting early SubClientLogin ({:?}) from {} before primary player joined",
                sub_client_id, self.address
            );
            self.send_sub_client_rejection(
                sub_client_id,
                DisconnectReason::NotAllowed,
                "Primary player must finish joining first.".into(),
            );
            return;
        }

        let sub_client = {
            let mut subs = self
                .sub_clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if subs
                .get(&sub_client_id)
                .is_some_and(|existing| !existing.is_closed())
            {
                warn!(
                    "Ignoring duplicate SubClientLogin for active slot {:?} from {}",
                    sub_client_id, self.address
                );
                return;
            }
            let sub_client = self.new_sub_client(sub_client_id, server);
            subs.insert(sub_client_id, sub_client.clone());
            sub_client
        };

        let server = server.clone();
        let spawned_sub_client = sub_client.clone();
        let spawned = self.spawn_task(async move {
            spawned_sub_client
                .run_sub_client_session(server, packet)
                .await;
        });
        if spawned.is_none() {
            sub_client.close_token.cancel();
            sub_client.detach_from_parent();
        }
    }

    async fn run_sub_client_session(self: Arc<Self>, server: Arc<Server>, packet: RawPacket) {
        let Some(packet) = self.translate_incoming_login(&server, packet).await else {
            self.close().await;
            self.await_tasks().await;
            return;
        };
        if packet.id != SSubClientLogin::PACKET_ID {
            debug!(
                "Received unexpected translated game packet {} during sub-client login",
                packet.id
            );
            self.close().await;
            self.await_tasks().await;
            return;
        }
        let login_packet = match SSubClientLogin::read(&mut Cursor::new(&packet.payload)) {
            Ok(p) => p,
            Err(err) => {
                error!("Failed to read SSubClientLogin: {err}");
                self.kick(DisconnectReason::BadPacket, err.to_string())
                    .await;
                self.await_tasks().await;
                return;
            }
        };

        // Serialize admission (`can_complete_login` + `add_player`) across sub-clients on the
        // same connection so concurrent split-screen logins cannot race duplicate or cap checks.
        let parent = self.parent.as_ref().and_then(std::sync::Weak::upgrade);
        let admission_result = {
            let _admission_guard = if let Some(parent) = parent.as_ref() {
                let guard = tokio::select! {
                    () = self.await_close_interrupt() => None,
                    guard = parent.sub_client_login_lock.lock() => Some(guard),
                };
                if guard.is_none() {
                    self.close().await;
                    self.await_tasks().await;
                    return;
                }
                guard
            } else {
                None
            };

            if self.is_closed() || !self.is_registered_in_parent() {
                None
            } else {
                match self
                    .try_handle_sub_client_login(login_packet, &server)
                    .await
                {
                    Ok(PacketHandlerResult::Stop) => None,
                    Ok(PacketHandlerResult::ReadyToPlay(profile, config)) => {
                        if self.is_closed() || !self.is_registered_in_parent() {
                            None
                        } else {
                            server
                                .add_player(
                                    Arc::new(ClientPlatform::Bedrock(self.clone())),
                                    profile,
                                    Some(config),
                                )
                                .await
                        }
                    }
                    Err(err) => {
                        self.kick(DisconnectReason::Unknown, err.to_string()).await;
                        None
                    }
                }
            }
        };

        if let Some((player, world)) = admission_result {
            if !self.is_closed() {
                world
                    .spawn_bedrock_player(&server.basic_config, player.clone(), &server)
                    .await;
                self.progress_player_packets(&player).await;
            }
            self.teardown_sub_client_player(parent.as_deref(), &server, &player)
                .await;
        } else {
            self.close().await;
            self.await_tasks().await;
        }
    }

    async fn teardown_sub_client_player(
        &self,
        parent: Option<&Self>,
        server: &Arc<Server>,
        player: &Arc<Player>,
    ) {
        if let Some(parent) = parent {
            parent
                .saving_sub_clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(player.gameprofile.id);
        }
        self.close().await;
        self.await_tasks().await;
        player.disconnect_and_save(server).await;
        server.remove_player(player);
        if let Some(parent) = parent {
            parent
                .saving_sub_clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&player.gameprofile.id);
        }
    }

    async fn handle_game_packet(&self, packet: RawPacket) -> Result<(), Error> {
        if let Err(err) = self.incoming_game_packet_send.send(packet).await {
            debug!("Failed to send game packet to session task: {err}");
        }
        Ok(())
    }

    async fn translate_incoming_login(
        &self,
        server: &Arc<Server>,
        packet: RawPacket,
    ) -> Option<RawPacket> {
        if self.is_current_protocol()
            || !server
                .plugin_manager
                .has_handlers::<BedrockConnectionPacketReceivedEvent>()
        {
            return Some(packet);
        }
        let mut event = BedrockConnectionPacketReceivedEvent::new(
            self.id,
            self.protocol_version.load(Ordering::Relaxed),
            self.version.load(),
            packet.id,
            packet.payload,
        );
        event = server.plugin_manager.fire(server, event).await;
        (!event.cancelled).then_some(RawPacket {
            id: event.packet_id,
            payload: event.payload,
        })
    }

    pub async fn handle_login_sequence(
        self: &Arc<Self>,
        server: &Arc<Server>,
    ) -> PacketHandlerResult {
        while let Some(packet) = self.get_packet().await {
            if packet.id == SRequestNetworkSettings::PACKET_ID {
                let payload = &mut Cursor::new(&packet.payload);
                let packet = match SRequestNetworkSettings::read(payload) {
                    Ok(p) => p,
                    Err(err) => {
                        error!("Failed to read SRequestNetworkSettings: {err}");
                        continue;
                    }
                };
                if !self.handle_request_network_settings(packet, server).await {
                    return PacketHandlerResult::Stop;
                }
                continue;
            }

            // Pre-1.19.30 clients send SLogin directly without SRequestNetworkSettings.
            if self.protocol_version.load(Ordering::Relaxed) == 0
                && packet.id == SLogin::PACKET_ID
                && let Some(bytes) = packet.payload.get(..4)
                && let Ok(bytes) = <[u8; 4]>::try_from(bytes)
            {
                let client_protocol = i32::from_be_bytes(bytes);
                if !self
                    .admit_legacy_login_protocol(client_protocol, server)
                    .await
                {
                    return PacketHandlerResult::Stop;
                }
            }

            let Some(packet) = self.translate_incoming_login(server, packet).await else {
                continue;
            };
            let payload = &mut Cursor::new(&packet.payload);
            match packet.id {
                SLogin::PACKET_ID => {
                    let packet = match SLogin::read(payload) {
                        Ok(p) => p,
                        Err(err) => {
                            error!("Failed to read SLogin: {err}");
                            self.kick(DisconnectReason::BadPacket, err.to_string())
                                .await;
                            return PacketHandlerResult::Stop;
                        }
                    };
                    match self.handle_login(packet, server).await {
                        Ok(result) => return result,
                        Err(err) => {
                            self.kick(DisconnectReason::Unknown, err.to_string()).await;
                            return PacketHandlerResult::Stop;
                        }
                    }
                }
                _ => {
                    debug!(
                        "Received unexpected game packet {} during login sequence",
                        packet.id
                    );
                }
            }
        }
        PacketHandlerResult::Stop
    }

    pub async fn progress_player_packets(self: &Arc<Self>, player: &Arc<Player>) {
        while let Some(packet) = self.get_packet().await {
            player.inbound_packets.push(packet);
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn handle_play_packet(
        self: &Arc<Self>,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: &RawPacket,
        regions: &mut crate::world::PacketRegions<'_>,
    ) -> Result<(), Error> {
        let payload = &packet.payload[..];
        let reader = &mut &payload[..];
        match packet.id {
            SClientCacheStatus::PACKET_ID => {
                let packet = SClientCacheStatus::read(reader)?;
                self.client_cache_supported
                    .store(packet.is_cache_supported, Ordering::Relaxed);
            }
            SClientCacheBlobStatus::PACKET_ID => {
                let packet = SClientCacheBlobStatus::read(reader)?;
                self.handle_client_cache_blob_status(packet);
            }
            SResourcePackClientResponse::PACKET_ID => {
                let packet = SResourcePackClientResponse::read(reader)?;
                let client = self.clone();
                let server_c = server.clone();
                server.spawn_task(async move {
                    client
                        .handle_resource_pack_response(packet, &server_c)
                        .await;
                });
            }
            SResourcePackChunkRequest::PACKET_ID => {
                let packet = SResourcePackChunkRequest::read(reader)?;
                let client = self.clone();
                let server_c = server.clone();
                server.spawn_task(async move {
                    client
                        .handle_resource_pack_chunk_request(packet, &server_c)
                        .await;
                });
            }
            SPlayerAuthInput::PACKET_ID => {
                let packet = SPlayerAuthInput::read(reader)?;
                let mut owned = regions.movement(packet.position.to_f64());
                for action in packet.block_actions.iter().flatten() {
                    if action_targets_block(action.action) {
                        owned &= regions.block(action.block_pos);
                    }
                }
                if owned {
                    self.handle_player_auth_input(player, packet, server);
                }
            }
            SRequestChunkRadius::PACKET_ID => {
                let packet = SRequestChunkRadius::read(reader)?;
                self.handle_request_chunk_radius(player, &packet);
            }
            SInventoryTransaction::PACKET_ID => {
                use pumpkin_protocol::bedrock::server::inventory_transaction::TransactionData;
                if let Some((target, action)) = regions.pending_interaction.take() {
                    // The first attempt already applied the inventory changes and fired the event.
                    Self::finish_entity_interaction(player, server, target, action, regions);
                    return Ok(());
                }
                let packet = SInventoryTransaction::read(reader)?;
                let owned = match &packet.transaction_data {
                    TransactionData::UseItem(item)
                        if item.action_type.0 == 1 && !player.is_spectator() =>
                    {
                        true
                    }
                    TransactionData::UseItem(item) => regions.block(item.block_position),
                    TransactionData::UseItemOnEntity(item) => {
                        i32::try_from(item.target_entity_runtime_id.0)
                            .map_or(true, |id| regions.entity(id))
                    }
                    _ => true,
                };
                if owned {
                    self.handle_inventory_action(player, packet, regions);
                }
            }
            SItemStackRequest::PACKET_ID => {
                let packet = SItemStackRequest::read(reader)?;
                self.handle_item_stack_request(player, packet);
            }
            SInteract::PACKET_ID => {
                let packet = SInteract::read(reader)?;
                self.handle_interaction(player, &packet);
            }
            SContainerClose::PACKET_ID => {
                let packet = SContainerClose::read(reader)?;
                self.handle_container_close(player, &packet);
            }
            SText::PACKET_ID => {
                let text = SText::read(reader)?;
                let client = self.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                player.spawn_task(async move {
                    client.handle_chat_message(&server_c, &player_c, text).await;
                });
            }
            SCommandRequest::PACKET_ID => {
                let req = SCommandRequest::read(reader)?;
                let client = self.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                // TODO: commands write the world off-tick, racing tick read-then-write, run them in the tick
                player.spawn_task(async move {
                    client.handle_chat_command(&player_c, &server_c, req).await;
                });
            }
            SSetLocalPlayerAsInitialized::PACKET_ID => {
                self.handle_set_local_player_as_initialized(
                    player,
                    &SSetLocalPlayerAsInitialized::read(reader)?,
                );
            }
            SShowCredits::PACKET_ID => {
                self.handle_show_credits(player, &SShowCredits::read(reader)?);
            }
            SSetPlayerInventoryOptions::PACKET_ID => {
                let _ = SSetPlayerInventoryOptions::read(reader)?;
                // Ignore for now
            }
            SCursorItemDrag::PACKET_ID => {
                let _ = SCursorItemDrag::read(reader)?;
                // Ignore for now
            }
            SStonecutterSetRecipe::PACKET_ID => {
                let packet = SStonecutterSetRecipe::read(reader)?;
                self.handle_stonecutter_set_recipe(player, &packet);
            }
            SMatchmakingCancel::PACKET_ID => {
                let _ = SMatchmakingCancel::read(reader)?;
                // Ignore for now
            }
            SRegisterAudioContent::PACKET_ID => {
                let _ = SRegisterAudioContent::read(reader)?;
                // Ignore for now
            }
            SPlayerAction::PACKET_ID => {
                let packet = SPlayerAction::read(reader)?;
                if !action_targets_block(packet.action) || regions.block(packet.block_position) {
                    self.handle_player_action(player, server, &packet);
                }
            }
            SRespawn::PACKET_ID => {
                let packet = SRespawn::read(reader)?;
                self.handle_respawn(player, &packet);
            }
            SAnimate::PACKET_ID => {
                self.handle_animate(player, &SAnimate::read(reader)?);
            }
            SActorEvent::PACKET_ID => {
                self.handle_actor_event(player, &SActorEvent::read(reader)?);
            }
            SEmote::PACKET_ID => {
                self.handle_emote(player, SEmote::read_slice(reader)?);
            }
            SEmoteList::PACKET_ID => {
                self.handle_emote_list(player, &SEmoteList::read(reader)?);
            }
            SModalFormResponse::PACKET_ID => {
                let form_resp = SModalFormResponse::read(reader)?;
                self.handle_modal_form_response(player, server, form_resp);
            }
            // Ignore for now; movement is client authoritative, so there is no prediction to sync
            SLoadingScreen::PACKET_ID | SClientMovementPredictionSync::PACKET_ID => {}
            SBlockPickRequest::PACKET_ID => {
                let packet = SBlockPickRequest::read(reader)?;
                if regions.block(packet.position) {
                    self.handle_block_pick_request(player, &packet);
                }
            }
            SBlockActorData::PACKET_ID => {
                let packet = SBlockActorData::read(reader)?;
                if regions.block(packet.block_position) {
                    self.handle_block_actor_data(player, &packet);
                }
            }
            SRequestAbility::PACKET_ID => {
                self.handle_request_ability(player, &SRequestAbility::read(reader)?);
            }
            NetworkStackLatency::PACKET_ID => {
                self.handle_network_stack_latency(player, NetworkStackLatency::read(reader)?);
            }
            SMobEquipment::PACKET_ID => {
                let packet = SMobEquipment::read(reader)?;
                self.handle_mob_equipment(server, player, &packet);
            }
            SPlayerHotbar::PACKET_ID => {
                let packet = SPlayerHotbar::read(reader)?;
                self.handle_player_hotbar(server, player, &packet);
            }
            SDisconnect::PACKET_ID => {
                let _ = SDisconnect::read(reader)?;
                self.close_token.cancel();
            }
            SPacketViolationWarning::PACKET_ID => {
                let warning = SPacketViolationWarning::read(reader)?;
                warn!(
                    violation_type = warning.violation_type.0,
                    violation_severity = warning.violation_severity.0,
                    violation_packet_id = warning.violation_packet_id.0,
                    violation_context = %warning.violation_context,
                    "Bedrock client rejected a server packet"
                );
            }
            _ => {
                warn!("Bedrock: Received Unknown Game packet: {}", packet.id);
            }
        }
        Ok(())
    }

    pub fn handle_client_cache_blob_status(&self, packet: SClientCacheBlobStatus) {
        let missing_blobs = {
            let mut cache = self
                .blob_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for hash in packet.hit_hashes {
                cache.remove(hash);
            }
            let mut missing_blobs = Vec::with_capacity(packet.miss_hashes.len());
            for hash in packet.miss_hashes {
                if let Some(blob) = cache.get(hash) {
                    missing_blobs.push(MissingBlobData {
                        blob_id: hash,
                        blob_data: blob.clone(),
                    });
                    cache.mark_answered(hash);
                } else {
                    warn!("Client requested missing blob {hash:#x} not found in server cache");
                }
            }
            missing_blobs
        };
        if !missing_blobs.is_empty() {
            self.try_enqueue_client_packet(&CClientCacheMissResponse { missing_blobs });
        }
    }

    pub async fn await_close_interrupt(&self) {
        self.close_token.cancelled().await;
    }

    pub async fn get_packet_payload(self: &Arc<Self>, packet: Vec<u8>) -> Option<Vec<u8>> {
        let mut network_reader = self.network_reader.lock().await;
        tokio::select! {
            () = self.await_close_interrupt() => {
                debug!("Canceling player packet processing");
                None
            },
            packet_result = network_reader.get_packet_payload(packet) => {
                match packet_result {
                    Ok(packet) => Some(packet),
                    Err(err) => {
                        if !matches!(err, PacketDecodeError::ConnectionClosed) {
                            debug!("Failed to decode packet from client: {err}");
                            let text = format!("Error while reading incoming packet {err}");
                            self.kick(DisconnectReason::BadPacket, text).await;
                        }
                        None
                    }
                }
            }
        }
    }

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
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_protocol::bedrock::client::biome_definition_list::CBiomeDefinitionList;

    #[test]
    fn embedded_and_standalone_actions_only_check_the_blocks_they_use() {
        assert!(action_targets_block(PlayerActionType::StartDestroyBlock));
        assert!(action_targets_block(PlayerActionType::PredictDestroyBlock));
        assert!(!action_targets_block(PlayerActionType::AbortDestroyBlock));
        assert!(!action_targets_block(PlayerActionType::CrackBlock));
    }

    #[test]
    fn raw_packet_framing_roundtrips_high_and_0xfe_packet_ids() {
        for id in [1i32, 143, 254, 300, 416, 1023] {
            let payload = [0xAA, 0xBB, 0xCC];
            let framed = frame_raw_packet(id, &payload).expect("valid packet id");
            let (decoded_id, decoded_payload) =
                split_raw_packet(&framed).expect("split framed packet");
            assert_eq!(i32::from(decoded_id), id);
            assert_eq!(&decoded_payload[..], &payload[..]);
        }
        assert!(frame_raw_packet(-1, &[]).is_none());
        assert!(frame_raw_packet(i32::from(u16::MAX) + 1, &[]).is_none());
    }

    #[test]
    fn write_raw_packet_preserves_multi_byte_packet_ids() {
        let mut buf = Vec::new();
        BedrockClient::write_raw_packet(&CBiomeDefinitionList, &mut buf).unwrap();
        let bytes = Bytes::from(buf);
        let (packet_id, _) = split_raw_packet(&bytes).expect("split CBiomeDefinitionList");
        assert_eq!(i32::from(packet_id), CBiomeDefinitionList::PACKET_ID);
    }
}
