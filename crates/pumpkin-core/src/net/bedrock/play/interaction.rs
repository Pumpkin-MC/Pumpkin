use pumpkin_protocol::bedrock::types::ActorUniqueID;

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
                    target_actor_id: ActorUniqueID(-1),
                });
            }
            Action::StopRiding => {
                if let Some(vehicle) = player.get_entity().get_vehicle() {
                    vehicle.get_entity().remove_passenger(player.entity_id());
                }
            }
            _ => {}
        }
    }
}
