//! Fabric API registries a code mod fills while it initializes: its network payloads and their
//! receivers, kept for the networking stage, and what Pumpkin has no counterpart of yet
//! (points of interest, villager trades, game rules, command argument types).

use super::{Object, add, argument, constant};
use pumpkin_hybrid_compat::aot::general_runtime::retain;
use std::sync::{Mutex, PoisonError};

/// A payload type a mod registers, by direction: its type object and its stream codec, the
/// module's words, which the networking stage reads.
#[allow(dead_code)]
struct Payload {
    to_client: bool,
    kind: i64,
    codec: i64,
}

static PAYLOADS: Mutex<Vec<Payload>> = Mutex::new(Vec::new());

/// `ServerPlayNetworking.registerGlobalReceiver(type, handler)`: the module's words, which the
/// networking stage runs.
static RECEIVERS: Mutex<Vec<(i64, i64)>> = Mutex::new(Vec::new());

fn inert() -> i64 {
    constant(Object::Inert, |known| matches!(known, Object::Inert))
}

pub(super) fn serve(class: &str, name: &str, this: Option<Object>, arguments: &[i64]) -> Option<Option<i64>> {
    let answer = match (class, name) {
        // `CustomPacketPayload.Type(id)` and `PayloadTypeRegistry.playS2C()` / `playC2S()`.
        ("CustomPacketPayload$Type", "<init>") => {
            let Some(Object::Identifier(id)) = argument(arguments[0]) else {
                return Some(None);
            };
            Some(add(Object::PayloadType(id)))
        }
        ("CustomPacketPayload$Type", "id") => {
            let Some(Object::PayloadType(id)) = this else {
                return Some(None);
            };
            Some(add(Object::Identifier(id)))
        }
        ("CustomPacketPayload$Type", "instanceof") => {
            Some(i64::from(matches!(this, Some(Object::PayloadType(_)))))
        }
        ("PayloadTypeRegistry", "playS2C" | "playC2S") => {
            let to_client = name == "playS2C";
            Some(constant(Object::PayloadRegistry(to_client), move |known| {
                matches!(known, Object::PayloadRegistry(other) if *other == to_client)
            }))
        }
        ("PayloadTypeRegistry", "register") => {
            let Some(Object::PayloadRegistry(to_client)) = this else { return Some(None) };
            retain();
            PAYLOADS.lock().unwrap_or_else(PoisonError::into_inner).push(Payload {
                to_client,
                kind: arguments[0],
                codec: arguments[1],
            });
            // Fabric returns the type it registered.
            Some(arguments[0])
        }
        ("ServerPlayNetworking", "registerGlobalReceiver") => {
            retain();
            RECEIVERS.lock().unwrap_or_else(PoisonError::into_inner).push((arguments[0], arguments[1]));
            Some(1)
        }
        // shortcut: what follows is kept nowhere; Pumpkin's villagers, game rules and command
        // tree take vanilla's. Model each when a mod's POI, trade, rule or argument type must
        // work in play.
        // A point of interest's type: its tickets and range, which a villager's brain reads.
        // Its matching states: the mod's set (`new PoiType(states, …)`), else none here.
        ("PointOfInterestHelper", "register") => Some(add(Object::PoiType(0, arguments[1] as i32, arguments[2] as i32))),
        ("PoiType", "<init>") => {
            retain();
            Some(add(Object::PoiType(arguments[0], arguments[1] as i32, arguments[2] as i32)))
        }
        ("PoiType", "maxTickets" | "validRange" | "matchingStates") => {
            let Some(Object::PoiType(states, tickets, range)) = this else { return Some(None) };
            Some(match name {
                "maxTickets" => i64::from(tickets),
                "validRange" => i64::from(range),
                _ => states,
            })
        }
        // A mod's villager profession (1.21.1's record): its name.
        // shortcut: its job site and secondary items are not kept; Pumpkin's villagers take
        // vanilla's professions.
        ("VillagerProfession", "<init>") => {
            let name = pumpkin_hybrid_compat::aot::general_runtime::read_string(arguments[0])?;
            Some(add(Object::ModProfession(name)))
        }
        ("VillagerProfession", "name") if matches!(this, Some(Object::ModProfession(_))) => {
            let Some(Object::ModProfession(name)) = this else { return Some(None) };
            Some(pumpkin_hybrid_compat::aot::general_runtime::string(&name))
        }
        ("VillagerProfession", "instanceof") if matches!(this, Some(Object::ModProfession(_))) => Some(1),
        ("PoiType", "instanceof") => Some(matches!(this, Some(Object::PoiType(..))).into()),
        ("TradeOfferHelper", "registerVillagerOffers" | "registerWanderingTraderOffers") => Some(0),
        // The offers a mod builds for them: vanilla's listings, costs and offers.
        (owner, "<init>") if owner.starts_with("VillagerTrades$") || matches!(owner, "ItemCost" | "MerchantOffer") => Some(inert()),
        (owner, "instanceof") if (owner.starts_with("VillagerTrades$") || matches!(owner, "ItemCost" | "MerchantOffer")) && matches!(this, Some(Object::Inert)) => Some(1),
        ("GameRuleRegistry", "register") => Some(inert()),
        ("GameRuleFactory", _) => Some(inert()),
        ("ArgumentTypeRegistry", "registerArgumentType") => Some(0),
        ("SingletonArgumentInfo", "contextFree") => Some(inert()),
        ("ResourcePackActivationType", "static.NORMAL" | "static.DEFAULT_ENABLED" | "static.ALWAYS_ENABLED") => Some(inert()),
        ("ResourceManagerHelperImpl" | "ResourceManagerHelper", "registerBuiltinResourcePack") => Some(1),
        ("GameRules$BooleanValue", "create") => Some(inert()),
        ("DecoratedPotPattern" | "SensorType" | "MemoryModuleType", "<init>") => Some(inert()),
        ("DecoratedPotPattern" | "SensorType" | "MemoryModuleType", "instanceof") => {
            if matches!(this, Some(Object::ServerConstant(..))) {
                return None;
            }
            Some(i64::from(matches!(this, Some(Object::Inert))))
        }
        ("Activity", "<init>") => {
            let name = pumpkin_hybrid_compat::aot::general_runtime::read_string(arguments[0])?;
            Some(add(Object::Activity(name)))
        }
        ("Activity", "getName") => {
            let name = match this {
                Some(Object::Activity(name)) => name,
                Some(Object::ServerConstant(c, name))
                    if c == "net/minecraft/world/entity/schedule/Activity" =>
                {
                    name.to_ascii_lowercase()
                }
                _ => return Some(None),
            };
            Some(pumpkin_hybrid_compat::aot::general_runtime::string(&name))
        }
        ("Activity", "instanceof") => {
            if matches!(this, Some(Object::ServerConstant(..))) {
                return None;
            }
            Some(i64::from(matches!(this, Some(Object::Activity(_)))))
        }
        _ => return None,
    };
    Some(answer)
}

/// How many payload types go to the client and to the server, and how many receivers wait.
pub(super) fn counts() -> (usize, usize, usize) {
    let payloads = PAYLOADS.lock().unwrap_or_else(PoisonError::into_inner);
    let to_client = payloads.iter().filter(|payload| payload.to_client).count();
    (to_client, payloads.len() - to_client, RECEIVERS.lock().unwrap_or_else(PoisonError::into_inner).len())
}
