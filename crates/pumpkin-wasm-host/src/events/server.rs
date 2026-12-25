use crate::state::PluginHostState;
use crate::{
    events::{CleanupEvent, ToFromWasmEvent, consume_text_component},
    generated_packets,
    pumpkin::plugin::event::{
        BedrockConnectionPacketReceivedEvent as BedrockConnectionPacketReceivedEventData,
        BedrockConnectionPacketSentEvent as BedrockConnectionPacketSentEventData,
        ClientboundPacket,
        JavaConnectionPacketReceivedEvent as JavaConnectionPacketReceivedEventData,
        JavaConnectionPacketSentEvent as JavaConnectionPacketSentEventData, JavaConnectionState,
        MapInitializeEvent as MapInitializeEventData,
        PacketReceivedEvent as PacketReceivedEventData, PacketSentEvent as PacketSentEventData,
        PluginDisableEvent as PluginDisableEventData, PluginEnableEvent as PluginEnableEventData,
        RawPacket, ServerBroadcastEvent as ServerBroadcastEventData,
        ServerCommandEvent as ServerCommandEventData, ServerListPingAddress,
        ServerListPingEvent as ServerListPingEventData, ServerLoadEvent as ServerLoadEventData,
        ServerLoadType, ServerTickEndEvent as ServerTickEndEventData,
        ServerTickStartEvent as ServerTickStartEventData, ServerboundPacket,
        ServiceRegisterEvent as ServiceRegisterEventData,
        ServiceUnregisterEvent as ServiceUnregisterEventData,
        TabCompleteEvent as TabCompleteEventData,
    },
};
use pumpkin_core::net::ClientPlatform;
use pumpkin_core::plugin::server::{
    list_ping::ServerListPingEvent,
    map_initialize::MapInitializeEvent,
    packet::{
        BedrockConnectionPacketReceivedEvent, BedrockConnectionPacketSentEvent,
        JavaConnectionPacketReceivedEvent, JavaConnectionPacketSentEvent, PacketReceivedEvent,
        PacketSentEvent,
    },
    plugin_disable::PluginDisableEvent,
    plugin_enable::PluginEnableEvent,
    server_broadcast::ServerBroadcastEvent,
    server_command::ServerCommandEvent,
    server_load::{LoadType, ServerLoadEvent},
    server_tick_end::ServerTickEndEvent,
    server_tick_start::ServerTickStartEvent,
    service_register::ServiceRegisterEvent,
    service_unregister::ServiceUnregisterEvent,
    tab_complete::TabCompleteEvent,
};
use pumpkin_protocol::ConnectionState as ProtoConnectionState;

impl ToFromWasmEvent for PacketReceivedEvent {
    type Wit = PacketReceivedEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> Self::Wit {
        let player_res = state
            .add(self.player.clone())
            .expect("failed to add player resource");

        let packet = match self.player.client.as_ref() {
            // Typed view is 26.3
            // for older clients only valid after the multiversion plugin ran.
            ClientPlatform::Java(_) => generated_packets::deserialize_java_serverbound_packet(
                ProtoConnectionState::Play,
                self.packet_id,
                &self.payload,
                pumpkin_data::packet::CURRENT_MC_VERSION,
            )
            .map_or(ServerboundPacket::Unknown, ServerboundPacket::Java),
            ClientPlatform::Bedrock(_) => {
                generated_packets::deserialize_bedrock_serverbound_packet(
                    self.packet_id,
                    &self.payload,
                )
                .map_or(ServerboundPacket::Unknown, ServerboundPacket::Bedrock)
            }
            ClientPlatform::SimulatedPlayer(_) => ServerboundPacket::Unknown,
        };

        Self::Wit {
            player: player_res,
            packet,
            packet_id: self.packet_id,
            raw_payload: self.payload.to_vec(),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.packet_id = data.packet_id;
        self.payload = data.raw_payload.into();
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: Self::Wit, _state: &mut PluginHostState) -> Self {
        panic!("Modifying packets from WASM is not yet supported in this simple implementation.");
    }
}

impl ToFromWasmEvent for PacketSentEvent {
    type Wit = PacketSentEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> Self::Wit {
        let player_res = state
            .add(self.player.clone())
            .expect("failed to add player resource");

        let packet = match self.player.client.as_ref() {
            ClientPlatform::Java(_) => {
                generated_packets::clientbound_java_any_to_wit(self.packet.as_ref())
                    .map_or(ClientboundPacket::Unknown, ClientboundPacket::Java)
            }
            ClientPlatform::Bedrock(_) => {
                generated_packets::clientbound_bedrock_any_to_wit(self.packet.as_ref())
                    .map_or(ClientboundPacket::Unknown, ClientboundPacket::Bedrock)
            }
            ClientPlatform::SimulatedPlayer(_) => ClientboundPacket::Unknown,
        };

        Self::Wit {
            player: player_res,
            packet,
            packet_id: self.packet_id,
            raw_payload: self.payload.iter().copied().collect(),
            extra_packets: self
                .extra_packets
                .iter()
                .map(|(id, payload)| RawPacket {
                    packet_id: *id,
                    payload: payload.to_vec(),
                })
                .collect(),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.packet_id = data.packet_id;
        self.payload = data.raw_payload.into();
        self.extra_packets = data
            .extra_packets
            .into_iter()
            .map(|p| (p.packet_id, p.payload.into()))
            .collect();
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: Self::Wit, _state: &mut PluginHostState) -> Self {
        panic!("Modifying packets from WASM is not yet supported.");
    }
}

const fn to_wasm_java_connection_state(state: ProtoConnectionState) -> JavaConnectionState {
    match state {
        ProtoConnectionState::HandShake => JavaConnectionState::Handshake,
        ProtoConnectionState::Status => JavaConnectionState::Status,
        ProtoConnectionState::Login | ProtoConnectionState::Transfer => JavaConnectionState::Login,
        ProtoConnectionState::Config => JavaConnectionState::Config,
        ProtoConnectionState::Play => JavaConnectionState::Play,
    }
}

impl ToFromWasmEvent for JavaConnectionPacketReceivedEvent {
    type Wit = JavaConnectionPacketReceivedEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            connection_id: self.connection_id,
            version: crate::player::to_wasm_java_version(self.version),
            state: to_wasm_java_connection_state(self.state),
            packet_id: self.packet_id,
            raw_payload: self.payload.to_vec(),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        data.cleanup_event(state);

        self.packet_id = data.packet_id;
        self.payload = data.raw_payload.into();
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: Self::Wit, _state: &mut PluginHostState) -> Self {
        panic!("Modifying packets from WASM is not yet supported.");
    }
}

impl ToFromWasmEvent for JavaConnectionPacketSentEvent {
    type Wit = JavaConnectionPacketSentEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            connection_id: self.connection_id,
            version: crate::player::to_wasm_java_version(self.version),
            state: to_wasm_java_connection_state(self.state),
            packet_id: self.packet_id,
            raw_payload: self.payload.to_vec(),
            extra_packets: self
                .extra_packets
                .iter()
                .map(|(id, payload)| RawPacket {
                    packet_id: *id,
                    payload: payload.to_vec(),
                })
                .collect(),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        data.cleanup_event(state);

        self.packet_id = data.packet_id;
        self.payload = data.raw_payload.into();
        self.extra_packets = data
            .extra_packets
            .into_iter()
            .map(|p| (p.packet_id, p.payload.into()))
            .collect();
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: Self::Wit, _state: &mut PluginHostState) -> Self {
        panic!("Modifying packets from WASM is not yet supported in this simple implementation.");
    }
}

impl ToFromWasmEvent for BedrockConnectionPacketReceivedEvent {
    type Wit = BedrockConnectionPacketReceivedEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            connection_id: self.connection_id,
            protocol_version: self.protocol_version,
            version: crate::player::to_wasm_bedrock_version(self.version),
            packet_id: self.packet_id,
            raw_payload: self.payload.to_vec(),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        data.cleanup_event(state);

        self.packet_id = data.packet_id;
        self.payload = data.raw_payload.into();
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: Self::Wit, _state: &mut PluginHostState) -> Self {
        panic!("Modifying packets from WASM is not yet supported in this simple implementation.");
    }
}

impl ToFromWasmEvent for BedrockConnectionPacketSentEvent {
    type Wit = BedrockConnectionPacketSentEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            connection_id: self.connection_id,
            protocol_version: self.protocol_version,
            version: crate::player::to_wasm_bedrock_version(self.version),
            packet_id: self.packet_id,
            raw_payload: self.payload.to_vec(),
            extra_packets: self
                .extra_packets
                .iter()
                .map(|(id, payload)| RawPacket {
                    packet_id: *id,
                    payload: payload.to_vec(),
                })
                .collect(),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        data.cleanup_event(state);

        self.packet_id = data.packet_id;
        self.payload = data.raw_payload.into();
        self.extra_packets = data
            .extra_packets
            .into_iter()
            .map(|p| (p.packet_id, p.payload.into()))
            .collect();
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: Self::Wit, _state: &mut PluginHostState) -> Self {
        panic!("Modifying packets from WASM is not yet supported in this simple implementation.");
    }
}

impl ToFromWasmEvent for ServerCommandEvent {
    type Wit = ServerCommandEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            command: self.command.clone(),
            cancelled: self.cancelled,
        }
    }

    fn from_wasm_event(data: Self::Wit, _state: &mut PluginHostState) -> Self {
        Self {
            command: data.command,
            cancelled: data.cancelled,
        }
    }
}

impl ToFromWasmEvent for ServerBroadcastEvent {
    type Wit = ServerBroadcastEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> Self::Wit {
        let message = state
            .add(self.message.clone())
            .expect("failed to add text-component resource");
        let sender = state
            .add(self.sender.clone())
            .expect("failed to add text-component resource");

        Self::Wit {
            message,
            sender,
            cancelled: self.cancelled,
        }
    }

    fn from_wasm_event(data: Self::Wit, state: &mut PluginHostState) -> Self {
        Self {
            message: consume_text_component(state, &data.message),
            sender: consume_text_component(state, &data.sender),
            cancelled: data.cancelled,
        }
    }
}

impl ToFromWasmEvent for ServerListPingEvent {
    type Wit = ServerListPingEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> Self::Wit {
        let motd = state
            .add(self.motd.clone())
            .expect("failed to add text-component resource");

        Self::Wit {
            hostname: self.hostname().to_string(),
            address: ServerListPingAddress {
                host: self.address().host().to_string(),
                port: self.address().port(),
            },
            motd,
            max_players: self.max_players,
            num_players: self.num_players,
            favicon: self.favicon.clone(),
        }
    }

    fn from_wasm_event(data: Self::Wit, state: &mut PluginHostState) -> Self {
        Self {
            hostname: data.hostname,
            address:
                pumpkin_core::plugin::api::events::server::list_ping::ServerListPingAddress::new(
                    data.address.host,
                    data.address.port,
                ),
            motd: consume_text_component(state, &data.motd),
            max_players: data.max_players,
            num_players: data.num_players,
            favicon: data.favicon,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        let returned = Self::from_wasm_event(data, state);
        self.motd = returned.motd;
        self.max_players = returned.max_players;
        self.num_players = returned.num_players;
        self.favicon = returned.favicon;
    }
}

impl ToFromWasmEvent for ServerLoadEvent {
    type Wit = ServerLoadEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            load_type: match self.load_type {
                LoadType::Startup => ServerLoadType::Startup,
                LoadType::Reload => ServerLoadType::Reload,
            },
        }
    }

    fn from_wasm_event(data: Self::Wit, _state: &mut PluginHostState) -> Self {
        Self {
            load_type: match data.load_type {
                ServerLoadType::Startup => LoadType::Startup,
                ServerLoadType::Reload => LoadType::Reload,
            },
        }
    }
}

impl ToFromWasmEvent for ServerTickEndEvent {
    type Wit = ServerTickEndEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            tick: self.tick,
            duration_nanos: self.duration_nanos,
        }
    }

    fn from_wasm_event(data: Self::Wit, _state: &mut PluginHostState) -> Self {
        Self {
            tick: data.tick,
            duration_nanos: data.duration_nanos,
        }
    }
}

impl ToFromWasmEvent for TabCompleteEvent {
    type Wit = TabCompleteEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            buffer: self.buffer.clone(),
            completions: self.completions.clone(),
            cancelled: self.cancelled,
        }
    }

    fn from_wasm_event(data: Self::Wit, _state: &mut PluginHostState) -> Self {
        Self {
            buffer: data.buffer,
            completions: data.completions,
            cancelled: data.cancelled,
        }
    }
}

impl ToFromWasmEvent for PluginEnableEvent {
    type Wit = PluginEnableEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            plugin_name: self.plugin_name.clone(),
            cancelled: self.cancelled,
        }
    }

    fn from_wasm_event(data: Self::Wit, _state: &mut PluginHostState) -> Self {
        Self {
            plugin_name: data.plugin_name,
            cancelled: data.cancelled,
        }
    }
}

impl ToFromWasmEvent for PluginDisableEvent {
    type Wit = PluginDisableEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            plugin_name: self.plugin_name.clone(),
            cancelled: self.cancelled,
        }
    }

    fn from_wasm_event(data: Self::Wit, _state: &mut PluginHostState) -> Self {
        Self {
            plugin_name: data.plugin_name,
            cancelled: data.cancelled,
        }
    }
}

impl ToFromWasmEvent for ServiceRegisterEvent {
    type Wit = ServiceRegisterEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            service_name: self.service_name.clone(),
            cancelled: self.cancelled,
        }
    }

    fn from_wasm_event(data: Self::Wit, _state: &mut PluginHostState) -> Self {
        Self {
            service_name: data.service_name,
            cancelled: data.cancelled,
        }
    }
}

impl ToFromWasmEvent for ServiceUnregisterEvent {
    type Wit = ServiceUnregisterEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            service_name: self.service_name.clone(),
            cancelled: self.cancelled,
        }
    }

    fn from_wasm_event(data: Self::Wit, _state: &mut PluginHostState) -> Self {
        Self {
            service_name: data.service_name,
            cancelled: data.cancelled,
        }
    }
}

impl ToFromWasmEvent for ServerTickStartEvent {
    type Wit = ServerTickStartEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit { tick: self.tick }
    }

    fn from_wasm_event(data: Self::Wit, _state: &mut PluginHostState) -> Self {
        Self { tick: data.tick }
    }
}

impl ToFromWasmEvent for MapInitializeEvent {
    type Wit = MapInitializeEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            map_id: self.map_id,
        }
    }

    fn from_wasm_event(data: Self::Wit, _state: &mut PluginHostState) -> Self {
        Self {
            map_id: data.map_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_protocol::packet::MultiVersionJavaPacket;
    use pumpkin_util::text::TextComponent;
    use wasmtime::component::Resource;

    #[test]
    fn server_list_ping_applies_and_consumes_returned_resources() {
        let mut state = PluginHostState::new();
        let original_motd = TextComponent::text("Original");
        let returned_motd = TextComponent::text("Returned");
        let mut event = ServerListPingEvent::new(
            "original.example".to_string(),
            "127.0.0.1:25565"
                .parse()
                .expect("test address should parse"),
            original_motd,
            20,
            1,
            None,
        );
        let motd = state
            .add(returned_motd.clone())
            .expect("text component resource should be inserted");
        let motd_rep = motd.rep();
        let returned = ServerListPingEventData {
            hostname: "replacement.example".to_string(),
            address: ServerListPingAddress {
                host: "192.0.2.1".to_string(),
                port: 25_566,
            },
            motd,
            max_players: 40,
            num_players: 2,
            favicon: Some("data:image/png;base64,test".to_string()),
        };

        event.apply_wasm_event(returned, &mut state);

        assert_eq!(event.hostname(), "original.example");
        assert_eq!(event.address().host(), "127.0.0.1");
        assert_eq!(event.address().port(), 25_565);
        assert_eq!(event.motd, returned_motd);
        assert_eq!(event.max_players, 40);
        assert_eq!(event.num_players, 2);
        assert_eq!(event.favicon.as_deref(), Some("data:image/png;base64,test"));
        assert!(
            state
                .resource_table
                .get::<TextComponent>(&Resource::new_own(motd_rep))
                .is_err()
        );
    }

    const ACCEPT_TELEPORTATION_26_3: [u8; 33] = [
        0x01, 0x3F, 0xE0, 0, 0, 0, 0, 0, 0, 0x40, 0x52, 0x40, 0, 0, 0, 0, 0, 0x3F, 0xE0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0xC2, 0xB4, 0, 0,
    ];

    #[test]
    fn play_packet_is_not_decoded_as_config_packet_with_the_same_id() {
        let version = pumpkin_data::packet::CURRENT_MC_VERSION;
        let id = pumpkin_protocol::java::server::play::SConfirmTeleport::to_id(version);

        let packet = generated_packets::deserialize_java_serverbound_packet(
            ProtoConnectionState::Play,
            id,
            &ACCEPT_TELEPORTATION_26_3,
            version,
        );

        assert!(packet.is_none());
    }

    #[test]
    fn java_connection_state_mapping_parity() {
        assert_eq!(
            to_wasm_java_connection_state(ProtoConnectionState::HandShake),
            JavaConnectionState::Handshake
        );
        assert_eq!(
            to_wasm_java_connection_state(ProtoConnectionState::Status),
            JavaConnectionState::Status
        );
        assert_eq!(
            to_wasm_java_connection_state(ProtoConnectionState::Login),
            JavaConnectionState::Login
        );
        assert_eq!(
            to_wasm_java_connection_state(ProtoConnectionState::Transfer),
            JavaConnectionState::Login
        );
        assert_eq!(
            to_wasm_java_connection_state(ProtoConnectionState::Config),
            JavaConnectionState::Config
        );
        assert_eq!(
            to_wasm_java_connection_state(ProtoConnectionState::Play),
            JavaConnectionState::Play
        );
    }

    #[test]
    fn java_connection_packet_received_event_marshaling() {
        let mut state = PluginHostState::new();
        let payload = bytes::Bytes::from_static(&[1, 2, 3, 4]);
        let mut event = JavaConnectionPacketReceivedEvent::new(
            42,
            pumpkin_util::version::JavaMinecraftVersion::V_1_20_2,
            ProtoConnectionState::Login,
            0x00,
            payload,
        );

        let data = event.to_wasm_event(&mut state);

        assert_eq!(data.connection_id, 42);
        assert_eq!(
            data.version,
            crate::pumpkin::plugin::player::JavaMinecraftVersion::V1202
        );
        assert_eq!(data.state, JavaConnectionState::Login);
        assert_eq!(data.packet_id, 0x00);
        assert_eq!(data.raw_payload, vec![1, 2, 3, 4]);
        assert!(!data.cancelled);

        let modified_event = JavaConnectionPacketReceivedEventData {
            connection_id: 42,
            version: crate::pumpkin::plugin::player::JavaMinecraftVersion::V1202,
            state: JavaConnectionState::Login,
            packet_id: 0x05,
            raw_payload: vec![9, 8, 7],
            cancelled: true,
        };

        event.apply_wasm_event(modified_event, &mut state);
        assert_eq!(event.packet_id, 0x05);
        assert_eq!(&event.payload[..], &[9, 8, 7]);
        assert!(event.cancelled);
    }

    #[test]
    fn java_connection_packet_sent_event_marshaling() {
        let mut state = PluginHostState::new();
        let payload = bytes::Bytes::from_static(&[10, 20]);
        let mut event = JavaConnectionPacketSentEvent::new(
            99,
            pumpkin_util::version::JavaMinecraftVersion::V_1_16_4,
            ProtoConnectionState::HandShake,
            0x01,
            payload,
        );

        let data = event.to_wasm_event(&mut state);

        assert_eq!(data.connection_id, 99);
        assert_eq!(
            data.version,
            crate::pumpkin::plugin::player::JavaMinecraftVersion::V1164
        );
        assert_eq!(data.state, JavaConnectionState::Handshake);
        assert_eq!(data.packet_id, 0x01);
        assert_eq!(data.raw_payload, vec![10, 20]);
        assert!(data.extra_packets.is_empty());
        assert!(!data.cancelled);

        let modified_event = JavaConnectionPacketSentEventData {
            connection_id: 99,
            version: crate::pumpkin::plugin::player::JavaMinecraftVersion::V1164,
            state: JavaConnectionState::Handshake,
            packet_id: 0x02,
            raw_payload: vec![30, 40, 50],
            extra_packets: vec![RawPacket {
                packet_id: 0x03,
                payload: vec![60],
            }],
            cancelled: true,
        };

        event.apply_wasm_event(modified_event, &mut state);
        assert_eq!(event.packet_id, 0x02);
        assert_eq!(&event.payload[..], &[30, 40, 50]);
        assert_eq!(event.extra_packets.len(), 1);
        assert_eq!(event.extra_packets[0].0, 0x03);
        assert_eq!(&event.extra_packets[0].1[..], &[60]);
        assert!(event.cancelled);
    }

    #[test]
    fn java_version_round_trip() {
        use pumpkin_util::version::JavaMinecraftVersion as J;
        let versions = [
            J::V_1_7_2,
            J::V_1_7_6,
            J::V_1_8,
            J::V_1_9,
            J::V_1_9_1,
            J::V_1_9_2,
            J::V_1_9_3,
            J::V_1_10,
            J::V_1_11,
            J::V_1_11_1,
            J::V_1_12,
            J::V_1_12_1,
            J::V_1_12_2,
            J::V_1_13,
            J::V_1_13_1,
            J::V_1_13_2,
            J::V_1_14,
            J::V_1_14_1,
            J::V_1_14_2,
            J::V_1_14_3,
            J::V_1_14_4,
            J::V_1_15,
            J::V_1_15_1,
            J::V_1_15_2,
            J::V_1_16,
            J::V_1_16_1,
            J::V_1_16_2,
            J::V_1_16_3,
            J::V_1_16_4,
            J::V_1_17,
            J::V_1_17_1,
            J::V_1_18,
            J::V_1_18_2,
            J::V_1_19,
            J::V_1_19_1,
            J::V_1_19_3,
            J::V_1_19_4,
            J::V_1_20,
            J::V_1_20_2,
            J::V_1_20_3,
            J::V_1_20_5,
            J::V_1_21,
            J::V_1_21_2,
            J::V_1_21_4,
            J::V_1_21_5,
            J::V_1_21_6,
            J::V_1_21_7,
            J::V_1_21_9,
            J::V_1_21_11,
            J::V_26_1,
            J::V_26_2,
            J::V_26_3,
            J::V_26_4,
            J::Unknown,
        ];
        for v in versions {
            let wasm_v = crate::player::to_wasm_java_version(v);
            let round_trip = crate::player::from_wasm_java_version(wasm_v);
            assert_eq!(round_trip, v, "Failed round trip for version {v:?}");
        }
    }

    #[test]
    fn java_version_26_4_1_shares_the_wit_26_4_variant() {
        use crate::player::{from_wasm_java_version, to_wasm_java_version};
        use crate::pumpkin::plugin::player::JavaMinecraftVersion::V264;
        use pumpkin_util::version::JavaMinecraftVersion::{V_26_4, V_26_4_1};

        assert_eq!(to_wasm_java_version(V_26_4), V264);
        assert_eq!(to_wasm_java_version(V_26_4_1), V264);
        assert_eq!(from_wasm_java_version(V264), V_26_4);
    }

    #[test]
    fn bedrock_connection_packet_received_event_marshaling() {
        let mut state = PluginHostState::new();
        let payload = bytes::Bytes::from_static(&[0xAA, 0xBB]);
        let mut event = BedrockConnectionPacketReceivedEvent::new(
            77,
            671,
            pumpkin_util::version::BedrockMinecraftVersion::V_1_21,
            1,
            payload,
        );

        let data = event.to_wasm_event(&mut state);

        assert_eq!(data.connection_id, 77);
        assert_eq!(data.protocol_version, 671);
        assert_eq!(
            data.version,
            crate::pumpkin::plugin::player::BedrockMinecraftVersion::V121
        );
        assert_eq!(data.packet_id, 1);
        assert_eq!(data.raw_payload, vec![0xAA, 0xBB]);
        assert!(!data.cancelled);

        let modified = BedrockConnectionPacketReceivedEventData {
            connection_id: 77,
            protocol_version: 671,
            version: crate::pumpkin::plugin::player::BedrockMinecraftVersion::V121,
            packet_id: 1,
            raw_payload: vec![0xCC, 0xDD, 0xEE],
            cancelled: false,
        };
        event.apply_wasm_event(modified, &mut state);
        assert_eq!(&event.payload[..], &[0xCC, 0xDD, 0xEE]);
        assert!(!event.cancelled);
    }

    #[test]
    fn bedrock_connection_packet_sent_event_marshaling() {
        let mut state = PluginHostState::new();
        let payload = bytes::Bytes::from_static(&[1, 0]);
        let mut event = BedrockConnectionPacketSentEvent::new(
            88,
            2193,
            pumpkin_util::version::BedrockMinecraftVersion::V_1_26_51,
            143,
            payload,
        );

        let data = event.to_wasm_event(&mut state);
        assert_eq!(data.connection_id, 88);
        assert_eq!(data.protocol_version, 2193);
        assert_eq!(
            data.version,
            crate::pumpkin::plugin::player::BedrockMinecraftVersion::V12651
        );
        assert_eq!(data.packet_id, 143);
        assert!(data.extra_packets.is_empty());

        let modified = BedrockConnectionPacketSentEventData {
            connection_id: 88,
            protocol_version: 2193,
            version: crate::pumpkin::plugin::player::BedrockMinecraftVersion::V12651,
            packet_id: 143,
            raw_payload: vec![2, 0],
            extra_packets: vec![RawPacket {
                packet_id: 2,
                payload: vec![0, 0, 0, 0],
            }],
            cancelled: true,
        };
        event.apply_wasm_event(modified, &mut state);
        assert_eq!(event.packet_id, 143);
        assert_eq!(&event.payload[..], &[2, 0]);
        assert_eq!(event.extra_packets.len(), 1);
        assert_eq!(event.extra_packets[0].0, 2);
        assert_eq!(&event.extra_packets[0].1[..], &[0, 0, 0, 0]);
        assert!(event.cancelled);
    }
}
