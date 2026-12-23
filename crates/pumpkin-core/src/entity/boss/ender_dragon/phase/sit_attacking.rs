use super::{EnderDragonEntity, EnderDragonPhase, Phase};
use std::sync::atomic::Ordering;

const ROAR_DURATION: i32 = 40;

impl Phase {
    pub(super) fn roar(&self, dragon: &EnderDragonEntity) {
        if self.ticks.fetch_add(1, Ordering::Relaxed) >= ROAR_DURATION {
            dragon.set_phase(EnderDragonPhase::SitBreathing);
        }
    }
}
