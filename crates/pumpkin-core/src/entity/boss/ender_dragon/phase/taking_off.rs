use super::super::path::Flight;
use super::{EnderDragonEntity, EnderDragonPhase, Phase};
use crate::entity::EntityBase;

impl Phase {
    pub(super) fn take_off(&self, dragon: &EnderDragonEntity) {
        let pos = dragon.get_entity().pos.load();
        if self.flight().path.is_some() {
            if dragon.egg().to_centered_f64().squared_distance_to_vec(&pos) >= 100.0 {
                dragon.set_phase(EnderDragonPhase::Circling);
            }
            return;
        }
        let start = dragon.closest_node(pos);
        let opposite = dragon.opposite_node(dragon.head_look_vector());
        let end = Flight::ring_index(
            opposite as i32,
            dragon.crystals_alive().is_some_and(|n| n > 0),
        );
        let mut flight = self.flight();
        flight.path = dragon.find_path(start, end, None);
        flight.navigate(dragon);
    }
}
