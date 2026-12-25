#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_inventory::beacon_screen_handler::BeaconScreenHandler;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_protocol::java::server::play::SSetBeacon;

impl JavaClient {
    pub fn handle_set_beacon(&self, player: &Arc<Player>, packet: &SSetBeacon) {
        let is_valid = {
            let screen_handler_lock = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let mut screen_handler = screen_handler_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            let Some(beacon_handler) = screen_handler
                .as_any_mut()
                .downcast_mut::<BeaconScreenHandler>()
            else {
                debug!(
                    "Player {} interacted with invalid menu (expected beacon)",
                    player.gameprofile.name
                );
                return;
            };

            if !beacon_handler.can_use(player.as_ref()) {
                return;
            }
            beacon_handler.update_effects(
                player.as_ref(),
                packet.primary_effect.map(|v| v.0),
                packet.secondary_effect.map(|v| v.0),
            )
        };

        if !is_valid {
            let primary_id = packet.primary_effect.map(|v| v.0);
            let secondary_id = packet.secondary_effect.map(|v| v.0);
            warn!(
                "Player {} tried to set invalid beacon effects: primary {:?}, secondary {:?}",
                player.gameprofile.name, primary_id, secondary_id
            );
            self.try_kick(&TextComponent::translate(
                "multiplayer.disconnect.generic",
                &[],
            ));
        }
    }
}
