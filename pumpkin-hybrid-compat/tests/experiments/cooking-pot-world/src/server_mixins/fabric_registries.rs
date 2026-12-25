//! Fabric API registries a code mod fills while it initializes: its payload types, and what Pumpkin has no counterpart of yet
//! (points of interest, villager trades, game rules, command argument types).

use super::{Object, add, argument, constant};
use pumpkin_hybrid_compat::aot::general_runtime::retain;

fn inert() -> i64 {
    constant(Object::Inert, |known| matches!(known, Object::Inert))
}

pub(super) fn serve((class, name, descriptor): (&str, &str, &str), this: Option<Object>, arguments: &[i64]) -> Option<Option<i64>> {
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
        // shortcut: what follows is kept nowhere; Pumpkin's villagers, game rules and command
        // tree take vanilla's. Model each when a mod's POI, trade, rule or argument type must
        // work in play.
        // A point of interest's type: its tickets and range, which a villager's brain reads.
        // Its matching states: the mod's (`new PoiType(states, …)`).
        ("PointOfInterestHelper", "register") => {
            let Some(Object::Identifier(id)) = argument(arguments[0]) else { return Some(None) };
            retain();
            // shortcut: the blocks of the other `register` are not kept; list their states when a mod uses it.
            let states = if descriptor.contains("Ljava/lang/Iterable;") { arguments[3] } else { 0 };
            let made = add(Object::PoiType(states, arguments[1] as i32, arguments[2] as i32));
            super::items::record_mod_entry("minecraft:point_of_interest_type", Some(id), made);
            Some(made)
        }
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
        ("ArgumentTypeRegistry", "registerArgumentType") => Some(0),
        ("SingletonArgumentInfo", "contextFree") => Some(inert()),
        ("ResourcePackActivationType", "static.NORMAL" | "static.DEFAULT_ENABLED" | "static.ALWAYS_ENABLED") => Some(inert()),
        ("ResourceManagerHelperImpl" | "ResourceManagerHelper", "registerBuiltinResourcePack") => Some(1),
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
