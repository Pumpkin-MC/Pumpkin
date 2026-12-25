//! What the players have done, kept by the engine with the player: vanilla's statistics, the ones
//! mods register and the advancements.

use std::sync::{Arc, PoisonError};

use pumpkin_core::entity::player::Player;
use pumpkin_data::statistic::{CustomStatistic, StatisticCategory};
use pumpkin_data::{Advancement, advancement_data::find_advancement};

use super::{Object, add, argument, constant, deferred, entities, items, values};

/// `Stats`' fields that are types, by vanilla's names.
const TYPES: [(&str, StatisticCategory); 9] = [
    ("BLOCK_MINED", StatisticCategory::Mined),
    ("ITEM_CRAFTED", StatisticCategory::Crafted),
    ("ITEM_USED", StatisticCategory::Used),
    ("ITEM_BROKEN", StatisticCategory::Broken),
    ("ITEM_PICKED_UP", StatisticCategory::PickedUp),
    ("ITEM_DROPPED", StatisticCategory::Dropped),
    ("ENTITY_KILLED", StatisticCategory::Killed),
    ("ENTITY_KILLED_BY", StatisticCategory::KilledBy),
    ("CUSTOM", StatisticCategory::Custom),
];

/// The engine's number of a custom statistic: vanilla's own, or one made of a mod's key, the same
/// in every run as the players' data keeps it.
pub(in super::super) fn custom(key: &str) -> i32 {
    let vanilla = key.strip_prefix("minecraft:").and_then(|path| {
        let name = path.replace('_', "");
        (0..).map_while(CustomStatistic::from_i32).find(|known| format!("{known:?}").eq_ignore_ascii_case(&name))
    });
    vanilla.map_or_else(
        || {
            let hash = key.bytes().fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
            (hash >> 2 | 0x4000_0000) as i32
        },
        |known| known as i32,
    )
}

/// `StatType.get(value)`: the number of the value in its registry.
fn number(kind: StatisticCategory, value: &Object) -> Option<i32> {
    Some(match kind {
        StatisticCategory::Custom => match value {
            Object::Identifier(key) => custom(key),
            _ => return None,
        },
        StatisticCategory::Mined => deferred::block_of(value)?.id.as_u16().into(),
        StatisticCategory::Killed | StatisticCategory::KilledBy => match value {
            Object::EntityType(kind) => kind.id.into(),
            Object::ModEntityType(kind) => pumpkin_data::entity::EntityType::from_name(&entities::key(*kind)?)?.id.into(),
            _ => return None,
        },
        _ => items::item_id(value)?.into(),
    })
}

/// The statistic some arguments name: a `Stat`, a custom one's id or a type and its value.
fn named(arguments: &[i64]) -> Option<(StatisticCategory, i32)> {
    match argument(*arguments.first()?)? {
        Object::Stat(kind, number) => Some((kind, number)),
        Object::StatType(kind) => Some((kind, number(kind, &argument(*arguments.get(1)?)?)?)),
        Object::Identifier(key) => Some((StatisticCategory::Custom, custom(&key))),
        _ => None,
    }
}

pub(super) fn serve((class, name, descriptor): (&str, &str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<Option<i64>> {
    Some(match (class, name) {
        ("Stats", field) if field.starts_with("static.") => {
            let field = &field[7..];
            if descriptor.ends_with("/StatType;") {
                let &(_, kind) = TYPES.iter().find(|(known, _)| *known == field)?;
                return Some(Some(constant(Object::StatType(kind), |known| matches!(known, Object::StatType(other) if *other == kind))));
            }
            let path = match field {
                "CROUCH_TIME" => "sneak_time".to_owned(),
                _ => field.to_ascii_lowercase(),
            };
            Some(add(Object::Identifier(format!("minecraft:{path}"))))
        }
        ("StatType", "get") => {
            let Some(&Object::StatType(kind)) = this else { return Some(None) };
            let value = argument(arguments[0])?;
            number(kind, &value).map(|number| add(Object::Stat(kind, number)))
        }
        ("Stat" | "StatType", "instanceof") => match this? {
            Object::Stat(..) => Some((class == "Stat").into()),
            Object::StatType(_) => Some((class == "StatType").into()),
            _ => return None,
        },
        ("Player" | "ServerPlayer", "awardStat" | "resetStat") => {
            let Some(Object::Player(player)) = this else { return None };
            let Some((kind, number)) = named(arguments) else { return Some(None) };
            if name == "resetStat" {
                player.set_stat(kind, number, 0);
            } else {
                player.increment_stat(kind, number, arguments.get(1).map_or(1, |&amount| amount as i32));
            }
            Some(0)
        }
        ("ServerPlayer", "getStats") => match this? {
            Object::Player(player) => Some(add(Object::PlayerPart("stats", player.clone()))),
            _ => return None,
        },
        _ => return None,
    })
}

/// The holder of an advancement, one for each.
fn holder(advancement: &'static Advancement) -> i64 {
    constant(Object::Advancement(advancement), |known| matches!(known, Object::Advancement(other) if std::ptr::eq(*other, advancement)))
}

/// `AdvancementHolder`, `AdvancementProgress` and the server's advancements.
pub(super) fn advancement((class, name): (&str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<i64> {
    Some(match (class, name, this?) {
        (_, "instanceof", Object::Advancement(_)) => (class == "AdvancementHolder").into(),
        (_, "instanceof", Object::AdvancementProgress(_)) => (class == "AdvancementProgress").into(),
        ("MinecraftServer", "getAdvancements", Object::Server(_)) => add(Object::Advancements),
        ("ServerAdvancementManager", "get", Object::Advancements) => {
            let Object::Identifier(key) = argument(arguments[0])? else { return None };
            find_advancement(&key).map_or(0, holder)
        }
        ("AdvancementHolder", "id", Object::Advancement(advancement)) => add(Object::Identifier(advancement.id.to_string())),
        ("AdvancementProgress", "isDone", Object::AdvancementProgress(done)) => (*done).into(),
        ("ServerPlayer", "getAdvancements", Object::Player(player)) => add(Object::PlayerPart("advancements", player.clone())),
        _ => return None,
    })
}

/// A player's `PlayerAdvancements`.
// shortcut: a progress is how it was when asked for, and only says whether it is done; mods read
// it at once. Serve its criteria when a mod grants one.
pub(super) fn advancements(player: &Arc<Player>, name: &str, arguments: &[i64]) -> Option<i64> {
    // The lock is let go before the module makes anything.
    let progress = || player.advancements.lock().unwrap_or_else(PoisonError::into_inner);
    Some(match name {
        "getOrStartProgress" => {
            let Object::Advancement(found) = argument(arguments[0])? else { return None };
            let done = progress().progress.map.get(found).is_some_and(|progress| progress.is_done());
            add(Object::AdvancementProgress(done))
        }
        "get.progress" => {
            let all: Vec<_> = progress().progress.map.iter().map(|(&found, progress)| (found, progress.is_done())).collect();
            let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
            for (found, done) in all {
                for word in [holder(found), add(Object::AdvancementProgress(done))] {
                    pumpkin_hybrid_compat::aot::general_runtime::list_push(list, word)?;
                }
            }
            values::helper("pairs", "(Ljava/util/List;)Ljava/util/Map;", &[list])?
        }
        _ => return None,
    })
}

/// A player's `ServerStatsCounter`.
pub(super) fn counter(player: &Arc<Player>, name: &str, arguments: &[i64]) -> Option<i64> {
    Some(match name {
        "getValue" => {
            let (kind, number) = named(arguments)?;
            player.get_stat(kind, number).into()
        }
        // The player goes first, whose counter this already is.
        "setValue" => {
            let (kind, number) = named(&arguments[1..])?;
            player.set_stat(kind, number, arguments[2] as i32);
            0
        }
        "increment" => {
            let (kind, number) = named(&arguments[1..])?;
            player.increment_stat(kind, number, arguments[2] as i32);
            0
        }
        "sendStats" => {
            player.send_stats();
            0
        }
        // The engine saves them with the player.
        "save" | "markAllDirty" => 0,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::custom;
    use pumpkin_data::statistic::CustomStatistic;

    #[test]
    fn custom_statistics_have_the_engine_s_number_or_their_own() {
        for (key, known) in [
            ("minecraft:time_since_rest", CustomStatistic::TimeSinceRest),
            ("minecraft:open_enderchest", CustomStatistic::OpenEnderchest),
            ("minecraft:walk_one_cm", CustomStatistic::WalkOneCm),
        ] {
            assert_eq!(custom(key), known as i32);
        }
        let (captured, evolved) = (custom("cobblemon:captured"), custom("cobblemon:evolved"));
        assert!(captured >= 0x4000_0000 && evolved >= 0x4000_0000 && captured != evolved);
    }
}
