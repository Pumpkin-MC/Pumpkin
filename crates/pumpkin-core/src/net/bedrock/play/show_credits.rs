#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_protocol::bedrock::packets::server::SShowCredits;

impl BedrockClient {
    /// The Bedrock counterpart of Java's `PERFORM_RESPAWN` after the end credits: the
    /// client reports that they ended.
    pub fn handle_show_credits(&self, player: &Arc<Player>, packet: &SShowCredits) {
        // A client only reports its own credits, so the runtime id is not checked.
        if packet.credits_state.0 == SShowCredits::END {
            player.finish_end_credits();
        }
    }
}
