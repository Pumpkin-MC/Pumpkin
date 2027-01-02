//! Packet fan-out from `World` to its players: all players, everyone but one, or players watching a chunk.

mod batch;
mod chat;
mod entity;

use crate::world::World;
use crate::{
    entity::{EntityBase, player::Player},
    net::{ClientPlatform, bedrock::BedrockClient, java::JavaClient},
};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::{BClientPacket, ClientPacket};
use pumpkin_util::math::vector2::Vector2;
use std::sync::Arc;
use tracing::error;

impl World {
    pub(crate) fn observes_packets(&self) -> bool {
        use crate::plugin::server::packet::PacketSentEvent;
        self.server
            .upgrade()
            .is_none_or(|server| server.plugin_manager.has_handlers::<PacketSentEvent>())
    }

    pub fn broadcast_java_clients<'a, P: ClientPacket>(
        packet: &P,
        recipients: impl Iterator<Item = &'a JavaClient>,
    ) {
        Self::broadcast_java_update(packet, recipients, || true, |_| false);
    }

    pub(in crate::world) fn encode_java_update<P: ClientPacket>(
        packet: &P,
    ) -> Option<bytes::Bytes> {
        match JavaClient::encode_packet(packet) {
            Ok(data) => Some(data),
            Err(pumpkin_protocol::ser::WritingError::UnsupportedVersion(_)) => None,
            Err(err) => {
                error!(
                    "Failed to serialize packet {}: {}",
                    std::any::type_name::<P>(),
                    err
                );
                None
            }
        }
    }

    fn broadcast_java_update<'a, P: ClientPacket>(
        packet: &P,
        recipients: impl Iterator<Item = &'a JavaClient>,
        observed: impl FnOnce() -> bool,
        group: impl FnOnce(&bytes::Bytes) -> bool,
    ) {
        let mut recipients = recipients.peekable();
        if recipients.peek().is_none() {
            return;
        }
        if let Some(data) = Self::encode_java_update(packet) {
            // Check for observers after serialization because a native serializer can register one.
            Self::send_java_update(&data, recipients, observed(), group);
        }
    }

    pub(in crate::world) fn send_java_update<'a>(
        data: &bytes::Bytes,
        recipients: impl Iterator<Item = &'a JavaClient>,
        observed: bool,
        group: impl FnOnce(&bytes::Bytes) -> bool,
    ) {
        if !observed && group(data) {
            return;
        }
        for recipient in recipients {
            if !observed && recipient.version.load() == CURRENT_MC_VERSION {
                recipient.enqueue_unobserved_update(data, None);
            } else {
                recipient.try_enqueue_packet(data.clone());
            }
        }
    }

    pub(in crate::world) fn broadcast_java_subset<'a, P: ClientPacket>(
        &self,
        packet: &P,
        players: impl Iterator<Item = &'a Arc<Player>>,
    ) {
        let clients: Vec<_> = players
            .filter(|player| player.client.java().is_some())
            .map(|player| &player.client)
            .collect();
        let recipients = clients.iter().filter_map(|client| client.java());
        Self::broadcast_java_update(
            packet,
            recipients,
            || self.observes_packets(),
            |data| crate::net::java::PacketBatch::send_filtered(&clients, data),
        );
    }

    pub(crate) fn broadcast_java_players<'a, P: ClientPacket>(
        packet: &P,
        players: impl Iterator<Item = &'a Arc<Player>>,
    ) {
        Self::broadcast_java_clients(
            packet,
            players.filter_map(|player| match player.client.as_ref() {
                ClientPlatform::Java(java_client) => Some(java_client),
                ClientPlatform::Bedrock(_) | ClientPlatform::SimulatedPlayer(_) => None,
            }),
        );
    }

    pub(in crate::world) fn broadcast_bedrock_grouped<'a, P: BClientPacket>(
        packet: &P,
        recipients: impl Iterator<Item = &'a Arc<BedrockClient>>,
    ) {
        for recipient in recipients {
            recipient.try_enqueue_broadcast_packet(packet);
        }
    }

    /// Broadcasts a packet to all connected players within the world.
    /// Please avoid this as we want to replace it with `broadcast_editioned`
    ///
    /// Sends the specified packet to every player currently logged in to the world.
    ///
    /// **Note:** This function acquires a lock on the `current_players` map, ensuring thread safety.
    pub fn broadcast_packet_all<P: ClientPacket>(&self, packet: &P) {
        let players = self.players.load();
        Self::broadcast_java_players(packet, players.iter());
    }

    pub fn broadcast_bedrock_all<P: BClientPacket>(&self, packet: &P) {
        let players = self.players.load();
        Self::broadcast_bedrock_grouped(
            packet,
            players.iter().filter_map(|p| match p.client.as_ref() {
                ClientPlatform::Bedrock(be) => Some(be),
                ClientPlatform::Java(_) | ClientPlatform::SimulatedPlayer(_) => None,
            }),
        );
    }

    // This should replace broadcast_packet_all at some point
    pub fn broadcast_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        Self::broadcast_editioned_to(je_packet, be_packet, self.players.load().iter());
    }

    pub(crate) fn broadcast_editioned_to<'a, J: ClientPacket, B: BClientPacket>(
        je_packet: &J,
        be_packet: &B,
        players: impl Iterator<Item = &'a Arc<Player>> + Clone,
    ) {
        Self::broadcast_java_players(je_packet, players.clone());
        Self::broadcast_bedrock_grouped(
            be_packet,
            players.filter_map(|player| player.client.bedrock()),
        );
    }

    pub fn broadcast_packet_except_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        except: &[uuid::Uuid],
        je_packet: &J,
        be_packet: &B,
    ) {
        let players = self.players.load();
        self.broadcast_java_subset(
            je_packet,
            players
                .iter()
                .filter(|p| !except.contains(&p.gameprofile.id)),
        );
        Self::broadcast_bedrock_grouped(
            be_packet,
            players.iter().filter_map(|p| {
                if except.contains(&p.gameprofile.id) {
                    return None;
                }
                match p.client.as_ref() {
                    ClientPlatform::Bedrock(be_client) => Some(be_client),
                    ClientPlatform::Java(_) | ClientPlatform::SimulatedPlayer(_) => None,
                }
            }),
        );
    }

    pub(in crate::world) fn broadcast_bedrock_actor_data<B: BClientPacket>(
        &self,
        except: uuid::Uuid,
        packet: impl FnOnce() -> B,
    ) {
        let players = self.players.load();
        let mut recipients = players
            .iter()
            .filter(|p| p.gameprofile.id != except)
            .filter_map(|p| p.client.bedrock())
            .peekable();
        if recipients.peek().is_some() {
            Self::broadcast_bedrock_grouped(&packet(), recipients);
        }
    }

    /// Broadcasts a packet to all connected players within the world, excluding the specified players.
    ///
    /// Sends the specified packet to every player currently logged in to the world, excluding the players listed in the `except` parameter.
    ///
    /// **Note:** This function acquires a lock on the `current_players` map, ensuring thread safety.
    pub fn broadcast_packet_except<P: ClientPacket>(&self, except: &[uuid::Uuid], packet: &P) {
        let players = self.players.load();
        Self::broadcast_java_players(
            packet,
            players
                .iter()
                .filter(|candidate| !except.contains(&candidate.gameprofile.id)),
        );
    }

    pub(in crate::world) fn for_each_chunk_watcher(
        &self,
        chunk_pos: Vector2<i32>,
        mut visit: impl FnMut(&Arc<Player>),
    ) {
        let players = self.players.load_full();
        if players.len() <= 32 {
            for p in players.iter() {
                if p.watched_section
                    .load()
                    .is_within_distance(chunk_pos.x, chunk_pos.y)
                {
                    visit(p);
                }
            }
            return;
        }
        self.entity_index
            .for_each_chunk_watcher(&players, chunk_pos, visit);
    }

    /// Broadcasts a packet to all players who currently have the target chunk loaded.
    pub fn broadcast_to_chunk<P: ClientPacket>(&self, chunk_pos: Vector2<i32>, packet: &P) {
        let mut recipients = Vec::new();
        self.for_each_chunk_watcher(chunk_pos, |p| recipients.push(p.clone()));
        Self::broadcast_java_players(packet, recipients.iter());
    }

    pub fn broadcast_to_chunk_bedrock<P: BClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        packet: &P,
    ) {
        let mut recipients = Vec::new();
        self.for_each_chunk_watcher(chunk_pos, |player| {
            if player.client.bedrock().is_some() {
                recipients.push(player.clone());
            }
        });
        Self::broadcast_bedrock_grouped(
            packet,
            recipients.iter().filter_map(|p| p.client.bedrock()),
        );
    }

    pub fn broadcast_to_chunk_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        je_packet: &J,
        be_packet: &B,
    ) {
        let mut watchers = Vec::new();
        self.for_each_chunk_watcher(chunk_pos, |p| watchers.push(p.clone()));
        let mut java_recipients = Vec::new();
        let mut bedrock_recipients = Vec::new();

        for p in &watchers {
            match p.client.as_ref() {
                ClientPlatform::Java(java_client) => java_recipients.push(java_client),
                ClientPlatform::Bedrock(be_client) => bedrock_recipients.push(be_client),
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        Self::broadcast_java_clients(je_packet, java_recipients.into_iter());
        Self::broadcast_bedrock_grouped(be_packet, bedrock_recipients.into_iter());
    }

    /// Broadcasts a packet to chunk watchers, excluding specific players.
    pub fn broadcast_to_chunk_except<P: ClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        except: &[uuid::Uuid],
        packet: &P,
    ) {
        let mut recipients = Vec::new();
        self.for_each_chunk_watcher(chunk_pos, |p| {
            if !except.contains(&p.get_entity().entity_uuid) {
                recipients.push(p.clone());
            }
        });
        Self::broadcast_java_players(packet, recipients.iter());
    }

    pub fn broadcast_to_chunk_except_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        except: &[uuid::Uuid],
        je_packet: &J,
        be_packet: &B,
    ) {
        let mut watchers = Vec::new();
        self.for_each_chunk_watcher(chunk_pos, |p| {
            if !except.contains(&p.get_entity().entity_uuid) {
                watchers.push(p.clone());
            }
        });

        let mut java_recipients = Vec::new();
        let mut bedrock_recipients = Vec::new();

        for p in &watchers {
            match p.client.as_ref() {
                ClientPlatform::Java(java_client) => java_recipients.push(java_client),
                ClientPlatform::Bedrock(be_client) => bedrock_recipients.push(be_client),
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        Self::broadcast_java_clients(je_packet, java_recipients.into_iter());
        Self::broadcast_bedrock_grouped(be_packet, bedrock_recipients.into_iter());
    }
}
