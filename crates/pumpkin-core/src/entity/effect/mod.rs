pub mod absorption;
pub mod freezing;
pub mod heal_or_harm;
pub mod hunger;
pub mod infested;
pub mod oozing;
pub mod poison;
pub mod raid_omen;
pub mod regeneration;
pub mod saturation;
pub mod weaving;
pub mod wind_charged;
pub mod wither;

use pumpkin_data::damage::DamageType;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::bedrock::packets::client::mob_effect::{CMobEffect, Event as MobEffectEvent};
use pumpkin_protocol::bedrock::types::PlayerInputTick;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::CUpdateMobEffect;
use pumpkin_util::GameMode;
use pumpkin_util::math::vector3::Vector3;
use std::sync::Arc;
use tracing::warn;

use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use crate::entity::player::Player;
use crate::entity::{NBTStorage, NBTStorageInit};
use crate::world::World;

pub trait MobEffect: Send + Sync {
    /// Returns true if `apply_effect_tick` should be called for the current tick and duration.
    fn should_apply_effect_tick(&self, _duration: i32, _amplifier: u8) -> bool {
        false
    }

    /// Applies periodic/tick-based effect logic on a living entity. Returning false ends the effect.
    fn apply_effect_tick(&self, _living: &LivingEntity, _amplifier: u8) -> bool {
        true
    }

    /// Called when the effect is newly added, not when an existing one is replaced.
    fn on_effect_added(&self, _living: &LivingEntity, _amplifier: u8) {}

    /// Called when an entity carrying this effect is hurt.
    fn on_mob_hurt(
        &self,
        _living: &LivingEntity,
        _amplifier: u8,
        _damage_type: &DamageType,
        _damage_amount: f32,
    ) {
    }

    /// Called when an entity carrying this effect dies.
    fn on_mob_death(&self, _living: &LivingEntity, _amplifier: u8, _damage_type: &DamageType) {}
}

pub static ABSORPTION: absorption::AbsorptionMobEffect = absorption::AbsorptionMobEffect;
pub static INSTANT_HEALTH: heal_or_harm::HealOrHarmMobEffect = heal_or_harm::HealOrHarmMobEffect {
    effect_type: &StatusEffect::INSTANT_HEALTH,
};
pub static INSTANT_DAMAGE: heal_or_harm::HealOrHarmMobEffect = heal_or_harm::HealOrHarmMobEffect {
    effect_type: &StatusEffect::INSTANT_DAMAGE,
};
pub static REGENERATION: regeneration::RegenerationMobEffect = regeneration::RegenerationMobEffect;
pub static POISON: poison::PoisonMobEffect = poison::PoisonMobEffect;
pub static WITHER: wither::WitherMobEffect = wither::WitherMobEffect;
pub static FREEZING: freezing::FreezingMobEffect = freezing::FreezingMobEffect;
pub static HUNGER: hunger::HungerMobEffect = hunger::HungerMobEffect;
pub static SATURATION: saturation::SaturationMobEffect = saturation::SaturationMobEffect;
pub static RAID_OMEN: raid_omen::RaidOmenMobEffect = raid_omen::RaidOmenMobEffect;
pub static INFESTED: infested::InfestedMobEffect = infested::InfestedMobEffect;
pub static OOZING: oozing::OozingMobEffect = oozing::OozingMobEffect;
pub static WEAVING: weaving::WeavingMobEffect = weaving::WeavingMobEffect;
pub static WIND_CHARGED: wind_charged::WindChargedMobEffect = wind_charged::WindChargedMobEffect;

#[must_use]
pub fn get_mob_effect(effect: &'static StatusEffect) -> Option<&'static dyn MobEffect> {
    if effect == &StatusEffect::ABSORPTION {
        Some(&ABSORPTION)
    } else if effect == &StatusEffect::INSTANT_HEALTH {
        Some(&INSTANT_HEALTH)
    } else if effect == &StatusEffect::INSTANT_DAMAGE {
        Some(&INSTANT_DAMAGE)
    } else if effect == &StatusEffect::REGENERATION {
        Some(&REGENERATION)
    } else if effect == &StatusEffect::POISON {
        Some(&POISON)
    } else if effect == &StatusEffect::WITHER {
        Some(&WITHER)
    } else if effect == &StatusEffect::FREEZING {
        Some(&FREEZING)
    } else if effect == &StatusEffect::HUNGER {
        Some(&HUNGER)
    } else if effect == &StatusEffect::SATURATION {
        Some(&SATURATION)
    } else if effect == &StatusEffect::RAID_OMEN {
        Some(&RAID_OMEN)
    } else if effect == &StatusEffect::INFESTED {
        Some(&INFESTED)
    } else if effect == &StatusEffect::OOZING {
        Some(&OOZING)
    } else if effect == &StatusEffect::WEAVING {
        Some(&WEAVING)
    } else if effect == &StatusEffect::WIND_CHARGED {
        Some(&WIND_CHARGED)
    } else {
        None
    }
}

/// Gives `effect` to survival and adventure players within `radius` that are not allied to
/// `source` and either lack it, have a weaker one, or have one ending within `display_limit`.
pub fn add_effect_to_players_around(
    world: &World,
    source: Option<&dyn EntityBase>,
    position: Vector3<f64>,
    radius: f64,
    effect: &Effect,
    display_limit: i32,
) -> Vec<Arc<Player>> {
    let players: Vec<_> = world
        .get_nearby_players(position, radius)
        .into_iter()
        .filter(|player| {
            matches!(
                player.gamemode.load(),
                GameMode::Survival | GameMode::Adventure
            ) && source.is_none_or(|source| !source.is_allied_to(player.as_ref()))
                && player
                    .get_entity()
                    .pos
                    .load()
                    .squared_distance_to_vec(&position)
                    < radius * radius
                && player.get_effect(effect.effect_type).is_none_or(|current| {
                    current.amplifier < effect.amplifier
                        || crate::entity::living::ends_within(current.duration, display_limit - 1)
                })
        })
        .collect();
    for player in &players {
        player
            .living_entity
            .add_effect_with_source(effect.clone(), source);
    }
    players
}

#[must_use]
const fn update_packet_flags(effect: &Effect, blend: bool) -> i8 {
    let mut flags = 0;
    if effect.ambient {
        flags |= 1;
    }
    if effect.show_particles {
        flags |= 2;
    }
    if effect.show_icon {
        flags |= 4;
    }
    if blend {
        flags |= 8;
    }
    flags
}

/// The Java and Bedrock packets that add or update `effect` on `entity_id`. `blend` sets the
/// Java blend flag, `bedrock_event` is `CMobEffect::EVENT_ADD` or `CMobEffect::EVENT_MODIFY`.
#[must_use]
pub fn effect_update_packets(
    entity_id: i32,
    effect: &Effect,
    blend: bool,
    bedrock_event: MobEffectEvent,
) -> (CUpdateMobEffect, CMobEffect) {
    let je_packet = CUpdateMobEffect::new(
        VarInt(entity_id),
        VarInt(i32::from(effect.effect_type.id)),
        VarInt(i32::from(effect.amplifier)),
        VarInt(effect.duration),
        update_packet_flags(effect, blend),
    );
    let be_packet = CMobEffect {
        target_runtime_id: (entity_id as u64).into(),
        event_id: bedrock_event,
        effect_id: VarInt(effect.effect_type.to_bedrock_id()),
        effect_amplifier: VarInt(i32::from(effect.amplifier)),
        show_particles: effect.show_particles,
        effect_duration_ticks: VarInt(effect.duration),
        tick: PlayerInputTick(0),
        ambient: effect.ambient,
    };
    (je_packet, be_packet)
}

const MAX_HIDDEN_EFFECTS: usize = 255;

fn write_effect_details(effect: &Effect, nbt: &mut NbtCompound) {
    if effect.amplifier > 0 {
        nbt.put("amplifier", NbtTag::Byte(effect.amplifier as i8));
    }
    nbt.put("duration", NbtTag::Int(effect.duration));
    if effect.ambient {
        nbt.put("ambient", NbtTag::Byte(1));
    }
    if !effect.show_particles {
        nbt.put("show_particles", NbtTag::Byte(0));
    }
    nbt.put("show_icon", NbtTag::Byte(i8::from(effect.show_icon)));
}

fn read_effect_details(effect_type: &'static StatusEffect, nbt: &NbtCompound) -> Effect {
    let show_particles = nbt.get_byte("show_particles").unwrap_or(1) == 1;
    let amplifier = nbt
        .get_byte("amplifier")
        .map(|b| b as u8)
        .or_else(|| nbt.get_int("amplifier").map(|i| i.clamp(0, 255) as u8))
        .unwrap_or(0);
    Effect {
        effect_type,
        duration: nbt.get_int("duration").unwrap_or(0),
        amplifier,
        ambient: nbt.get_byte("ambient").unwrap_or(0) == 1,
        show_particles,
        show_icon: nbt
            .get_byte("show_icon")
            .map_or(show_particles, |show_icon| show_icon == 1),
        blend: false,
    }
}

pub(crate) fn write_hidden_effects(nbt: &mut NbtCompound, hidden: &[Effect]) {
    let mut nested: Option<NbtCompound> = None;
    for effect in hidden.iter().rev() {
        let mut current = NbtCompound::new();
        write_effect_details(effect, &mut current);
        if let Some(child) = nested {
            current.put("hidden_effect", NbtTag::Compound(child));
        }
        nested = Some(current);
    }
    if let Some(root_hidden) = nested {
        nbt.put("hidden_effect", NbtTag::Compound(root_hidden));
    }
}

#[must_use]
pub(crate) fn read_hidden_effects(
    effect_type: &'static StatusEffect,
    nbt: &NbtCompound,
) -> Vec<Effect> {
    let mut hidden = Vec::new();
    let mut current = nbt;
    while hidden.len() < MAX_HIDDEN_EFFECTS
        && let Some(hidden_nbt) = current.get_compound("hidden_effect")
    {
        hidden.push(read_effect_details(effect_type, hidden_nbt));
        current = hidden_nbt;
    }
    hidden
}

impl NBTStorage for Effect {
    fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put("id", self.effect_type.minecraft_name);
        write_effect_details(self, nbt);
    }
}

impl NBTStorageInit for Effect {
    fn create_from_nbt(nbt: &mut NbtCompound) -> Option<Self> {
        let Some(effect_id) = nbt.get_string("id") else {
            warn!("Unable to read effect. Effect id is not present");
            return None;
        };
        let Some(effect_type) = StatusEffect::from_minecraft_name(effect_id) else {
            warn!("Unable to read effect. Unknown effect type: {effect_id}");
            return None;
        };
        Some(read_effect_details(effect_type, nbt))
    }
}

#[cfg(test)]
mod tests {
    use super::MobEffect;
    use super::{
        poison::PoisonMobEffect, regeneration::RegenerationMobEffect, wither::WitherMobEffect,
    };

    #[test]
    fn periodic_effect_intervals_follow_java_int_shift() {
        // Regeneration `50 >> amp`: 3 at amp 4, 1 at amp 5, 0 (every tick) at amp 6,
        // and Java masks the shift, so amp 32 is back to 50.
        let regeneration = RegenerationMobEffect;
        assert!(regeneration.should_apply_effect_tick(50, 0));
        assert!(!regeneration.should_apply_effect_tick(49, 0));
        assert!(!regeneration.should_apply_effect_tick(4, 4));
        assert!(regeneration.should_apply_effect_tick(4, 5));
        assert!(regeneration.should_apply_effect_tick(7, 6));
        assert!(!regeneration.should_apply_effect_tick(49, 32));
        assert!(regeneration.should_apply_effect_tick(0, 0));

        // Wither `40 >> amp`: 2 at amp 4, 1 at amp 5.
        let wither = WitherMobEffect;
        assert!(!wither.should_apply_effect_tick(3, 4));
        assert!(wither.should_apply_effect_tick(3, 5));

        // Poison `25 >> amp`: 1 at amp 4, 0 at amp 5, 25 again at amp 32.
        let poison = PoisonMobEffect;
        assert!(poison.should_apply_effect_tick(3, 5));
        assert!(!poison.should_apply_effect_tick(24, 32));
    }
}
