#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_seen_advancement(&self, player: &Arc<Player>, packet: &SSeenAdvancement) {
        if let SSeenAdvancement::OpenTab(tab) = packet {
            let response = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .set_selected_tab(Some(tab.clone()));
            if let Some(response) = response {
                player.try_send_client_packet(&response);
            }
        }
    }
}
