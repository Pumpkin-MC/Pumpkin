use super::{EnderDragonEntity, EnderDragonPhase, Phase};
use crate::entity::EntityBase;
use std::sync::atomic::Ordering;

impl Phase {
    pub(super) fn land(&self, dragon: &EnderDragonEntity) {
        let target = *self
            .flight()
            .target
            .get_or_insert_with(|| dragon.egg().to_f64());
        if target.squared_distance_to_vec(&dragon.get_entity().pos.load()) < 1.0 {
            dragon.phase_manager.flame_count.store(0, Ordering::Relaxed);
            dragon.set_phase(EnderDragonPhase::SitScanning);
        }
    }
}
