use super::{EnderDragonEntity, EnderDragonPhase, Phase};
use crate::entity::{EntityBase, ai::pathfinder::path::Path};
use pumpkin_util::math::vector3::Vector3;

impl Phase {
    pub(super) fn approach(&self, dragon: &EnderDragonEntity) {
        if !self.needs_new_target(dragon) {
            return;
        }
        if self.flight().path.as_ref().is_none_or(Path::is_done) {
            let start = dragon.closest_node(dragon.get_entity().pos.load());
            let egg = dragon.egg();
            let destination = dragon.nearest_player_to_egg(egg).map_or_else(
                || dragon.closest_node(Vector3::new(40.0, f64::from(egg.0.y), 0.0)),
                |player| {
                    let pos = player.get_entity().pos.load();
                    dragon.opposite_node(Vector3::new(pos.x, 0.0, pos.z).normalize())
                },
            );
            self.flight().path = dragon.find_path(start, destination, Some(egg));
        }

        self.flight().navigate(dragon);
        if self.flight().path.as_ref().is_some_and(Path::is_done) {
            dragon.set_phase(EnderDragonPhase::Landing);
        }
    }
}
