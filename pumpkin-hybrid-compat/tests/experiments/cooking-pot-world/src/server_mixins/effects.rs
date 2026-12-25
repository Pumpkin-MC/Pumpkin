//! The mob effects of a 1.21.1 mod: Minecraft's own classes of them run with the mod, registered
//! as vanilla's are, and the engine keeps and ticks the ones its players and creatures carry.

use std::sync::{Arc, Mutex, PoisonError};

use pumpkin_core::entity::effect::{MOD_EFFECTS, MobEffect, mod_effect};
use pumpkin_core::entity::living::LivingEntity;
use pumpkin_core::server::Server;
use pumpkin_data::effect::{MobEffectCategory, StatusEffect};
use pumpkin_data::potion::Effect;

use super::{MODULE, Object, add, argument, constant, items, living, reclaimable, together, values};

const REGISTRY: &str = "minecraft:mob_effect";
const INSTANCE: &str = "net/minecraft/world/effect/MobEffectInstance";
/// The engine's ids of the mods' effects, past every version's own.
const FIRST: u8 = 128;

/// The holder of an effect, one for each key.
pub(super) fn holder(key: String) -> i64 {
    constant(Object::Effect(key.clone()), move |known| matches!(known, Object::Effect(other) if *other == key))
}

/// The engine's effect of a holder.
pub(super) fn engine(word: i64) -> Option<&'static StatusEffect> {
    let Object::Effect(key) = argument(word)? else { return None };
    StatusEffect::from_minecraft_name(&key).or_else(|| mod_effect(&key))
}

/// A mod's effect as the engine ticks it.
struct ModEffect {
    effect: &'static StatusEffect,
    word: i64,
}

impl MobEffect for ModEffect {
    /// Asked with the carrier's effects locked, where the mod's code must not run:
    /// `apply_effect_tick` asks it.
    fn should_apply_effect_tick(&self, _duration: i32, _amplifier: u8) -> bool {
        true
    }

    fn apply_effect_tick(&self, carrier: &LivingEntity, amplifier: u8) -> bool {
        let (Some(module), Some(carried)) = (MODULE.get(), carrier.get_effect(self.effect)) else { return true };
        let world = carrier.entity.world.load_full();
        let id = carrier.entity.entity_uuid;
        let entity = world
            .get_player_by_uuid(id)
            .map(|player| player as Arc<dyn pumpkin_core::entity::EntityBase>)
            .or_else(|| world.get_entity_by_uuid(id));
        let Some(entity) = entity else { return true };
        reclaimable(module, || {
            together(|| {
                let words = [self.word, living::word(entity.as_ref()), carried.duration.into(), amplifier.into()];
                values::helper("tickEffect", "(Ljava/lang/Object;Ljava/lang/Object;II)Z", &words)
            })
        })
        .ok()
        .flatten()
        .is_none_or(|goes_on| goes_on != 0)
    }
}

/// Gives the engine the effects the mods registered, each with the id it has there.
// shortcut: without their attribute modifiers, sound and fading; pass them when a mod's effect
// has any.
pub(in super::super) fn install() -> Vec<(String, u32)> {
    let Some(module) = MODULE.get().filter(|module| module.compiles(INSTANCE)) else { return Vec::new() };
    let mut found: Vec<(&'static StatusEffect, &'static dyn MobEffect)> = Vec::new();
    for (registry, key) in items::mod_entry_keys() {
        if registry != REGISTRY || StatusEffect::from_minecraft_name(&key).is_some() {
            continue;
        }
        let Some(word) = items::lookup_mod_entry(REGISTRY, &key) else { continue };
        let traits = reclaimable(module, || together(|| values::helper("effectTraits", "(Ljava/lang/Object;)J", &[word])));
        let (Ok(Some(traits)), Some(id)) = (traits, u8::try_from(found.len()).ok().and_then(|index| FIRST.checked_add(index))) else {
            super::warn(&format!("{key}: el motor no tiene este efecto"));
            continue;
        };
        let effect: &'static StatusEffect = Box::leak(Box::new(StatusEffect {
            minecraft_name: Box::leak(key.clone().into_boxed_str()),
            id,
            category: match traits & 3 {
                0 => MobEffectCategory::Beneficial,
                1 => MobEffectCategory::Harmful,
                _ => MobEffectCategory::Neutral,
            },
            color: (traits >> 8) as i32,
            translation_key: Box::leak(format!("effect.{}", key.replace([':', '/'], ".")).into_boxed_str()),
            attribute_modifiers: &[],
            instantaneous: traits & 4 != 0,
            apply_sound: None,
            fade_in_ticks: 0,
            fade_out_ticks: 0,
            fade_out_threshold_ticks: 0,
        }));
        found.push((effect, Box::leak(Box::new(ModEffect { effect, word }))));
    }
    let ids = found.iter().map(|(effect, _)| (effect.minecraft_name.to_owned(), effect.id.into())).collect();
    let _ = MOD_EFFECTS.set(found);
    ids
}

/// The instances of a mod's own class that players carry, which say themselves when they end: by
/// player and effect.
static OWN: Mutex<Vec<(uuid::Uuid, &'static StatusEffect, i64)>> = Mutex::new(Vec::new());

/// The module's instance of an effect someone carries.
fn instance(carrier: &LivingEntity, effect: &Effect) -> Option<i64> {
    let id = carrier.entity.entity_uuid;
    let own = OWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((.., word)) = own.iter().find(|(who, kind, _)| *who == id && *kind == effect.effect_type) {
        return Some(*word);
    }
    drop(own);
    let flags = i64::from(effect.ambient) | i64::from(effect.show_particles) << 1 | i64::from(effect.show_icon) << 2;
    let holder = holder(effect.effect_type.minecraft_name.to_owned());
    let words = [holder, effect.duration.into(), effect.amplifier.into(), flags];
    values::helper("effectInstance", "(Ljava/lang/Object;III)Ljava/lang/Object;", &words)
}

/// What a player or a creature of the engine's answers about its effects.
pub(super) fn serve(carrier: &LivingEntity, name: &str, arguments: &[i64]) -> Option<Option<i64>> {
    if !MODULE.get()?.compiles(INSTANCE) {
        return None;
    }
    Some(match name {
        "getEffect" => match carrier.get_effect(engine(arguments[0])?) {
            Some(effect) => instance(carrier, &effect),
            None => Some(0),
        },
        "getActiveEffects" => (|| {
            let carried: Vec<Effect> =
                carrier.active_effects.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect();
            let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
            for effect in carried {
                pumpkin_hybrid_compat::aot::general_runtime::list_push(list, instance(carrier, &effect)?)?;
            }
            Some(list)
        })(),
        "removeAllEffects" => Some(carrier.remove_all_effects().into()),
        "addEffect" => (|| {
            let given = arguments[0];
            let numbers = values::helper("effectNumbers", "(Ljava/lang/Object;)J", &[given])?;
            let effect_type = engine(values::helper("effectOf", "(Ljava/lang/Object;)Ljava/lang/Object;", &[given])?)?;
            let flag = |bit: u32| numbers >> (40 + bit) & 1 != 0;
            let added = carrier.add_effect(Effect {
                effect_type,
                duration: numbers as i32,
                amplifier: (numbers >> 32) as u8,
                ambient: flag(0),
                show_particles: flag(1),
                show_icon: flag(2),
                blend: false,
            });
            if added && MODULE.get()?.class_of(given)?.0 != INSTANCE {
                let id = carrier.entity.entity_uuid;
                pumpkin_hybrid_compat::aot::general_runtime::retain_word(given);
                let mut own = OWN.lock().unwrap_or_else(PoisonError::into_inner);
                own.retain(|(who, kind, _)| *who != id || *kind != effect_type);
                own.push((id, effect_type, given));
            }
            Some(added.into())
        })(),
        _ => return None,
    })
}

/// Takes from the players the effects whose own instance has ended, once each tick.
pub(super) fn ticked(server: &Server) {
    let carried = OWN.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let Some(module) = MODULE.get().filter(|_| !carried.is_empty()) else { return };
    for (id, effect, word) in carried {
        let player = server.get_player_by_uuid(id);
        let ended = player.as_ref().is_none_or(|player| !player.living_entity.has_effect(effect))
            || reclaimable(module, || together(|| values::helper("effectEnded", "(Ljava/lang/Object;)Z", &[word])))
                .is_ok_and(|ended| ended == Some(1));
        if ended {
            OWN.lock().unwrap_or_else(PoisonError::into_inner).retain(|(.., other)| *other != word);
            if let Some(player) = player {
                player.living_entity.remove_effect(effect);
            }
        }
    }
}
