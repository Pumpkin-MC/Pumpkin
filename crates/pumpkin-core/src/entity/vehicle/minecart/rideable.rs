use std::sync::Arc;

use crate::entity::{Entity, player::Player};

pub(super) struct RideableMinecart;

impl RideableMinecart {
    /// Vanilla `Minecart.interact`, boarding through `Entity.startRiding`.
    pub(super) fn interact(entity: &Entity, player: &Arc<Player>) -> bool {
        entity.mount_vehicle_by_interaction(player, 1, || !entity.has_passengers())
    }
}
