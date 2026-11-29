use crate::entity::effect::MobEffect;
use crate::entity::living::LivingEntity;

pub struct RaidOmenMobEffect;

impl MobEffect for RaidOmenMobEffect {
    fn should_apply_effect_tick(&self, duration: i32, _amplifier: u8) -> bool {
        duration == 1
    }

    fn apply_effect_tick(&self, living: &LivingEntity, amplifier: u8) -> bool {
        let world = living.entity.world.load();
        let Some(player) = world.get_player_by_id(living.entity.entity_id) else {
            return true;
        };
        if player.is_spectator() {
            return true;
        }
        let Some(raid_pos) = player.get_raid_omen_position() else {
            return true;
        };
        if world.dimension.can_start_raid && world.level_info.load().game_rules.raids {
            let mut raids = world
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let triggered = raids
                .create_or_extend_raid(raid_pos, &world, Some(amplifier))
                .is_some_and(|(_, triggered)| triggered);
            drop(raids);
            if triggered {
                player.increment_stat(
                    pumpkin_data::statistic::StatisticCategory::Custom,
                    pumpkin_data::statistic::CustomStatistic::RaidTrigger as i32,
                    1,
                );
            }
        }
        player.clear_raid_omen_position();
        false
    }
}
