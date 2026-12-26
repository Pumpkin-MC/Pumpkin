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
        let triggered = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .create_or_extend_raid(&player, raid_pos, &world, Some(amplifier))
            .is_some_and(|(_, triggered)| triggered);
        if triggered {
            player.increment_custom_stat(pumpkin_data::statistic::CustomStatistic::RaidTrigger, 1);
            player.trigger_voluntary_exile();
        }
        player.clear_raid_omen_position();
        false
    }
}
