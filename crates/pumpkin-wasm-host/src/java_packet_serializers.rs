//! Serializers for clientbound Java packets whose WIT records nest other records.
//!
//! `pumpkin-codegen` cannot map these field by field. `generated_packets::serialize_java_packet`
//! dispatches to them; the list lives in `MANUAL_JAVA_SERIALIZERS` in the codegen.

use bytes::Bytes;
use pumpkin_protocol::java::client::play::{
    CPlayerInfoUpdate, InitChat, Player, PlayerAction as ProtocolPlayerAction,
};
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;

use crate::pumpkin::plugin::java_packets::{
    CPlayerInfoUpdate as WitPlayerInfoUpdate, PlayerAction,
};
use crate::uuid::UuidExt;

/// Serializes `c-player-info-update`.
///
/// The `property` record of `add-player` is the attribute property from `attributes.wit`, which is
/// not a game profile property, so an `add-player` that carries properties cannot be written and
/// the packet is not sent.
#[must_use]
pub fn player_info_update(
    data: &WitPlayerInfoUpdate,
    version: JavaMinecraftVersion,
) -> Option<Bytes> {
    if data.players.iter().any(|player| {
        player.actions.iter().any(
            |action| matches!(action, PlayerAction::AddPlayer(add) if !add.properties.is_empty()),
        )
    }) {
        return None;
    }

    let display_names: Vec<Vec<Option<TextComponent>>> = data
        .players
        .iter()
        .map(|player| {
            player
                .actions
                .iter()
                .map(|action| match action {
                    PlayerAction::UpdateDisplayName(Some(name)) => {
                        Some(TextComponent::text(name.clone()))
                    }
                    _ => None,
                })
                .collect()
        })
        .collect();

    let actions: Vec<Vec<ProtocolPlayerAction>> = data
        .players
        .iter()
        .zip(&display_names)
        .map(|(player, names)| {
            player
                .actions
                .iter()
                .zip(names)
                .map(|(action, display_name)| match action {
                    PlayerAction::AddPlayer(add) => ProtocolPlayerAction::AddPlayer {
                        name: &add.name,
                        properties: &[],
                    },
                    PlayerAction::InitializeChat(chat) => {
                        ProtocolPlayerAction::InitializeChat(chat.as_ref().map(|chat| InitChat {
                            session_id: crate::pumpkin::plugin::uuid::Uuid::from_wit(
                                &chat.session_id,
                            ),
                            expires_at: chat.expires_at,
                            public_key: chat.public_key.clone().into_boxed_slice(),
                            signature: chat.signature.clone().into_boxed_slice(),
                        }))
                    }
                    PlayerAction::UpdateGameMode(mode) => {
                        ProtocolPlayerAction::UpdateGameMode((*mode).into())
                    }
                    PlayerAction::UpdateListed(listed) => {
                        ProtocolPlayerAction::UpdateListed(*listed)
                    }
                    PlayerAction::UpdateLatency(latency) => {
                        ProtocolPlayerAction::UpdateLatency((*latency).into())
                    }
                    PlayerAction::UpdateDisplayName(_) => {
                        ProtocolPlayerAction::UpdateDisplayName(display_name.as_ref())
                    }
                    PlayerAction::UpdateListOrder(order) => {
                        ProtocolPlayerAction::UpdateListOrder((*order).into())
                    }
                    PlayerAction::UpdateHat(show) => ProtocolPlayerAction::UpdateHat(*show),
                })
                .collect()
        })
        .collect();

    let players: Vec<Player> = data
        .players
        .iter()
        .zip(&actions)
        .map(|(player, actions)| Player {
            uuid: crate::pumpkin::plugin::uuid::Uuid::from_wit(&player.uuid),
            actions,
        })
        .collect();

    let packet = CPlayerInfoUpdate::new(data.actions, &players);
    let mut buf = Vec::new();
    pumpkin_core::net::java::JavaClient::write_packet_for_version(&packet, version, &mut buf)
        .unwrap();
    Some(buf.into())
}

#[cfg(test)]
mod tests {
    use super::player_info_update;
    use crate::pumpkin::plugin::java_packets::{
        CPlayerInfoUpdate as WitPlayerInfoUpdate, InitChat as WitInitChat, Player as WitPlayer,
        PlayerAction, PlayerActionAddPlayer, Property,
    };
    use crate::pumpkin::plugin::uuid::Uuid as WitUuid;
    use bytes::Bytes;
    use pumpkin_protocol::VarInt;
    use pumpkin_protocol::java::client::play::{
        CPlayerInfoUpdate, InitChat, Player, PlayerAction as ProtocolPlayerAction,
    };
    use pumpkin_util::text::TextComponent;
    use pumpkin_util::version::JavaMinecraftVersion;

    const VERSION: JavaMinecraftVersion = JavaMinecraftVersion::V_26_4;
    const UUID: uuid::Uuid = uuid::Uuid::from_u128(0x0123_4567_89ab_cdef_0011_2233_4455_6677);

    fn wit_uuid() -> WitUuid {
        let (high, low) = UUID.as_u64_pair();
        WitUuid { high, low }
    }

    fn native(packet: &CPlayerInfoUpdate) -> Bytes {
        let mut buf = Vec::new();
        pumpkin_core::net::java::JavaClient::write_packet_for_version(packet, VERSION, &mut buf)
            .unwrap();
        buf.into()
    }

    #[test]
    fn player_info_update_matches_native_packet() {
        let display_name = TextComponent::text("Lobby");
        let native_actions = [
            ProtocolPlayerAction::AddPlayer {
                name: "Header",
                properties: &[],
            },
            ProtocolPlayerAction::UpdateListed(true),
            ProtocolPlayerAction::UpdateLatency(VarInt(0)),
            ProtocolPlayerAction::UpdateDisplayName(Some(&display_name)),
            ProtocolPlayerAction::UpdateListOrder(VarInt(3)),
        ];
        let native_players = [Player {
            uuid: UUID,
            actions: &native_actions,
        }];
        let expected = native(&CPlayerInfoUpdate::new(0x79, &native_players));

        let wit = WitPlayerInfoUpdate {
            actions: 0x79,
            players: vec![WitPlayer {
                uuid: wit_uuid(),
                actions: vec![
                    PlayerAction::AddPlayer(PlayerActionAddPlayer {
                        name: "Header".to_string(),
                        properties: Vec::new(),
                    }),
                    PlayerAction::UpdateListed(true),
                    PlayerAction::UpdateLatency(0),
                    PlayerAction::UpdateDisplayName(Some("Lobby".to_string())),
                    PlayerAction::UpdateListOrder(3),
                ],
            }],
        };

        assert_eq!(player_info_update(&wit, VERSION), Some(expected));
    }

    #[test]
    fn player_info_update_maps_chat_session_and_updates_of_several_players() {
        let native_first = [
            ProtocolPlayerAction::InitializeChat(Some(InitChat {
                session_id: UUID,
                expires_at: 42,
                public_key: vec![1, 2, 3].into_boxed_slice(),
                signature: vec![4, 5].into_boxed_slice(),
            })),
            ProtocolPlayerAction::UpdateGameMode(VarInt(1)),
        ];
        let native_second = [
            ProtocolPlayerAction::InitializeChat(None),
            ProtocolPlayerAction::UpdateGameMode(VarInt(3)),
        ];
        let native_players = [
            Player {
                uuid: UUID,
                actions: &native_first,
            },
            Player {
                uuid: uuid::Uuid::nil(),
                actions: &native_second,
            },
        ];
        let expected = native(&CPlayerInfoUpdate::new(0x06, &native_players));

        let wit = WitPlayerInfoUpdate {
            actions: 0x06,
            players: vec![
                WitPlayer {
                    uuid: wit_uuid(),
                    actions: vec![
                        PlayerAction::InitializeChat(Some(WitInitChat {
                            session_id: wit_uuid(),
                            expires_at: 42,
                            public_key: vec![1, 2, 3],
                            signature: vec![4, 5],
                        })),
                        PlayerAction::UpdateGameMode(1),
                    ],
                },
                WitPlayer {
                    uuid: WitUuid { high: 0, low: 0 },
                    actions: vec![
                        PlayerAction::InitializeChat(None),
                        PlayerAction::UpdateGameMode(3),
                    ],
                },
            ],
        };

        assert_eq!(player_info_update(&wit, VERSION), Some(expected));
    }

    #[test]
    fn player_info_update_with_attribute_properties_is_not_sent() {
        let wit = WitPlayerInfoUpdate {
            actions: 0x01,
            players: vec![WitPlayer {
                uuid: wit_uuid(),
                actions: vec![PlayerAction::AddPlayer(PlayerActionAddPlayer {
                    name: "Skinned".to_string(),
                    properties: vec![Property {
                        id: 0,
                        value: 1.0,
                        modifiers: Vec::new(),
                    }],
                })],
            }],
        };

        assert_eq!(player_info_update(&wit, VERSION), None);
    }
}
