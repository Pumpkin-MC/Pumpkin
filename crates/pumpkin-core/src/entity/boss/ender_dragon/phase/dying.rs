use super::{EnderDragonEntity, Phase};
use pumpkin_world::chunk::ChunkHeightmapType;

impl Phase {
    pub(super) fn die(&self, dragon: &EnderDragonEntity) {
        self.flight()
            .target
            .get_or_insert_with(|| dragon.podium(ChunkHeightmapType::MotionBlocking).to_f64());
        dragon
            .mob_entity
            .living_entity
            .set_health(if self.needs_new_target(dragon) {
                0.0
            } else {
                1.0
            });
    }
}
