#[allow(clippy::wildcard_imports)]
use super::*;

impl BedrockClient {
    pub fn handle_interaction(&self, player: &Arc<Player>, packet: &SInteract) {
        match packet.action {
            Action::OpenInventory => {
                if player.open_vehicle_inventory() {
                    return;
                }
                if self.inventory_opened.load(Ordering::Relaxed) {
                    return;
                }
                self.inventory_opened.store(true, Ordering::Relaxed);
                self.try_enqueue_client_packet(&CContainerOpen {
                    container_id: 0,
                    container_type: 0xff,
                    position: BlockPos::ZERO,
                    target_entity_id: VarLong(-1),
                });
            }
            Action::StopRiding => {
                let entity = player.get_entity();
                // A late packet can still name a vehicle the player already left.
                if entity.get_vehicle().is_some_and(|vehicle| {
                    vehicle.get_entity().entity_id as u64 == packet.target_runtime_id.0
                }) {
                    entity.stop_riding();
                }
            }
            _ => {}
        }
    }
}
