//! Effect packets for Java and Bedrock clients.

use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_protocol::bedrock::client::CMobEffect;
use pumpkin_protocol::codec::{var_int::VarInt, var_ulong::VarULong};
use pumpkin_protocol::java::client::play::CUpdateMobEffect;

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

#[cfg(test)]
mod tests {
    use super::{BEDROCK_EFFECT_IDS, bedrock_effect_id};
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
}
