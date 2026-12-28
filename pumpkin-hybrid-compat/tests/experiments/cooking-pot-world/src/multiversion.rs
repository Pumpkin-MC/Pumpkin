//! Instances whose mods are built for an older Minecraft (1.20.5-26.2): the host admits only
//! that version's clients, through upstream's `pumpkin-java-multiversion` translator linked
//! natively instead of loaded as its WASM plugin.
//!
//! The launcher picks the version from the mods' `minecraft` dependency, as a Java mod server
//! is the version its mods are built for, and passes it in `PUMPKIN_HYBRID_MINECRAFT`. The core
//! fires the packet events and admits the versions in `java_versions`; the handlers below do
//! what the plugin's WASM glue does. A 26.3 instance registers nothing, so its clients pay no
//! per-packet event.

use std::{collections::BTreeMap, sync::Arc};

use pumpkin_core::{
    block::entities::dynamic_block_entity_ids,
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
use pumpkin_data::{
    Block, entity::EntityType, item::Item, packet::CURRENT_MC_VERSION,
};
use pumpkin_hybrid_compat::{
    Result,
    fabric_sync::{Registry, encode_direct, vanilla_1_21_1},
};
use pumpkin_java_multiversion::{
    legacy::{KNOWN_VERSIONS, ids},
    packet::translator::{JavaConnectionState, PacketTranslator},
    remap::{self, extra::ExtraIds},
    translate::{chunk, entity_data, registry, tags},
};
use pumpkin_protocol::ConnectionState;
use pumpkin_util::{text::TextComponent, version::JavaMinecraftVersion};

const NAME: &str = "pumpkin-java-multiversion";

/// Block states of vanilla 1.21.1.
const BLOCK_STATES_1_21_1: u32 = 26_684;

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

/// What Fabric API syncs with a client of `version`: the channel and its payloads, `None` when
/// the mods register nothing in the synced registries. Each such registry goes with vanilla's
/// ids of that version first and the mods' entries after, in the order they were registered, and
/// the translator learns the ids the engine gave the ones it holds.
// shortcut: only 1.21.1's vanilla ids are known; add another version's list when its mods bring
// content.
pub(super) fn registry_sync(
    release: &str,
    version: JavaMinecraftVersion,
) -> Result<Option<(&'static str, Vec<Box<[u8]>>)>> {
    let mut added: BTreeMap<String, Vec<(String, Option<u32>)>> = BTreeMap::new();
    let mut add = |registry: &str, key: String, id: Option<u32>| {
        added.entry(format!("minecraft:{registry}")).or_default().push((key, id));
    };
    let blocks = Block::dynamic_blocks();
    for block in &blocks {
        add("block", block.resource_location().into_owned(), Some(block.id.as_u16().into()));
    }
    for item in Item::dynamic_items() {
        add("item", item.resource_location().into_owned(), Some(item.id.into()));
    }
    for entity in EntityType::dynamic_types() {
        add("entity_type", entity.persistent_name().into_owned(), Some(entity.id.into()));
    }
    for (key, id) in dynamic_block_entity_ids() {
        add("block_entity_type", key.to_owned(), Some(id.into()));
    }
    for component in pumpkin_data::mod_component::registered() {
        add("data_component_type", component.to_name().to_owned(), Some(component.to_id().into()));
    }
    let mut vanilla = vanilla_1_21_1();
    let effects = super::server_mixins::effects::install();
    for (registry, key) in super::server_mixins::mod_entry_keys() {
        // Minecraft's own classes in the module register vanilla's entries too.
        let known = vanilla.iter().any(|(name, keys)| *name == registry && keys.contains(&&*key));
        if !known && let Some(registry) = registry.strip_prefix("minecraft:") {
            let id = match registry {
                "mob_effect" => effects.iter().find(|(effect, _)| *effect == key).map(|(_, id)| *id),
                "custom_stat" => u32::try_from(super::server_mixins::statistics::custom(&key)).ok(),
                _ => None,
            };
            add(registry, key, id);
        }
    }

    vanilla.retain(|(registry, _)| added.contains_key(*registry));
    if vanilla.is_empty() {
        return Ok(None);
    }
    if version != JavaMinecraftVersion::V_1_21 {
        return Err(format!(
            "{NAME}: los mods añaden contenido y no hay lista de ids de Minecraft {release}"
        )
        .into());
    }
    let mut extra = ExtraIds::default();
    let mut entries = Vec::with_capacity(vanilla.len());
    for (registry, names) in &vanilla {
        let first = names.len() as u32;
        let ids = (first..).zip(&added[*registry]);
        let known = ids.clone().filter_map(|(client, (_, id))| Some(((*id)?, client)));
        match *registry {
            "minecraft:block" => extra.blocks = known.collect(),
            "minecraft:item" => extra.items = known.collect(),
            "minecraft:entity_type" => extra.entity_types = known.collect(),
            "minecraft:block_entity_type" => extra.block_entity_types = known.collect(),
            "minecraft:data_component_type" => extra.components = known.collect(),
            "minecraft:mob_effect" => extra.effects = known.collect(),
            "minecraft:custom_stat" => extra.custom_stats = known.collect(),
            _ => {}
        }
        let mut all = Vec::with_capacity(names.len() + added[*registry].len());
        for (id, name) in (0..).zip(names) {
            all.push((*name, id));
        }
        for (id, (name, _)) in ids {
            all.push((name.as_str(), u16::try_from(id)?));
        }
        entries.push(all);
    }
    let numbers = vanilla.iter().zip(&entries).map(|((registry, _), entries)| {
        ((*registry).to_owned(), entries.iter().map(|&(name, id)| (name.to_owned(), id)).collect())
    });
    let _ = CLIENT_IDS.set(numbers.collect());
    // The client numbers the block states itself, block after block in the order of their ids.
    let states = blocks.iter().flat_map(|block| block.states);
    extra.block_states = states.map(|state| state.id.as_u32()).zip(BLOCK_STATES_1_21_1..).collect();
    println!(
        "{NAME}: registro para los clientes: {} bloques ({} estados), {} objetos, {} entidades",
        extra.blocks.len(),
        extra.block_states.len(),
        extra.items.len(),
        extra.entity_types.len(),
    );
    remap::extra::install(version, extra)?;
    let registries: Vec<_> = vanilla
        .iter()
        .zip(&entries)
        .map(|((key, _), entries)| Registry { key, optional: false, entries })
        .collect();
    Ok(Some(("fabric:registry/sync/direct", encode_direct(&registries)?)))
}

/// The number each entry of the synced registries has for the clients.
static CLIENT_IDS: std::sync::OnceLock<BTreeMap<String, BTreeMap<String, u16>>> = std::sync::OnceLock::new();

/// Read once: a creature's packets ask for ids all the time.
static VANILLA: std::sync::LazyLock<Vec<(&str, Vec<&str>)>> = std::sync::LazyLock::new(vanilla_1_21_1);

/// The client's number of a registry's entry: vanilla's order, then the mods' entries.
// shortcut: only 1.21.1's, as `registry_sync`.
pub(super) fn client_id(registry: &str, key: &str) -> Option<i32> {
    if registry == "minecraft:damage_type" {
        let name = key.strip_prefix("minecraft:").unwrap_or(key);
        let current = registry::current_names("damage_type")?.iter().position(|known| *known == name)? as u32;
        let id = registry::id_remap("damage_type", JavaMinecraftVersion::V_1_21, "generic").map_or(current, |remap| remap.get(current));
        return i32::try_from(id).ok();
    }
    if let Some(ids) = CLIENT_IDS.get().and_then(|known| known.get(registry)) {
        return ids.get(key).map(|&id| id.into());
    }
    let vanilla = &*VANILLA;
    let (_, keys) = vanilla.iter().find(|(name, _)| *name == registry)?;
    keys.iter().position(|known| *known == key).and_then(|id| i32::try_from(id).ok())
}

/// `client_id`'s inverse.
pub(super) fn client_key(registry: &str, id: i32) -> Option<String> {
    if let Some(ids) = CLIENT_IDS.get().and_then(|known| known.get(registry)) {
        return ids.iter().find(|(_, known)| i32::from(**known) == id).map(|(key, _)| key.clone());
    }
    let vanilla = &*VANILLA;
    let (_, keys) = vanilla.iter().find(|(name, _)| *name == registry)?;
    Some((*keys.get(usize::try_from(id).ok()?)?).to_owned())
}

/// The id a packet about an entity has in `version`, by its type's path.
pub(super) fn entity_packet_id(name: &str, version: JavaMinecraftVersion) -> Option<i32> {
    use ids::clientbound::play;
    let id = match name {
        "add_entity" => play::ADD_ENTITY,
        "animate" => play::ANIMATE,
        "damage_event" => play::DAMAGE_EVENT,
        "entity_event" => play::ENTITY_EVENT,
        "hurt_animation" => play::HURT_ANIMATION,
        "move_entity_pos" => play::MOVE_ENTITY_POS,
        "move_entity_pos_rot" => play::MOVE_ENTITY_POS_ROT,
        "move_entity_rot" => play::MOVE_ENTITY_ROT,
        "open_screen" => play::OPEN_SCREEN,
        "place_ghost_recipe" => play::PLACE_GHOST_RECIPE,
        "projectile_power" => play::PROJECTILE_POWER,
        // `ClientboundRecipePacket`, which later versions split in three.
        "recipe" if version == JavaMinecraftVersion::V_1_21 => return Some(65),
        "remove_entities" => play::REMOVE_ENTITIES,
        "rotate_head" => play::ROTATE_HEAD,
        "set_entity_data" => play::SET_ENTITY_DATA,
        "set_entity_link" => play::SET_ENTITY_LINK,
        "set_entity_motion" => play::SET_ENTITY_MOTION,
        "set_equipment" => play::SET_EQUIPMENT,
        "set_passengers" => play::SET_PASSENGERS,
        "teleport_entity" => play::TELEPORT_ENTITY,
        "update_attributes" => play::UPDATE_ATTRIBUTES,
        "update_recipes" => play::UPDATE_RECIPES,
        _ => return None,
    }
    .to_id(version);
    (id >= 0).then_some(id)
}

/// Whether one of the engine's packets is about an entity of the module, which tells of it itself.
fn of_module_entity(packet: i32, payload: &[u8]) -> bool {
    use ids::clientbound::play;
    [
        play::ADD_ENTITY,
        play::ANIMATE,
        play::DAMAGE_EVENT,
        play::ENTITY_POSITION_SYNC,
        play::HURT_ANIMATION,
        play::MOVE_ENTITY_POS,
        play::MOVE_ENTITY_POS_ROT,
        play::MOVE_ENTITY_ROT,
        play::ROTATE_HEAD,
        play::SET_ENTITY_DATA,
        play::SET_ENTITY_MOTION,
        play::SET_EQUIPMENT,
        play::TELEPORT_ENTITY,
        play::UPDATE_ATTRIBUTES,
    ]
    .iter()
    .any(|id| id.current() == packet)
        && first_var_int(payload).is_some_and(super::server_mixins::living::is_module_entity)
}

fn first_var_int(bytes: &[u8]) -> Option<i32> {
    let mut value = 0u32;
    for (at, byte) in bytes.iter().take(5).enumerate() {
        value |= u32::from(byte & 0x7f) << (7 * at);
        if byte & 0x80 == 0 {
            return Some(value as i32);
        }
    }
    None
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
        server: &'a Arc<Server>,
        event: &'a mut PacketReceivedEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(version) = version(&event.player) else {
                return;
            };
            if let Some(answer) = super::server_mixins::recipe_book::received(
                server,
                &event.player,
                (event.packet_id, &event.payload),
                version,
            ) {
                match answer {
                    Some(payload) => {
                        event.packet_id = ids::serverbound::play::PLACE_RECIPE.current();
                        event.payload = payload.into();
                    }
                    None => event.cancelled = true,
                }
                return;
            }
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
            if of_module_entity(event.packet_id, &event.payload) {
                event.cancelled = true;
                return;
            }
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
    fn older_components_have_their_fields_of_1_21_1() {
        use pumpkin_data::{
            Enchantment,
            data_component_impl::{EnchantmentsImpl, FoodImpl, UnbreakableImpl},
            item_stack::ItemStack,
        };
        let body = |stack: &ItemStack, component: u8| {
            let mut out = Vec::new();
            pumpkin_java_multiversion::translate::item::write_item_for_version(stack, JavaMinecraftVersion::V_1_21, &mut out).unwrap();
            // One stone with one component more and none less.
            assert_eq!(out[..5], [1, 1, 1, 0, component]);
            out.split_off(5)
        };
        let mut food = ItemStack::new(1, &Item::STONE);
        food.set_data_component(FoodImpl { nutrition: 4, saturation: 0.5, can_always_eat: true });
        // Then the seconds to eat it; it leaves nothing and has no effects.
        let expected = [&[4], &0.5f32.to_be_bytes()[..], &[1], &1.6f32.to_be_bytes(), &[0, 0]].concat();
        assert_eq!(body(&food, 20), expected);
        let mut sword = ItemStack::new(1, &Item::STONE);
        sword.set_data_component(EnchantmentsImpl { enchantment: vec![(&Enchantment::AQUA_AFFINITY, 3)].into() });
        assert_eq!(body(&sword, 9), [1, 0, 3, 1]);
        let mut whole = ItemStack::new(1, &Item::STONE);
        whole.set_data_component(UnbreakableImpl);
        assert_eq!(body(&whole, 4), [1]);
    }

    #[test]
    fn a_packet_starts_with_its_entity() {
        assert_eq!(first_var_int(&[0x05, 0xff]), Some(5));
        assert_eq!(first_var_int(&[0xac, 0x02]), Some(300));
        assert_eq!(first_var_int(&[0x80]), None);
    }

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
