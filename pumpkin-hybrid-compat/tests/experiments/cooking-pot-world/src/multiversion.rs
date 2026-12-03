//! Instances whose mods are built for an older Minecraft (1.20.5-26.2): the host admits only
//! that version's clients, through upstream's `pumpkin-java-multiversion` translator linked
//! natively instead of loaded as its WASM plugin.
//!
//! The launcher picks the version from the mods' `minecraft` dependency, as a Java mod server
//! is the version its mods are built for, and passes it in `PUMPKIN_HYBRID_MINECRAFT`. The core
//! fires the packet events and admits the versions in `java_versions`; the handlers below do
//! what the plugin's WASM glue does. A 26.3 instance registers nothing, so its clients pay no
//! per-packet event.

use std::sync::Arc;

use pumpkin_core::{
    entity::player::Player,
    plugin::{
        BoxFuture, EventRwHandler,
        api::{
            EventPriority,
            player::{player_leave::PlayerLeaveEvent, player_login::PlayerLoginEvent},
        },
        server::packet::{
            JavaConnectionPacketReceivedEvent, JavaConnectionPacketSentEvent, PacketReceivedEvent,
            PacketSentEvent,
        },
    },
    server::Server,
};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_hybrid_compat::Result;
use pumpkin_java_multiversion::{
    legacy::{KNOWN_VERSIONS, ids},
    packet::translator::{JavaConnectionState, PacketTranslator},
    translate::{chunk, entity_data, tags},
};
use pumpkin_protocol::ConnectionState;
use pumpkin_util::{text::TextComponent, version::JavaMinecraftVersion};

const NAME: &str = "pumpkin-java-multiversion";

/// The protocol version of a Minecraft release: the newest known one at or below it in the
/// same `major.minor` (1.21.1 is 1.21's protocol).
fn protocol_version(release: &str) -> Option<JavaMinecraftVersion> {
    let parts = |text: &str| -> Option<Vec<u32>> {
        text.split('.').map(|part| part.parse().ok()).collect()
    };
    let wanted = parts(release)?;
    KNOWN_VERSIONS
        .iter()
        .chain([&CURRENT_MC_VERSION])
        .copied()
        .filter_map(|version| Some((version, parts(&version.to_string())?)))
        .filter(|(_, known)| known[..2] == wanted[..2.min(wanted.len())] && *known <= wanted)
        .max_by(|(_, left), (_, right)| left.cmp(right))
        .map(|(version, _)| version)
}

/// The instance's client version, when the launcher chose one older than the native 26.3.
pub(super) fn pinned() -> Result<Option<(String, JavaMinecraftVersion)>> {
    let Ok(release) = std::env::var("PUMPKIN_HYBRID_MINECRAFT") else {
        return Ok(None);
    };
    let version = protocol_version(&release)
        .ok_or_else(|| format!("{NAME}: Minecraft {release} no tiene traducción de clientes"))?;
    Ok((version != CURRENT_MC_VERSION).then_some((release, version)))
}

/// Admits only `version`'s clients and registers the translating handlers.
pub(super) fn register(server: &Arc<Server>, release: String, version: JavaMinecraftVersion) {
    let manager = &server.plugin_manager;
    manager.java_versions.register(NAME, [version]);
    // As the plugin: first to see what a client sends, last to touch what it gets.
    manager.register_blocking::<PacketReceivedEvent, _>(
        Arc::new(Translator),
        EventPriority::Highest,
        None,
    );
    manager.register_blocking::<PacketSentEvent, _>(
        Arc::new(Translator),
        EventPriority::Lowest,
        None,
    );
    manager.register_blocking::<JavaConnectionPacketReceivedEvent, _>(
        Arc::new(Translator),
        EventPriority::Highest,
        None,
    );
    manager.register_blocking::<JavaConnectionPacketSentEvent, _>(
        Arc::new(Translator),
        EventPriority::Lowest,
        None,
    );
    manager.register_blocking::<PlayerLeaveEvent, _>(
        Arc::new(Translator),
        EventPriority::Lowest,
        None,
    );
    // The core always admits its own version; the instance's mods are for another one.
    manager.register_blocking::<PlayerLoginEvent, _>(
        Arc::new(Pinned {
            release: release.clone(),
            version,
        }),
        EventPriority::Highest,
        None,
    );
    println!("{NAME}: instancia de Minecraft {release}, solo se admiten sus clientes");
}

/// Refuses clients of another version than the instance's.
struct Pinned {
    release: String,
    version: JavaMinecraftVersion,
}

impl EventRwHandler<PlayerLoginEvent> for Pinned {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerLoginEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let version = event
                .player
                .client
                .java()
                .map(|client| client.version.load());
            if version != Some(self.version) {
                event.cancelled = true;
                event.kick_message = TextComponent::text(format!(
                    "Este servidor es Minecraft {}: sus mods son para esa versión",
                    self.release
                ));
            }
        })
    }
}

struct Translator;

fn version(player: &Player) -> Option<JavaMinecraftVersion> {
    let version = player.client.java()?.version.load();
    (version != CURRENT_MC_VERSION).then_some(version)
}

/// Key of the client's per-connection translation state.
fn viewer(player: &Player) -> u128 {
    player.gameprofile.id.as_u128()
}

const fn state(state: ConnectionState) -> JavaConnectionState {
    match state {
        ConnectionState::HandShake => JavaConnectionState::Handshake,
        ConnectionState::Status => JavaConnectionState::Status,
        // As the WASM host: a transfer logs in.
        ConnectionState::Login | ConnectionState::Transfer => JavaConnectionState::Login,
        ConnectionState::Config => JavaConnectionState::Config,
        ConnectionState::Play => JavaConnectionState::Play,
    }
}

impl EventRwHandler<PacketReceivedEvent> for Translator {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketReceivedEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(version) = version(&event.player) else {
                return;
            };
            let entity = &event.player.living_entity.entity;
            // An id with no current counterpart would reach the wrong handler.
            match PacketTranslator::translate_incoming_packet(
                event.packet_id,
                &event.payload,
                version,
                || (entity.yaw.load(), entity.pitch.load()),
            ) {
                Some((id, payload)) => {
                    event.packet_id = id;
                    event.payload = payload.into();
                }
                None => event.cancelled = true,
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for Translator {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(version) = version(&event.player) else {
                return;
            };
            let viewer = viewer(&event.player);
            let join = event.packet_id == ids::clientbound::play::LOGIN.current();
            if join {
                entity_data::join_viewer(viewer);
            }
            // Below 1.18 light is its own packet, built from the original chunk payload.
            let chunk = (event.packet_id
                == ids::clientbound::play::LEVEL_CHUNK_WITH_LIGHT.current())
            .then(|| event.payload.clone());
            match entity_data::for_viewer(viewer, || {
                PacketTranslator::translate_outgoing_packet(
                    event.packet_id,
                    &event.payload,
                    version,
                )
            }) {
                Some((id, payload)) => {
                    event.packet_id = id;
                    event.payload = payload.into();
                }
                None => event.cancelled = true,
            }
            if event.cancelled {
                return;
            }
            if join
                && let Some(payload) = tags::join_tags(version)
                && let Some(id) = PacketTranslator::translate_clientbound_packet_id(
                    ids::clientbound::play::UPDATE_TAGS.current(),
                    version,
                )
            {
                event.extra_packets.push((id, payload.into()));
            }
            if let Some(original) = chunk
                && let Some(light) = chunk::light_from_current(&original, version)
                && let Some(id) = PacketTranslator::translate_clientbound_packet_id(
                    ids::clientbound::play::LIGHT_UPDATE.current(),
                    version,
                )
            {
                event.extra_packets.push((id, light.into()));
            }
        })
    }
}

impl EventRwHandler<JavaConnectionPacketReceivedEvent> for Translator {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut JavaConnectionPacketReceivedEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.version == CURRENT_MC_VERSION {
                return;
            }
            match PacketTranslator::translate_connection_incoming(
                state(event.state),
                event.packet_id,
                &event.payload,
                event.version,
            ) {
                Some((id, payload)) => {
                    event.packet_id = id;
                    event.payload = payload.into();
                }
                None => event.cancelled = true,
            }
        })
    }
}

impl EventRwHandler<JavaConnectionPacketSentEvent> for Translator {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut JavaConnectionPacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.version == CURRENT_MC_VERSION {
                return;
            }
            match PacketTranslator::translate_connection_outgoing(
                state(event.state),
                event.packet_id,
                &event.payload,
                event.version,
            ) {
                Some((id, payload)) => {
                    event.packet_id = id;
                    event.payload = payload.into();
                }
                None => event.cancelled = true,
            }
        })
    }
}

impl EventRwHandler<PlayerLeaveEvent> for Translator {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerLeaveEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { entity_data::forget_viewer(viewer(&event.player)) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releases_map_to_their_protocol() {
        assert_eq!(
            protocol_version("1.21.1"),
            Some(JavaMinecraftVersion::V_1_21)
        );
        assert_eq!(protocol_version("1.21"), Some(JavaMinecraftVersion::V_1_21));
        assert_eq!(
            protocol_version("1.21.3"),
            Some(JavaMinecraftVersion::V_1_21_2)
        );
        assert_eq!(
            protocol_version("1.20.6"),
            Some(JavaMinecraftVersion::V_1_20_5)
        );
        assert_eq!(protocol_version("26.3"), Some(CURRENT_MC_VERSION));
        assert_eq!(protocol_version("2.0"), None);
        assert_eq!(protocol_version("x"), None);
    }

    #[test]
    fn translates_1_21_1_and_keeps_26_3() {
        let login = ids::clientbound::play::LOGIN.current();
        assert!(
            PacketTranslator::translate_clientbound_packet_id(login, JavaMinecraftVersion::V_1_21)
                .is_some()
        );
        assert_eq!(
            PacketTranslator::translate_clientbound_packet_id(login, CURRENT_MC_VERSION),
            Some(login)
        );
    }
}
