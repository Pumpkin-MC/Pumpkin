pub mod absorption;
pub mod bad_omen;
pub mod freezing;
pub mod heal_or_harm;
pub mod hunger;
pub mod infested;
pub mod living;
pub mod oozing;
pub mod poison;
pub mod raid_omen;
pub mod regeneration;
pub mod saturation;
pub mod strength;
pub mod weaving;
pub mod wind_charged;
pub mod wither;

pub use living::{EffectSource, INFINITE_DURATION};
pub(crate) use living::{RefusesEffects, ends_within};

use pumpkin_data::damage::DamageType;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::bedrock::client::CMobEffect;
use pumpkin_protocol::codec::{var_int::VarInt, var_ulong::VarULong};
use pumpkin_protocol::java::client::play::CUpdateMobEffect;
use pumpkin_util::GameMode;
use pumpkin_util::math::vector3::Vector3;
use std::sync::Arc;
use tracing::warn;

use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use crate::entity::player::Player;
use crate::entity::{NBTStorage, NBTStorageInit};
use crate::plugin::api::events::entity::EffectCause;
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
pub static BAD_OMEN: bad_omen::BadOmenMobEffect = bad_omen::BadOmenMobEffect;
pub static RAID_OMEN: raid_omen::RaidOmenMobEffect = raid_omen::RaidOmenMobEffect;
pub static INFESTED: infested::InfestedMobEffect = infested::InfestedMobEffect;
pub static OOZING: oozing::OozingMobEffect = oozing::OozingMobEffect;
pub static WEAVING: weaving::WeavingMobEffect = weaving::WeavingMobEffect;
pub static WIND_CHARGED: wind_charged::WindChargedMobEffect = wind_charged::WindChargedMobEffect;

/// Effects with behaviour beyond their attribute modifiers.
static MOB_EFFECTS: &[(&StatusEffect, &dyn MobEffect)] = &[
    (&StatusEffect::ABSORPTION, &ABSORPTION),
    (&StatusEffect::INSTANT_HEALTH, &INSTANT_HEALTH),
    (&StatusEffect::INSTANT_DAMAGE, &INSTANT_DAMAGE),
    (&StatusEffect::REGENERATION, &REGENERATION),
    (&StatusEffect::POISON, &POISON),
    (&StatusEffect::WITHER, &WITHER),
    (&StatusEffect::FREEZING, &FREEZING),
    (&StatusEffect::HUNGER, &HUNGER),
    (&StatusEffect::SATURATION, &SATURATION),
    (&StatusEffect::BAD_OMEN, &BAD_OMEN),
    (&StatusEffect::RAID_OMEN, &RAID_OMEN),
    (&StatusEffect::INFESTED, &INFESTED),
    (&StatusEffect::OOZING, &OOZING),
    (&StatusEffect::WEAVING, &WEAVING),
    (&StatusEffect::WIND_CHARGED, &WIND_CHARGED),
];

#[must_use]
pub fn get_mob_effect(effect: &'static StatusEffect) -> Option<&'static dyn MobEffect> {
    MOB_EFFECTS
        .iter()
        .find(|(effect_type, _)| *effect_type == effect)
        .map(|&(_, mob_effect)| mob_effect)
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
    cause: EffectCause,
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
                        || crate::entity::effects::ends_within(current.duration, display_limit - 1)
                })
        })
        .collect();
    for player in &players {
        player
            .living_entity
            .add_effect_with_source(effect.clone(), source, cause);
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

/// Bedrock `MobEffect` id of `effect`, `None` for effects Bedrock does not have.
#[must_use]
pub fn bedrock_effect_id(effect: &StatusEffect) -> Option<i32> {
    BEDROCK_EFFECT_IDS
        .iter()
        .find(|(java, _)| java.id == effect.id)
        .map(|&(_, bedrock)| bedrock)
}

/// Java effect -> Bedrock `MobEffect` id. Glowing, luck, unluck, dolphins grace and freezing
/// are Java-only; Bedrock's fatal poison (25) has no Java effect.
const BEDROCK_EFFECT_IDS: &[(&StatusEffect, i32)] = &[
    (&StatusEffect::SPEED, 1),
    (&StatusEffect::SLOWNESS, 2),
    (&StatusEffect::HASTE, 3),
    (&StatusEffect::MINING_FATIGUE, 4),
    (&StatusEffect::STRENGTH, 5),
    (&StatusEffect::INSTANT_HEALTH, 6),
    (&StatusEffect::INSTANT_DAMAGE, 7),
    (&StatusEffect::JUMP_BOOST, 8),
    (&StatusEffect::NAUSEA, 9),
    (&StatusEffect::REGENERATION, 10),
    (&StatusEffect::RESISTANCE, 11),
    (&StatusEffect::FIRE_RESISTANCE, 12),
    (&StatusEffect::WATER_BREATHING, 13),
    (&StatusEffect::INVISIBILITY, 14),
    (&StatusEffect::BLINDNESS, 15),
    (&StatusEffect::NIGHT_VISION, 16),
    (&StatusEffect::HUNGER, 17),
    (&StatusEffect::WEAKNESS, 18),
    (&StatusEffect::POISON, 19),
    (&StatusEffect::WITHER, 20),
    (&StatusEffect::HEALTH_BOOST, 21),
    (&StatusEffect::ABSORPTION, 22),
    (&StatusEffect::SATURATION, 23),
    (&StatusEffect::LEVITATION, 24),
    (&StatusEffect::CONDUIT_POWER, 26),
    (&StatusEffect::SLOW_FALLING, 27),
    (&StatusEffect::BAD_OMEN, 28),
    (&StatusEffect::HERO_OF_THE_VILLAGE, 29),
    (&StatusEffect::DARKNESS, 30),
    (&StatusEffect::TRIAL_OMEN, 31),
    (&StatusEffect::WIND_CHARGED, 32),
    (&StatusEffect::WEAVING, 33),
    (&StatusEffect::OOZING, 34),
    (&StatusEffect::INFESTED, 35),
    (&StatusEffect::RAID_OMEN, 36),
    (&StatusEffect::BREATH_OF_THE_NAUTILUS, 37),
];

/// The Java and Bedrock packets that add or update `effect` on `entity_id`.
///
/// `blend` sets the Java blend flag, `bedrock_event` is `CMobEffect::EVENT_ADD` or
/// `CMobEffect::EVENT_MODIFY`. No Bedrock packet for a Java-only effect.
#[must_use]
pub fn effect_update_packets(
    entity_id: i32,
    effect: &Effect,
    blend: bool,
    bedrock_event: u8,
) -> (CUpdateMobEffect, Option<CMobEffect>) {
    let je_packet = CUpdateMobEffect::new(
        VarInt(entity_id),
        VarInt(i32::from(effect.effect_type.id)),
        VarInt(i32::from(effect.amplifier)),
        VarInt(effect.duration),
        update_packet_flags(effect, blend),
    );
    let be_packet = bedrock_effect_id(effect.effect_type).map(|effect_id| CMobEffect {
        target_runtime_id: VarULong(entity_id as u64),
        event_id: bedrock_event,
        effect_id: VarInt(effect_id),
        effect_amplifier: VarInt(i32::from(effect.amplifier)),
        show_particles: effect.show_particles,
        effect_duration_ticks: VarInt(effect.duration),
        tick: VarULong(0),
        ambient: effect.ambient,
    });
    (je_packet, be_packet)
}

/// The Bedrock packet removing `effect_type` from `entity_id`, `None` for a Java-only effect.
#[must_use]
pub fn bedrock_remove_effect_packet(
    entity_id: i32,
    effect_type: &StatusEffect,
) -> Option<CMobEffect> {
    bedrock_effect_id(effect_type).map(|effect_id| CMobEffect {
        target_runtime_id: VarULong(entity_id as u64),
        event_id: CMobEffect::EVENT_REMOVE,
        effect_id: VarInt(effect_id),
        effect_amplifier: VarInt(0),
        show_particles: false,
        effect_duration_ticks: VarInt(0),
        tick: VarULong(0),
        ambient: false,
    })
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
    use super::{BEDROCK_EFFECT_IDS, MobEffect, bedrock_effect_id};
    use super::{
        poison::PoisonMobEffect, regeneration::RegenerationMobEffect, wither::WitherMobEffect,
    };
    use pumpkin_data::effect::StatusEffect;

    #[test]
    fn bedrock_effect_ids_cover_every_shared_effect() {
        let java_only = [
            &StatusEffect::GLOWING,
            &StatusEffect::LUCK,
            &StatusEffect::UNLUCK,
            &StatusEffect::DOLPHINS_GRACE,
            &StatusEffect::FREEZING,
        ];
        for effect in StatusEffect::ALL {
            let bedrock = bedrock_effect_id(effect);
            assert_eq!(
                bedrock.is_none(),
                java_only.contains(effect),
                "{}",
                effect.minecraft_name
            );
        }
        // Bedrock ids are unique and skip fatal poison (25).
        let mut ids: Vec<i32> = BEDROCK_EFFECT_IDS.iter().map(|&(_, id)| id).collect();
        ids.sort_unstable();
        let expected: Vec<i32> = (1..=37).filter(|&id| id != 25).collect();
        assert_eq!(ids, expected);

        assert_eq!(bedrock_effect_id(&StatusEffect::SPEED), Some(1));
        assert_eq!(bedrock_effect_id(&StatusEffect::LEVITATION), Some(24));
        assert_eq!(bedrock_effect_id(&StatusEffect::CONDUIT_POWER), Some(26));
        assert_eq!(bedrock_effect_id(&StatusEffect::RAID_OMEN), Some(36));
        assert_eq!(bedrock_effect_id(&StatusEffect::WIND_CHARGED), Some(32));
        assert_eq!(
            bedrock_effect_id(&StatusEffect::BREATH_OF_THE_NAUTILUS),
            Some(37)
        );
    }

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
