use super::{EnderDragonEntity, EnderDragonPhase, Phase};
use std::sync::atomic::Ordering;

const CHARGE_RECOVERY_TIME: i32 = 10;

impl Phase {
    pub(super) fn charge(&self, dragon: &EnderDragonEntity) {
        if self.get_fly_target_location().is_none() {
            tracing::warn!("Aborting dragon charge because no target was set");
            dragon.set_phase(EnderDragonPhase::Circling);
            return;
        }

        // Recovery advances again on every tick still outside the target range.
        if self.ticks.load(Ordering::Relaxed) > 0
            && self.ticks.fetch_add(1, Ordering::Relaxed) >= CHARGE_RECOVERY_TIME
        {
            dragon.set_phase(EnderDragonPhase::Circling);
        } else if self.needs_new_target(dragon) {
            self.ticks.fetch_add(1, Ordering::Relaxed);
        }
    }
}
