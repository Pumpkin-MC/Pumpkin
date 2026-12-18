#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_keep_alive(&self, player: &Player, keep_alive: &SKeepAlive) {
        let send_time = {
            let mut pending = self
                .pending_keep_alives
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pending
                .iter()
                .position(|(id, _)| *id == keep_alive.keep_alive_id)
                .map(|pos| pending.swap_remove(pos).1)
                .or_else(|| {
                    (self.wait_for_keep_alive.load(Ordering::Relaxed)
                        && keep_alive.keep_alive_id == self.keep_alive_id.load())
                    .then(|| self.last_keep_alive_time.load())
                })
        };

        if let Some(send_time) = send_time {
            let rtt = u32::try_from(send_time.elapsed().as_millis()).unwrap_or(u32::MAX);
            let previous = player.ping.load(Ordering::Relaxed);
            // Vanilla ServerCommonPacketListenerImpl.handleKeepAlive: (this.latency * 3 + time) / 4
            let smoothed =
                u32::try_from((u64::from(previous) * 3 + u64::from(rtt)) / 4).unwrap_or(u32::MAX);
            player.ping.store(smoothed, Ordering::Relaxed);
            self.wait_for_keep_alive.store(false, Ordering::Relaxed);
        } else {
            debug!(
                "Ignored unexpected or duplicate keep alive id {} from player {}",
                keep_alive.keep_alive_id, player.gameprofile.name
            );
        }
    }
}
