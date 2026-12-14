use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_util::Difficulty;

use crate::entity::effects::MobEffect;
use crate::entity::living::LivingEntity;
use crate::plugin::api::events::entity::EffectCause;
use crate::world::raid::Raid;

pub struct BadOmenMobEffect;

impl BadOmenMobEffect {
    pub const RAID_OMEN_DURATION: i32 = 600;
}

impl MobEffect for BadOmenMobEffect {
    fn should_apply_effect_tick(&self, _duration: i32, _amplifier: u8) -> bool {
        true
    }

    fn apply_effect_tick(&self, living: &LivingEntity, amplifier: u8) -> bool {
        let world = living.entity.world.load();
        let Some(player) = world.get_player_by_id(living.entity.entity_id) else {
            return true;
        };
        if player.is_spectator() || world.level_info.load().difficulty == Difficulty::Peaceful {
            return true;
        }
        let pos = living.entity.block_pos.load();
        if !world.is_village(&pos) {
            return true;
        }
        let omen_maxed = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_nearby_raid(&pos, Raid::VALID_RAID_RADIUS_SQR)
            .is_some_and(|raid| raid.get_raid_omen_level() >= Raid::MAX_RAID_OMEN_LEVEL);
        if omen_maxed {
            return true;
        }

        let raid_omen = Effect::new(
            &StatusEffect::RAID_OMEN,
            Self::RAID_OMEN_DURATION,
            amplifier,
        )
        .blend();
        // Converted here rather than by returning false, to keep the omen cause. A cancelled
        // conversion leaves bad omen as it is, to try again on a later tick.
        if player.living_entity.convert_effect(
            &StatusEffect::BAD_OMEN,
            raid_omen,
            EffectCause::Omen,
        ) {
            player.set_raid_omen_position(pos);
        }
        true
    }
}
