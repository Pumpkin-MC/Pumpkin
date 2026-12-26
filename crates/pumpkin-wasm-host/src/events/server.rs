use crate::{
    generated_packets,
    pumpkin::plugin::event::{ClientboundPacket, JavaConnectionState, ServerboundPacket},
};
use pumpkin_core::{
    net::ClientPlatform,
    plugin::server::packet::{PacketReceivedEvent, PacketSentEvent},
};
use pumpkin_protocol::ConnectionState as ProtoConnectionState;

pub(super) fn serverbound(event: &PacketReceivedEvent) -> ServerboundPacket {
    match event.player.client.as_ref() {
        // Older clients require translation to the current protocol before decoding.
        ClientPlatform::Java(_) => generated_packets::deserialize_java_serverbound_packet(
            ProtoConnectionState::Play,
            event.packet_id,
            &event.payload,
            pumpkin_data::packet::CURRENT_MC_VERSION,
        )
        .map_or(ServerboundPacket::Unknown, ServerboundPacket::Java),
        ClientPlatform::Bedrock(_) => generated_packets::deserialize_bedrock_serverbound_packet(
            event.packet_id,
            &event.payload,
        )
        .map_or(ServerboundPacket::Unknown, ServerboundPacket::Bedrock),
        ClientPlatform::SimulatedPlayer(_) => ServerboundPacket::Unknown,
    }
}

pub(super) fn clientbound(event: &PacketSentEvent) -> ClientboundPacket {
    match event.player.client.as_ref() {
        ClientPlatform::Java(_) => {
            generated_packets::clientbound_java_any_to_wit(event.packet.as_ref())
                .map_or(ClientboundPacket::Unknown, ClientboundPacket::Java)
        }
        ClientPlatform::Bedrock(_) => {
            generated_packets::clientbound_bedrock_any_to_wit(event.packet.as_ref())
                .map_or(ClientboundPacket::Unknown, ClientboundPacket::Bedrock)
        }
        ClientPlatform::SimulatedPlayer(_) => ClientboundPacket::Unknown,
    }
}

impl From<ProtoConnectionState> for JavaConnectionState {
    fn from(state: ProtoConnectionState) -> Self {
        match state {
            ProtoConnectionState::HandShake => Self::Handshake,
            ProtoConnectionState::Status => Self::Status,
            ProtoConnectionState::Login | ProtoConnectionState::Transfer => Self::Login,
            ProtoConnectionState::Config => Self::Config,
            ProtoConnectionState::Play => Self::Play,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        events::ToFromWasmEvent,
        pumpkin::plugin::event::{
            BedrockConnectionPacketReceivedEvent as BedrockConnectionPacketReceivedEventData,
            BedrockConnectionPacketSentEvent as BedrockConnectionPacketSentEventData,
            JavaConnectionPacketReceivedEvent as JavaConnectionPacketReceivedEventData,
            JavaConnectionPacketSentEvent as JavaConnectionPacketSentEventData, RawPacket,
            ServerListPingAddress, ServerListPingEvent as ServerListPingEventData,
        },
        state::PluginHostState,
    };
    use pumpkin_core::plugin::server::{
        list_ping::ServerListPingEvent,
        packet::{
            BedrockConnectionPacketReceivedEvent, BedrockConnectionPacketSentEvent,
            JavaConnectionPacketReceivedEvent, JavaConnectionPacketSentEvent,
        },
    };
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

        event
            .apply_wasm_event(returned, &mut state)
            .expect("event conversion failed");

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
            JavaConnectionState::from(ProtoConnectionState::HandShake),
            JavaConnectionState::Handshake
        );
        assert_eq!(
            JavaConnectionState::from(ProtoConnectionState::Status),
            JavaConnectionState::Status
        );
        assert_eq!(
            JavaConnectionState::from(ProtoConnectionState::Login),
            JavaConnectionState::Login
        );
        assert_eq!(
            JavaConnectionState::from(ProtoConnectionState::Transfer),
            JavaConnectionState::Login
        );
        assert_eq!(
            JavaConnectionState::from(ProtoConnectionState::Config),
            JavaConnectionState::Config
        );
        assert_eq!(
            JavaConnectionState::from(ProtoConnectionState::Play),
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

        let data = event
            .to_wasm_event(&mut state)
            .expect("event conversion failed");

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
            extra_packets: vec![RawPacket {
                packet_id: 0x03,
                payload: vec![60],
            }],
            cancelled: true,
        };

        event
            .apply_wasm_event(modified_event, &mut state)
            .expect("event conversion failed");
        assert_eq!(event.packet_id, 0x05);
        assert_eq!(&event.payload[..], &[9, 8, 7]);
        assert_eq!(event.extra_packets, [(0x03, vec![60].into())]);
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

        let data = event
            .to_wasm_event(&mut state)
            .expect("event conversion failed");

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

        event
            .apply_wasm_event(modified_event, &mut state)
            .expect("event conversion failed");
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
            let wasm_v = crate::pumpkin::plugin::player::JavaMinecraftVersion::from(v);
            let round_trip = J::from(wasm_v);
            assert_eq!(round_trip, v, "Failed round trip for version {v:?}");
        }
    }

    #[test]
    fn java_version_26_4_1_shares_the_wit_26_4_variant() {
        use crate::pumpkin::plugin::player::JavaMinecraftVersion as Wit;
        use pumpkin_util::version::JavaMinecraftVersion as Core;

        assert_eq!(Wit::from(Core::V_26_4), Wit::V264);
        assert_eq!(Wit::from(Core::V_26_4_1), Wit::V264);
        assert_eq!(Core::from(Wit::V264), Core::V_26_4);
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

        let data = event
            .to_wasm_event(&mut state)
            .expect("event conversion failed");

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
            extra_packets: Vec::new(),
            cancelled: false,
        };
        event
            .apply_wasm_event(modified, &mut state)
            .expect("event conversion failed");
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

        let data = event
            .to_wasm_event(&mut state)
            .expect("event conversion failed");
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
        event
            .apply_wasm_event(modified, &mut state)
            .expect("event conversion failed");
        assert_eq!(event.packet_id, 143);
        assert_eq!(&event.payload[..], &[2, 0]);
        assert_eq!(event.extra_packets.len(), 1);
        assert_eq!(event.extra_packets[0].0, 2);
        assert_eq!(&event.extra_packets[0].1[..], &[0, 0, 0, 0]);
        assert!(event.cancelled);
    }
}
