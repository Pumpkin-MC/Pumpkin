use std::{
    collections::HashMap,
    io::{Error, ErrorKind},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use aes::{
    Aes256, Block,
    cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit},
};
use hmac::{Hmac, Mac};
use pumpkin_protocol::{
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::PacketWrite,
};
use pumpkin_world::{CURRENT_BEDROCK_MC_PROTOCOL, CURRENT_BEDROCK_MC_VERSION};
use sha2::{Digest, Sha256};
use tokio::{
    net::UdpSocket,
    sync::{Mutex, mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;
use tracing::{debug, trace, warn};
use webrtc::peer_connection::RTCIceCandidateInit;

use super::{peer::negotiate, state::NetherNetState};
use crate::server::Server;

const DISCOVERY_PORT: u16 = 7551;
const CHECKSUM_SIZE: usize = 32;
const HEADER_SIZE: usize = 18;
const HEADER_PADDING: usize = 7;
const MAX_DECLARED_DISCOVERY_LENGTH: usize = 1172;
const REQUEST_PACKET: u16 = 0;
const RESPONSE_PACKET: u16 = 1;
const MESSAGE_PACKET: u16 = 2;
const RELIABLE_PACKET: u16 = 3;
const ACKNOWLEDGEMENT_PACKET: u16 = 4;
const SERVER_DATA_VERSION: u8 = 7;

const RECEIVED_TTL: Duration = Duration::from_secs(15);
const MAX_RECEIVED: usize = 1024;
const RELIABLE_PEER_TTL: Duration = Duration::from_secs(300);
const MAX_RELIABLE_PEERS: usize = 256;
const FIRST_RETRANSMIT_DELAY: Duration = Duration::from_millis(100);
const MAX_RETRANSMIT_DELAY: Duration = Duration::from_millis(500);
const MAX_RETRANSMIT_ATTEMPTS: usize = 8;
const MAX_OUTGOING: usize = 256;

type ConnectionKey = (u64, u64);
type ReliableKey = (u64, u64, u64);

static KEY: LazyLock<[u8; 32]> =
    LazyLock::new(|| Sha256::digest(0xdeadbeefu64.to_le_bytes()).into());

#[derive(Clone)]
struct ReliableSender {
    socket: Arc<UdpSocket>,
    network_id: u64,
    nonce: u64,
    sequence: Arc<AtomicU64>,
    reliable_peers: Arc<Mutex<HashMap<u64, Instant>>>,
    outgoing: Arc<Mutex<HashMap<ReliableKey, oneshot::Sender<()>>>>,
}

impl ReliableSender {
    async fn mark_reliable_peer(&self, peer_id: u64) {
        let now = Instant::now();
        let mut peers = self.reliable_peers.lock().await;
        peers.retain(|_, seen| now.duration_since(*seen) < RELIABLE_PEER_TTL);
        if !peers.contains_key(&peer_id)
            && peers.len() >= MAX_RELIABLE_PEERS
            && let Some(&oldest) = peers.iter().min_by_key(|(_, seen)| *seen).map(|(k, _)| k)
        {
            peers.remove(&oldest);
        }
        peers.insert(peer_id, now);
    }

    async fn is_reliable_peer(&self, peer_id: u64) -> bool {
        let now = Instant::now();
        let mut peers = self.reliable_peers.lock().await;
        peers.retain(|_, seen| now.duration_since(*seen) < RELIABLE_PEER_TTL);
        peers.contains_key(&peer_id)
    }

    async fn acknowledge(&self, sender_id: u64, nonce: u64, sequence: u64) -> bool {
        let key = (sender_id, nonce, sequence);
        let tx = self.outgoing.lock().await.remove(&key);
        tx.is_some_and(|tx| {
            let _ = tx.send(());
            true
        })
    }

    async fn send_signal(
        &self,
        address: SocketAddr,
        recipient_id: u64,
        data: &str,
        stop_token: &CancellationToken,
    ) -> Result<(), Error> {
        if !self.is_reliable_peer(recipient_id).await {
            let packet = encode_message(self.network_id, recipient_id, data)?;
            self.socket.send_to(&packet, address).await?;
            return Ok(());
        }

        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let datagram = Arc::new(encode_reliable_message(
            self.network_id,
            recipient_id,
            self.nonce,
            sequence,
            data,
        )?);
        self.socket.send_to(&datagram, address).await?;

        let key = (recipient_id, self.nonce, sequence);
        let (ack_tx, mut ack_rx) = oneshot::channel();
        {
            let mut outgoing = self.outgoing.lock().await;
            if outgoing.len() >= MAX_OUTGOING {
                return Ok(());
            }
            outgoing.insert(key, ack_tx)
        };

        let socket = self.socket.clone();
        let outgoing = self.outgoing.clone();
        let stop_token = stop_token.clone();
        tokio::spawn(async move {
            let mut delay = FIRST_RETRANSMIT_DELAY;
            for _ in 1..MAX_RETRANSMIT_ATTEMPTS {
                tokio::select! {
                    () = stop_token.cancelled() => break,
                    _ = &mut ack_rx => break,
                    () = tokio::time::sleep(delay) => {
                        if let Err(error) = socket.send_to(&datagram, address).await {
                            warn!("Failed to retransmit NetherNet LAN signal to {address}: {error}");
                            break;
                        }
                        delay = (delay * 2).min(MAX_RETRANSMIT_DELAY);
                    }
                }
            }
            outgoing.lock().await.remove(&key);
        });

        Ok(())
    }
}

pub struct NetherNetDiscovery {
    socket: Arc<UdpSocket>,
    network_id: u64,
    advertisement_id: u64,
    candidates: Arc<Mutex<HashMap<ConnectionKey, mpsc::UnboundedSender<RTCIceCandidateInit>>>>,
    received: Mutex<HashMap<ReliableKey, Instant>>,
    reliable: ReliableSender,
}

impl NetherNetDiscovery {
    pub async fn bind(address: SocketAddr, network_id: u64) -> Result<Self, Error> {
        let ip = match address.ip() {
            IpAddr::V4(ip) => ip,
            IpAddr::V6(_) => Ipv4Addr::UNSPECIFIED,
        };
        let socket = Arc::new(UdpSocket::bind((ip, DISCOVERY_PORT)).await?);
        let reliable = ReliableSender {
            socket: socket.clone(),
            network_id,
            nonce: rand::random(),
            sequence: Arc::new(AtomicU64::new(0)),
            reliable_peers: Arc::default(),
            outgoing: Arc::default(),
        };
        Ok(Self {
            socket,
            network_id,
            advertisement_id: rand::random(),
            candidates: Arc::default(),
            received: Mutex::default(),
            reliable,
        })
    }

    pub(super) async fn receive(
        &self,
        state: &NetherNetState,
        buffer: &mut [u8],
    ) -> Result<(), Error> {
        let (length, address) = self.socket.recv_from(buffer).await?;
        match decode_packet(&buffer[..length]) {
            Some(Packet::Request) => {
                trace!("Received NetherNet LAN discovery request from {address}");
                if let Some(server) = state.server.upgrade() {
                    self.advertise(&server, address).await?;
                }
            }
            Some(Packet::Message {
                sender_id,
                recipient_id,
                data,
            }) if recipient_id == self.network_id => {
                trace!(
                    sender_id,
                    recipient_id,
                    signal = data
                        .split_once(' ')
                        .map_or(data.as_str(), |(signal, _)| signal),
                    "Received NetherNet LAN signal from {address}"
                );
                self.handle_signal(state, address, sender_id, data).await;
            }
            Some(Packet::Message {
                sender_id,
                recipient_id,
                ..
            }) => trace!(
                sender_id,
                recipient_id,
                expected_recipient_id = self.network_id,
                "Ignored NetherNet LAN signal for another server"
            ),
            Some(Packet::Reliable {
                sender_id,
                recipient_id,
                nonce,
                sequence,
                data,
            }) if recipient_id == self.network_id => {
                self.reliable.mark_reliable_peer(sender_id).await;
                let first = self.record_received((sender_id, nonce, sequence)).await;
                match encode_acknowledgement(self.network_id, sender_id, nonce, sequence) {
                    Ok(ack) => {
                        if let Err(error) = self.socket.send_to(&ack, address).await {
                            warn!(
                                "Failed to send NetherNet LAN acknowledgement to {address}: {error}"
                            );
                        }
                    }
                    Err(error) => warn!("Failed to encode NetherNet LAN acknowledgement: {error}"),
                }
                if first {
                    trace!(
                        sender_id,
                        recipient_id,
                        nonce,
                        sequence,
                        signal = data
                            .split_once(' ')
                            .map_or(data.as_str(), |(signal, _)| signal),
                        "Received reliable NetherNet LAN signal from {address}"
                    );
                    self.handle_signal(state, address, sender_id, data).await;
                }
            }
            Some(Packet::Reliable {
                sender_id,
                recipient_id,
                ..
            }) => trace!(
                sender_id,
                recipient_id,
                expected_recipient_id = self.network_id,
                "Ignored reliable NetherNet LAN signal for another server"
            ),
            Some(Packet::Acknowledgement {
                sender_id,
                recipient_id,
                nonce,
                sequence,
            }) if recipient_id == self.network_id => {
                if !self.reliable.acknowledge(sender_id, nonce, sequence).await {
                    debug!(
                        %address,
                        sender_id,
                        nonce,
                        sequence,
                        "Received unexpected NetherNet LAN acknowledgement"
                    );
                }
            }
            Some(Packet::Acknowledgement { .. }) => {}
            None => trace!("Ignored invalid {length}-byte NetherNet LAN packet from {address}"),
        }
        Ok(())
    }

    async fn record_received(&self, key: ReliableKey) -> bool {
        let now = Instant::now();
        let mut received = self.received.lock().await;
        received.retain(|_, seen| now.duration_since(*seen) < RECEIVED_TTL);
        if received.contains_key(&key) {
            return false;
        }
        if received.len() >= MAX_RECEIVED
            && let Some(&oldest) = received
                .iter()
                .min_by_key(|(_, seen)| *seen)
                .map(|(k, _)| k)
        {
            received.remove(&oldest);
        }
        received.insert(key, now);
        true
    }

    async fn advertise(&self, server: &Server, address: SocketAddr) -> Result<(), Error> {
        let response = encode_discovery_response(server, self.network_id, self.advertisement_id)?;
        self.socket.send_to(&response, address).await?;
        trace!(
            %address,
            network_id = self.network_id,
            advertisement_id = format_args!("{:016x}", self.advertisement_id),
            version = SERVER_DATA_VERSION,
            online_mode = server.advanced_config.networking.bedrock.online_mode,
            "Sent NetherNet LAN discovery response"
        );
        Ok(())
    }

    async fn handle_signal(
        &self,
        state: &NetherNetState,
        address: SocketAddr,
        sender_id: u64,
        data: String,
    ) {
        if data.eq_ignore_ascii_case("ping") {
            trace!(%address, sender_id, "Responding to NetherNet LAN Ping signal");
            if let Err(error) = self
                .reliable
                .send_signal(address, sender_id, "Pong", &state.stop_token)
                .await
            {
                warn!("Failed to send NetherNet LAN Pong signal to {address}: {error}");
            }
            return;
        }
        let mut parts = data.splitn(3, ' ');
        let (Some(signal_type), Some(connection_id), Some(data)) =
            (parts.next(), parts.next(), parts.next())
        else {
            trace!(%address, sender_id, "Ignored empty or malformed NetherNet LAN signal");
            return;
        };
        let Ok(connection_id) = connection_id.parse::<u64>() else {
            trace!(%address, sender_id, "Ignored NetherNet LAN signal with invalid connection ID");
            return;
        };
        let key = (sender_id, connection_id);

        match signal_type {
            "CONNECTREQUEST" => {
                trace!(%address, sender_id, connection_id, "Accepted NetherNet LAN connection request");
                let (candidate_sender, candidate_receiver) = mpsc::unbounded_channel();
                self.candidates.lock().await.insert(key, candidate_sender);

                let state = state.clone();
                let reliable = self.reliable.clone();
                let candidates = self.candidates.clone();
                let offer = data.to_owned();
                tokio::spawn(async move {
                    let signal = match Box::pin(negotiate(
                        &state,
                        address,
                        &offer,
                        Some(candidate_receiver),
                    ))
                    .await
                    {
                        Ok((answer, _session)) => {
                            format!("CONNECTRESPONSE {connection_id} {answer}")
                        }
                        Err(error) => {
                            warn!("NetherNet LAN negotiation with {address} failed: {error}");
                            format!("CONNECTERROR {connection_id} 11")
                        }
                    };
                    if let Err(error) = reliable
                        .send_signal(address, sender_id, &signal, &state.stop_token)
                        .await
                    {
                        warn!("Failed to send NetherNet LAN signal to {address}: {error}");
                    } else {
                        trace!(%address, sender_id, connection_id, "Sent NetherNet LAN connection response");
                    }
                    tokio::select! {
                        () = state.stop_token.cancelled() => {},
                        () = tokio::time::sleep(Duration::from_secs(30)) => {},
                    }
                    candidates.lock().await.remove(&key);
                });
            }
            "CANDIDATEADD" => {
                let candidate =
                    serde_json::from_str(data).unwrap_or_else(|_| RTCIceCandidateInit {
                        candidate: data.to_owned(),
                        ..Default::default()
                    });
                if let Some(sender) = self.candidates.lock().await.get(&key) {
                    let _ = sender.send(candidate);
                    trace!(%address, sender_id, connection_id, "Forwarded NetherNet LAN ICE candidate");
                } else {
                    trace!(%address, sender_id, connection_id, "Ignored NetherNet LAN ICE candidate for unknown connection");
                }
            }
            signal_type => debug!("Ignoring NetherNet LAN signal {signal_type}"),
        }
    }

    pub fn local_addr(&self) -> Result<SocketAddr, Error> {
        self.socket.local_addr()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Packet {
    Request,
    Message {
        sender_id: u64,
        recipient_id: u64,
        data: String,
    },
    Reliable {
        sender_id: u64,
        recipient_id: u64,
        nonce: u64,
        sequence: u64,
        data: String,
    },
    Acknowledgement {
        sender_id: u64,
        recipient_id: u64,
        nonce: u64,
        sequence: u64,
    },
}

fn declared_discovery_length(length: usize) -> u16 {
    length.min(MAX_DECLARED_DISCOVERY_LENGTH) as u16
}

fn decode_message_body(body: &[u8]) -> Option<(u64, String)> {
    let recipient_id = u64::from_le_bytes(body.get(..8)?.try_into().ok()?);
    let declared_len = u32::from_le_bytes(body.get(8..12)?.try_into().ok()?) as usize;
    let payload = body.get(12..)?;
    if declared_len > payload.len() {
        return None;
    }
    let data = String::from_utf8(payload.to_vec()).ok()?;
    Some((recipient_id, data))
}

pub(super) fn decode_packet(data: &[u8]) -> Option<Packet> {
    let encrypted = data.get(CHECKSUM_SIZE..)?;
    if encrypted.is_empty() || !encrypted.len().is_multiple_of(16) {
        return None;
    }

    let mut payload = encrypted.to_vec();
    decrypt(&mut payload)?;
    let padding = usize::from(*payload.last()?);
    if padding == 0
        || padding > 16
        || payload.len() < padding
        || payload[payload.len() - padding..]
            .iter()
            .any(|byte| usize::from(*byte) != padding)
    {
        return None;
    }
    payload.truncate(payload.len() - padding);

    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(KEY.as_slice()).ok()?;
    mac.update(&payload);
    mac.verify_slice(data.get(..CHECKSUM_SIZE)?).ok()?;

    let declared_length = usize::from(u16::from_le_bytes(payload.get(..2)?.try_into().ok()?));
    let expected_full = usize::from(declared_discovery_length(payload.len()));
    let expected_body = usize::from(declared_discovery_length(payload.len().checked_sub(2)?));
    if ![
        expected_full,
        expected_body,
        payload.len(),
        payload.len() - 2,
    ]
    .contains(&declared_length)
        || payload.get(13..20)? != [0; HEADER_PADDING]
    {
        return None;
    }
    let packet_id = u16::from_le_bytes(payload.get(2..4)?.try_into().ok()?);
    let sender_id = u64::from_le_bytes(payload.get(4..12)?.try_into().ok()?);
    let reliable = *payload.get(12)? != 0;
    let body = payload.get(20..)?;
    match packet_id {
        REQUEST_PACKET if body.is_empty() => Some(Packet::Request),
        MESSAGE_PACKET => {
            let (recipient_id, data) = decode_message_body(body)?;
            Some(Packet::Message {
                sender_id,
                recipient_id,
                data,
            })
        }
        RELIABLE_PACKET if reliable => {
            let recipient_id = u64::from_le_bytes(body.get(..8)?.try_into().ok()?);
            let nonce = u64::from_le_bytes(body.get(8..16)?.try_into().ok()?);
            let sequence = u64::from_le_bytes(body.get(16..24)?.try_into().ok()?);
            let inner = body.get(24..)?;
            let inner_packet_id = u16::from_le_bytes(inner.get(2..4)?.try_into().ok()?);
            let inner_sender_id = u64::from_le_bytes(inner.get(4..12)?.try_into().ok()?);
            if inner_packet_id != MESSAGE_PACKET
                || inner_sender_id != sender_id
                || inner.get(13..20)? != [0; HEADER_PADDING]
            {
                return None;
            }
            let (inner_recipient_id, data) = decode_message_body(inner.get(20..)?)?;
            if inner_recipient_id != recipient_id {
                return None;
            }
            Some(Packet::Reliable {
                sender_id,
                recipient_id,
                nonce,
                sequence,
                data,
            })
        }
        ACKNOWLEDGEMENT_PACKET if reliable && body.len() == 24 => {
            let recipient_id = u64::from_le_bytes(body.get(..8)?.try_into().ok()?);
            let nonce = u64::from_le_bytes(body.get(8..16)?.try_into().ok()?);
            let sequence = u64::from_le_bytes(body.get(16..24)?.try_into().ok()?);
            Some(Packet::Acknowledgement {
                sender_id,
                recipient_id,
                nonce,
                sequence,
            })
        }
        _ => None,
    }
}

pub(super) fn encode_discovery_response(
    server: &Server,
    network_id: u64,
    advertisement_id: u64,
) -> Result<Vec<u8>, Error> {
    let players = u32::try_from(server.get_player_count()).unwrap_or(u32::MAX);
    let game_mode = server
        .defaultgamemode
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .gamemode as u8;
    let config = &server.advanced_config.networking.bedrock;
    encode_response(
        network_id,
        advertisement_id,
        &server.advanced_config.networking.bedrock.motd,
        &server.basic_config.default_level_name,
        game_mode,
        players,
        server.advanced_config.networking.bedrock.max_players,
        server.basic_config.hardcore,
        !(config.online_mode && config.authentication.enabled),
    )
}

#[allow(clippy::too_many_arguments)]
fn encode_response(
    network_id: u64,
    advertisement_id: u64,
    server_name: &str,
    level_name: &str,
    game_mode: u8,
    player_count: u32,
    max_player_count: u32,
    hardcore: bool,
    accepts_self_signed: bool,
) -> Result<Vec<u8>, Error> {
    let mut server_data = vec![SERVER_DATA_VERSION];
    push_string(&mut server_data, server_name)?;
    VarInt(CURRENT_BEDROCK_MC_PROTOCOL as i32).write(&mut server_data)?;
    push_string(&mut server_data, CURRENT_BEDROCK_MC_VERSION)?;
    push_string(&mut server_data, level_name)?;
    VarInt(i32::try_from(player_count).unwrap_or(i32::MAX)).write(&mut server_data)?;
    VarInt(i32::try_from(max_player_count).unwrap_or(i32::MAX)).write(&mut server_data)?;
    VarInt(i32::from(game_mode)).write(&mut server_data)?;
    server_data.extend_from_slice(&[0, u8::from(hardcore), 1, u8::from(accepts_self_signed)]);
    push_string(&mut server_data, &format!("{advertisement_id:016x}"))?;
    VarInt(4).write(&mut server_data)?;

    let application_data = hex::encode(server_data);
    let application_length = u32::try_from(application_data.len())
        .map_err(|_| Error::new(ErrorKind::InvalidInput, "NetherNet MOTD is too long"))?;
    let mut body = Vec::with_capacity(size_of::<u32>() + application_data.len());
    body.extend_from_slice(&application_length.to_le_bytes());
    body.extend_from_slice(application_data.as_bytes());
    encode_packet(RESPONSE_PACKET, network_id, &body)
}

fn encode_message_body(recipient_id: u64, data: &str) -> Result<Vec<u8>, Error> {
    let length = u32::try_from(data.len())
        .map_err(|_| Error::new(ErrorKind::InvalidInput, "NetherNet signal is too long"))?;
    let mut body = Vec::with_capacity(size_of::<u64>() + size_of::<u32>() + data.len());
    body.extend_from_slice(&recipient_id.to_le_bytes());
    body.extend_from_slice(&length.to_le_bytes());
    body.extend_from_slice(data.as_bytes());
    Ok(body)
}

pub(super) fn encode_message(
    network_id: u64,
    recipient_id: u64,
    data: &str,
) -> Result<Vec<u8>, Error> {
    let body = encode_message_body(recipient_id, data)?;
    encode_packet(MESSAGE_PACKET, network_id, &body)
}

pub(super) fn encode_reliable_message(
    network_id: u64,
    recipient_id: u64,
    nonce: u64,
    sequence: u64,
    data: &str,
) -> Result<Vec<u8>, Error> {
    let inner_body = encode_message_body(recipient_id, data)?;
    let inner_frame = encode_frame(MESSAGE_PACKET, network_id, &inner_body);

    let mut body = Vec::with_capacity(24 + inner_frame.len());
    body.extend_from_slice(&recipient_id.to_le_bytes());
    body.extend_from_slice(&nonce.to_le_bytes());
    body.extend_from_slice(&sequence.to_le_bytes());
    body.extend_from_slice(&inner_frame);
    encode_packet(RELIABLE_PACKET, network_id, &body)
}

pub(super) fn encode_acknowledgement(
    network_id: u64,
    recipient_id: u64,
    nonce: u64,
    sequence: u64,
) -> Result<Vec<u8>, Error> {
    let mut body = Vec::with_capacity(24);
    body.extend_from_slice(&recipient_id.to_le_bytes());
    body.extend_from_slice(&nonce.to_le_bytes());
    body.extend_from_slice(&sequence.to_le_bytes());
    encode_packet(ACKNOWLEDGEMENT_PACKET, network_id, &body)
}

fn encode_frame(packet_id: u16, network_id: u64, body: &[u8]) -> Vec<u8> {
    let total_len = size_of::<u16>() + HEADER_SIZE + body.len();
    let declared_len = declared_discovery_length(total_len);
    let mut payload = Vec::with_capacity(total_len + 16);
    payload.extend_from_slice(&declared_len.to_le_bytes());
    payload.extend_from_slice(&packet_id.to_le_bytes());
    payload.extend_from_slice(&network_id.to_le_bytes());
    // Set the reliable capability flag on every outgoing header.
    payload.push(1);
    payload.extend_from_slice(&[0; HEADER_PADDING]);
    payload.extend_from_slice(body);
    payload
}

fn encode_packet(packet_id: u16, network_id: u64, body: &[u8]) -> Result<Vec<u8>, Error> {
    let mut payload = encode_frame(packet_id, network_id, body);

    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(KEY.as_slice())
        .map_err(|_| Error::other("invalid NetherNet discovery key"))?;
    mac.update(&payload);
    let checksum = mac.finalize().into_bytes();

    let padding = 16 - payload.len() % 16;
    payload.resize(payload.len() + padding, padding as u8);
    encrypt(&mut payload);

    let mut response = Vec::with_capacity(CHECKSUM_SIZE + payload.len());
    response.extend_from_slice(&checksum);
    response.extend_from_slice(&payload);
    Ok(response)
}

fn push_string(buffer: &mut Vec<u8>, value: &str) -> Result<(), Error> {
    let length = u32::try_from(value.len())
        .map_err(|_| Error::new(ErrorKind::InvalidInput, "NetherNet MOTD field is too long"))?;
    VarUInt(length).write(buffer)?;
    buffer.extend_from_slice(value.as_bytes());
    Ok(())
}

fn encrypt(data: &mut [u8]) {
    let (blocks, remainder) = Block::slice_as_chunks_mut(data);
    debug_assert!(remainder.is_empty());
    Aes256::new((&*KEY).into()).encrypt_blocks(blocks);
}

fn decrypt(data: &mut [u8]) -> Option<()> {
    let (blocks, remainder) = Block::slice_as_chunks_mut(data);
    if !remainder.is_empty() {
        return None;
    }
    Aes256::new((&*KEY).into()).decrypt_blocks(blocks);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_multibyte_string_lengths() {
        for (value, prefix) in [
            ("a".repeat(127), vec![127]),
            ("é".repeat(64), vec![128, 1]),
            ("a".repeat(255), vec![255, 1]),
            ("é".repeat(128), vec![128, 2]),
        ] {
            let mut encoded = Vec::new();
            push_string(&mut encoded, &value).unwrap();
            assert_eq!(&encoded[..prefix.len()], prefix);
            assert_eq!(&encoded[prefix.len()..], value.as_bytes());
        }
    }

    #[test]
    fn decodes_reference_discovery_request() {
        let request = hex::decode(
            "b3eca3eb83a6fcb079faf2eae2bf8abbaadb5906bc42bd63a0056274a26e013f\
             6b9027ddcd144fe3ada066f65b76e8faff0f8709e13bf6858e2051c321db615e",
        )
        .unwrap();
        assert_eq!(decode_packet(&request), Some(Packet::Request));
    }

    #[test]
    fn decodes_current_discovery_request() {
        let request = hex::decode(
            "ba539dab685df1c59ba406ec900f48e8249d28821c6e7149309d3fc289002201\
             ee5a9a7b4fec49402ac54510cb744a96ff0f8709e13bf6858e2051c321db615e",
        )
        .unwrap();
        assert_eq!(decode_packet(&request), Some(Packet::Request));
    }

    #[test]
    fn encodes_current_server_data() {
        for (accepts_self_signed, authentication_flags) in [(false, "0100"), (true, "0101")] {
            let response = encode_response(
                99,
                0x9bb64bcf14727bdb,
                "Dedicated Server",
                "Creative level",
                1,
                0,
                10,
                false,
                accepts_self_signed,
            )
            .unwrap();
            let mut payload = response[CHECKSUM_SIZE..].to_vec();
            decrypt(&mut payload).unwrap();
            let padding = usize::from(*payload.last().unwrap());
            payload.truncate(payload.len() - padding);
            assert_eq!(
                usize::from(u16::from_le_bytes(payload[..2].try_into().unwrap())),
                payload.len()
            );
            let application_length =
                u32::from_le_bytes(payload[20..24].try_into().unwrap()) as usize;
            let server_data = hex::decode(&payload[24..24 + application_length]).unwrap();
            assert_eq!(
                hex::encode(server_data),
                format!(
                    "071044656469636174656420536572766572a62307312e32362e3730\
             0e4372656174697665206c6576656c0014020000{authentication_flags}103962623634626366313437323762646208"
                )
            );
        }
    }

    #[test]
    fn message_packet_roundtrip() {
        let message = encode_message(99, 42, "CONNECTREQUEST 7 offer").unwrap();
        assert_eq!(
            decode_packet(&message),
            Some(Packet::Message {
                sender_id: 99,
                recipient_id: 42,
                data: "CONNECTREQUEST 7 offer".to_owned(),
            })
        );
    }

    #[test]
    fn ping_pong_message_packet() {
        let ping = encode_message(42, 99, "Ping").unwrap();
        assert_eq!(
            decode_packet(&ping),
            Some(Packet::Message {
                sender_id: 42,
                recipient_id: 99,
                data: "Ping".to_owned(),
            })
        );
        let pong = encode_message(99, 42, "Pong").unwrap();
        assert_eq!(
            decode_packet(&pong),
            Some(Packet::Message {
                sender_id: 99,
                recipient_id: 42,
                data: "Pong".to_owned(),
            })
        );
    }

    #[test]
    fn reliable_message_and_ack_roundtrip() {
        let reliable =
            encode_reliable_message(99, 42, 0x1122_3344_5566_7788, 7, "CONNECTREQUEST 1 offer")
                .unwrap();
        assert_eq!(
            decode_packet(&reliable),
            Some(Packet::Reliable {
                sender_id: 99,
                recipient_id: 42,
                nonce: 0x1122_3344_5566_7788,
                sequence: 7,
                data: "CONNECTREQUEST 1 offer".to_owned(),
            })
        );

        let ack = encode_acknowledgement(42, 99, 0x1122_3344_5566_7788, 7).unwrap();
        assert_eq!(
            decode_packet(&ack),
            Some(Packet::Acknowledgement {
                sender_id: 42,
                recipient_id: 99,
                nonce: 0x1122_3344_5566_7788,
                sequence: 7,
            })
        );
    }

    #[test]
    fn rejects_reliable_and_ack_without_reliable_flag() {
        let mut ack_payload = encode_frame(ACKNOWLEDGEMENT_PACKET, 42, &[0; 24]);
        ack_payload[12] = 0;

        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(KEY.as_slice()).unwrap();
        mac.update(&ack_payload);
        let checksum = mac.finalize().into_bytes();
        let padding = 16 - ack_payload.len() % 16;
        ack_payload.resize(ack_payload.len() + padding, padding as u8);
        encrypt(&mut ack_payload);

        let mut raw = Vec::with_capacity(CHECKSUM_SIZE + ack_payload.len());
        raw.extend_from_slice(&checksum);
        raw.extend_from_slice(&ack_payload);
        assert_eq!(decode_packet(&raw), None);
    }

    #[test]
    fn rejects_reliable_with_mismatched_inner_routing() {
        let inner_body = encode_message_body(42, "Ping").unwrap();
        let inner_frame = encode_frame(MESSAGE_PACKET, 100, &inner_body);
        let mut body = Vec::with_capacity(24 + inner_frame.len());
        body.extend_from_slice(&42u64.to_le_bytes());
        body.extend_from_slice(&1u64.to_le_bytes());
        body.extend_from_slice(&1u64.to_le_bytes());
        body.extend_from_slice(&inner_frame);
        let packet = encode_packet(RELIABLE_PACKET, 99, &body).unwrap();
        assert_eq!(decode_packet(&packet), None);
    }

    #[test]
    fn large_reliable_message_caps_declared_length() {
        let large_signal = "x".repeat(1400);
        let packet = encode_reliable_message(99, 42, 123, 1, &large_signal).unwrap();
        assert_eq!(
            decode_packet(&packet),
            Some(Packet::Reliable {
                sender_id: 99,
                recipient_id: 42,
                nonce: 123,
                sequence: 1,
                data: large_signal,
            })
        );
    }
}
