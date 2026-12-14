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
