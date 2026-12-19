use pumpkin_data::attributes::Attributes;

use super::AttributeBehaviour;
use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;

pub struct MaxAbsorption;

impl AttributeBehaviour for MaxAbsorption {
    /// Absorption above the new maximum is lowered to it.
    fn on_updated(&self, living: &LivingEntity, _caller: &dyn EntityBase) {
        let max_absorption = living.get_max_absorption();
        if living.absorption.load() > max_absorption {
            living.set_absorption(max_absorption);
        }
    }
}

impl LivingEntity {
    #[must_use]
    pub fn get_max_absorption(&self) -> f32 {
        self.get_attribute_value(&Attributes::MAX_ABSORPTION) as f32
    }
}
