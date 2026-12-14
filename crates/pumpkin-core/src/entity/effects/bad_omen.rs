use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_util::Difficulty;

use crate::entity::effects::MobEffect;
use crate::entity::living::LivingEntity;
use crate::plugin::api::events::entity::{EffectAction, EffectCause};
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

        // Both halves are asked about before either happens: a cancelled one leaves bad omen
        // as it is, to convert on a later tick.
        let raid_omen = Effect::new(
            &StatusEffect::RAID_OMEN,
            Self::RAID_OMEN_DURATION,
            amplifier,
        )
        .blend();
        let living = &player.living_entity;
        let Some(raid_omen) = living.approve_effect_add(raid_omen, EffectCause::Omen) else {
            return true;
        };
        if !living.approve_effect_removal(
            &StatusEffect::BAD_OMEN,
            EffectAction::Removed,
            EffectCause::Omen,
        ) {
            return true;
        }
        living.add_approved_effect(raid_omen, None);
        player.set_raid_omen_position(pos);
        // Removed here rather than by returning false, to keep the omen cause.
        living.remove_approved_effect(&StatusEffect::BAD_OMEN);
        true
    }
}
