use pumpkin_data::attributes::Attributes;

use super::AttributeBehaviour;
use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use crate::plugin::api::events::entity::AttributeCause;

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

impl LivingEntity {
    /// Returns the current maximum health for this entity
    pub fn get_max_health(&self) -> f32 {
        self.get_attribute_value(&Attributes::MAX_HEALTH) as f32
    }

    /// Sets the maximum health for this entity
    pub fn set_max_health(&self, max_health: f32, cause: AttributeCause) {
        if !self.set_attribute_base(&Attributes::MAX_HEALTH, f64::from(max_health), cause) {
            return;
        }
        let max_health = self.get_max_health();

        // Clamp current health to new max if needed and send metadata update
        let current_health = self.health.load();
        if current_health > max_health {
            self.set_health(max_health);
        }
    }
}
