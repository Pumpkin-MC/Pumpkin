use std::sync::Arc;

use crate::entity::{Entity, EntityBase, player::Player};

pub(super) struct RideableMinecart;

impl RideableMinecart {
    /// Vanilla `Minecart.interact`, boarding through `Entity.startRiding`.
    pub(super) fn interact(entity: &Entity, player: &Arc<Player>) -> bool {
        let rider = player.get_entity();
        if rider.is_sneaking() || entity.has_passengers() {
            return false;
        }
        let mounted = entity.mount_vehicle_by_interaction(player, || true);
        // An empty cart handled the click even when Java's start-riding attempt failed.
        mounted || player.client.java().is_some()
    }
}
