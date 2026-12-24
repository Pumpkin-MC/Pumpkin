//! A code mod's play networking through Fabric API: the payloads it sends to a player and those
//! its receivers get, written and read by its own stream codecs; and the player's connection as
//! its connection events see it.

use super::{Lifecycle, MODULE, Object, add, argument, constant, fire, reclaimable, together, warn};
use pumpkin_core::{
    entity::player::Player,
    plugin::{
        BoxFuture, EventRwHandler,
        api::player::{
            player_changed_world::PlayerChangedWorldEvent, player_custom_payload::PlayerCustomPayloadEvent,
        },
    },
    server::Server,
};
use pumpkin_hybrid_compat::aot::general_runtime::{byte_array, read_byte_array, retain};
use pumpkin_protocol::java::client::play::CCustomPayload;
use std::sync::{Arc, Mutex, PoisonError};

/// A payload type a mod registers, by direction: its channel and its stream codec, the module's
/// word.
struct Payload {
    to_client: bool,
    channel: String,
    codec: i64,
}

static PAYLOADS: Mutex<Vec<Payload>> = Mutex::new(Vec::new());

/// `ServerPlayNetworking.registerGlobalReceiver(type, handler)`: the channel and the module's
/// handler.
static RECEIVERS: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());

const HELPERS: &str = "pumpkin/codecs/Payloads";

fn codec(to_client: bool, channel: &str) -> Option<i64> {
    let payloads = PAYLOADS.lock().unwrap_or_else(PoisonError::into_inner);
    payloads.iter().find(|known| known.to_client == to_client && known.channel == channel).map(|known| known.codec)
}

fn channel_of(word: i64) -> Option<String> {
    match argument(word)? {
        Object::PayloadType(channel) => Some(channel),
        _ => None,
    }
}

fn helper(name: &str, descriptor: &str, words: &[i64]) -> Option<i64> {
    match MODULE.get()?.call(HELPERS, name, descriptor, words) {
        Ok((0, word)) => Some(word),
        Ok((status, _)) => {
            warn(&format!("{HELPERS}.{name} terminó con el estado {status}"));
            None
        }
        Err(error) => {
            warn(&format!("{HELPERS}.{name}: {error}"));
            None
        }
    }
}

fn registries() -> i64 {
    constant(Object::RegistryAccess, |known| matches!(known, Object::RegistryAccess))
}

/// `ServerPlayNetworking.send(player, payload)`: the payload's bytes, as its registered codec
/// writes them, on its type's channel.
pub(super) fn send(player: &Player, payload: i64) -> Option<()> {
    let channel = channel_of(helper(
        "type",
        "(Lnet/minecraft/network/protocol/common/custom/CustomPacketPayload;)Lnet/minecraft/network/protocol/common/custom/CustomPacketPayload$Type;",
        &[payload],
    )?)?;
    let Some(codec) = codec(true, &channel) else {
        warn(&format!("Red del mod: {channel} no está registrado hacia el cliente"));
        return None;
    };
    let Some(bytes) = helper(
        "encode",
        "(Lnet/minecraft/network/codec/StreamCodec;Ljava/lang/Object;Lnet/minecraft/core/RegistryAccess;)[B",
        &[codec, payload, registries()],
    )
    .and_then(read_byte_array) else {
        warn(&format!("Red del mod: no se pudo escribir {channel}"));
        return None;
    };
    if super::trace_on() {
        eprintln!("PAYLOAD {channel} {} bytes", bytes.len());
    }
    player.try_send_client_packet(&CCustomPayload::new(&channel, &bytes));
    Some(())
}

/// Whether the mod registers payloads, so its instance needs the packet listeners.
pub(super) fn receives() -> bool {
    !RECEIVERS.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
}

/// How many payload types go to the client and to the server, and how many receivers wait.
pub(super) fn counts() -> (usize, usize, usize) {
    let payloads = PAYLOADS.lock().unwrap_or_else(PoisonError::into_inner);
    let to_client = payloads.iter().filter(|payload| payload.to_client).count();
    (to_client, payloads.len() - to_client, RECEIVERS.lock().unwrap_or_else(PoisonError::into_inner).len())
}

pub(super) fn serve(class: &str, name: &str, this: Option<Object>, arguments: &[i64]) -> Option<Option<i64>> {
    let answer = match (class, name) {
        ("PayloadTypeRegistry", "register") => {
            let (Some(Object::PayloadRegistry(to_client)), Some(channel)) = (this, channel_of(arguments[0])) else {
                return Some(None);
            };
            retain();
            PAYLOADS.lock().unwrap_or_else(PoisonError::into_inner).push(Payload {
                to_client,
                channel,
                codec: arguments[1],
            });
            // Fabric returns the type it registered.
            Some(arguments[0])
        }
        ("ServerPlayNetworking", "registerGlobalReceiver") => {
            let Some(channel) = channel_of(arguments[0]) else { return Some(None) };
            retain();
            RECEIVERS.lock().unwrap_or_else(PoisonError::into_inner).push((channel, arguments[1]));
            Some(1)
        }
        // shortcut: every client is taken to have the mod, which the registry sync requires.
        ("ServerPlayNetworking", "canSend") => Some(1),
        ("ServerPlayNetworking", "send") => {
            let Some(Object::Player(player)) = argument(arguments[0]) else { return Some(None) };
            // Fabric's `send` throws when the payload cannot be sent; here the log names it.
            send(&player, arguments[1]);
            Some(0)
        }
        ("ServerPlayer", "get.connection") => match this {
            Some(Object::Player(player)) => Some(add(Object::Connection(player))),
            _ => None,
        },
        (
            "ServerGamePacketListenerImpl" | "ServerCommonPacketListenerImpl" | "Connection" | "PacketSender"
            | "ServerPlayNetworking$Context",
            _,
        ) if matches!(this, Some(Object::Connection(_))) => {
            let Some(Object::Connection(player)) = this else { return Some(None) };
            match name {
                "get.player" | "getPlayer" | "player" => Some(add(Object::Player(player))),
                "get.connection" | "responseSender" => Some(add(Object::Connection(player))),
                "server" => Some(add(Object::Server(player.world().server.upgrade()?))),
                "teleport" if arguments.len() >= 5 => {
                    let [x, y, z] = [0, 1, 2].map(|at| f64::from_bits(arguments[at] as u64));
                    let [yaw, pitch] = [3, 4].map(|at| f32::from_bits(arguments[at] as u32));
                    let world = player.world().clone();
                    (player as Arc<dyn pumpkin_core::entity::EntityBase>).teleport(pumpkin_util::math::vector3::Vector3::new(x, y, z), Some(yaw), Some(pitch), world);
                    Some(0)
                }
                // One of Minecraft's own packets, which the module built.
                "send" if arguments.len() == 1 => super::living::send(&player, arguments[0]).map(|()| 0),
                // The client is always across a socket.
                "isMemoryConnection" => Some(0),
                "instanceof" => Some(1),
                _ => return None,
            }
        }
        // Fabric's and Cobblemon's callbacks run on the server's thread, where the task runs at
        // once.
        ("MinecraftServer" | "DedicatedServer" | "BlockableEventLoop", "execute" | "executeIfPossible") => {
            match MODULE.get()?.run_lambda(arguments[0], &[]) {
                Some(Ok((0, _))) => Some(0),
                _ => None,
            }
        }
        _ => return None,
    };
    Some(answer)
}

/// What Fabric does as a player joins: `SYNC_DATA_PACK_CONTENTS`, the channels the server
/// receives and `ServerPlayConnectionEvents.JOIN`.
pub(super) fn joined(server: &Arc<Server>, player: &Arc<Player>) {
    let channels: Vec<String> = RECEIVERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(channel, _)| channel.clone())
        .collect();
    if !channels.is_empty() {
        player.try_send_client_packet(&CCustomPayload::new("minecraft:register", channels.join("\0").as_bytes()));
    }
    super::recipe_sync::send(server, player);
    fire(Lifecycle::DataPackSync, &|| vec![add(Object::Player(player.clone())), 1]);
    fire(Lifecycle::ConnectionJoin, &|| {
        vec![
            add(Object::Connection(player.clone())),
            add(Object::Connection(player.clone())),
            add(Object::Server(server.clone())),
        ]
    });
}

pub(super) fn left(server: &Arc<Server>, player: &Arc<Player>) {
    fire(Lifecycle::ConnectionDisconnect, &|| {
        vec![add(Object::Connection(player.clone())), add(Object::Server(server.clone()))]
    });
    super::forget_player(player);
}

/// Runs a client's payload through the mod's receiver of its channel.
pub(super) struct Receiver;

impl EventRwHandler<PlayerCustomPayloadEvent> for Receiver {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerCustomPayloadEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let receiver = RECEIVERS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .find(|(channel, _)| *channel == event.channel)
                .map(|&(_, receiver)| receiver);
            let (Some(module), Some(receiver), Some(codec)) = (MODULE.get(), receiver, codec(false, &event.channel)) else {
                return;
            };
            let ran = reclaimable(module, || {
                together(|| {
                    let payload = helper(
                        "decode",
                        "(Lnet/minecraft/network/codec/StreamCodec;[BLnet/minecraft/core/RegistryAccess;)Ljava/lang/Object;",
                        &[codec, byte_array(&event.data), registries()],
                    )?;
                    let context = add(Object::Connection(event.player.clone()));
                    module.run_lambda(receiver, &[payload, context])
                })
            });
            if !matches!(ran, Ok(Some(Ok((0, _))))) {
                let detail = match ran {
                    Ok(Some(Ok((status, thrown)))) => {
                        format!(" con el estado {status} ({})", module.class_of(thrown).map_or("?", |(class, _)| class))
                    }
                    _ => String::new(),
                };
                warn(&format!("Red del mod: el receptor de {} falló{detail}", event.channel));
            }
        })
    }
}

impl EventRwHandler<PlayerChangedWorldEvent> for Receiver {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerChangedWorldEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            fire(Lifecycle::ChangeWorld, &|| {
                vec![
                    add(Object::Player(event.player.clone())),
                    add(Object::World(event.from_world.clone())),
                    add(Object::World(event.to_world.clone())),
                ]
            });
        })
    }
}
