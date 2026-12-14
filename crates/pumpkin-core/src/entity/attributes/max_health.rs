use super::AttributeBehaviour;
use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;

pub struct MaxHealth;

impl AttributeBehaviour for MaxHealth {
    /// Health above the new maximum is lowered to it.
    fn on_updated(&self, living: &LivingEntity, caller: &dyn EntityBase) {
        let max_health = living.get_max_health();
        if living.health.load() > max_health {
            if let Some(player) = caller.get_player() {
                player.set_health(max_health);
            } else {
                living.set_health(max_health);
            }
        }
    }
}
