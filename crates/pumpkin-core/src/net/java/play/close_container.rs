#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_close_container(&self, player: &Arc<Player>, sync_id: i32) {
        player.close_client_screen(sync_id);
    }
}
