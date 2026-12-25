#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_protocol::java::client::play::CKeepAlive;
use std::time::{Duration, Instant};

impl JavaClient {
    /// Sends a keep-alive every `keep_alive_time` seconds until the client times out.
    pub(in crate::net::java) async fn send_keep_alives(&self, keep_alive_time: u64) {
        let mut keep_alive_interval =
            tokio::time::interval(Duration::from_secs(keep_alive_time.max(1)));
        let timeout_duration = Duration::from_secs(keep_alive_time.saturating_mul(2).max(1));

        // Skip the immediate first tick so we don't send a keep-alive the exact millisecond they join
        keep_alive_interval.tick().await;

        loop {
            keep_alive_interval.tick().await;

            // Check if the client has timed out on keep-alive responses or no packet activity
            let has_timed_out = {
                let pending = self
                    .pending_keep_alives
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                pending
                    .iter()
                    .any(|(_, send_time)| send_time.elapsed() > timeout_duration)
            } || (self.wait_for_keep_alive.load(Ordering::Relaxed)
                && self.last_keep_alive_time.load().elapsed() > timeout_duration)
                || (self.last_packet_time.load().elapsed() > timeout_duration);

            if has_timed_out {
                self.kick(pumpkin_macros::translate_cross!(
                    translation::java::DISCONNECT_TIMEOUT,
                    translation::bedrock::DISCONNECT_TIMEOUT
                ))
                .await;
                return;
            }

            let keep_alive_id = i64::from(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as i32,
            );

            self.keep_alive_id.store(keep_alive_id);
            self.wait_for_keep_alive.store(true, Ordering::Relaxed);
            self.last_keep_alive_time.store(Instant::now());
            {
                let mut pending = self
                    .pending_keep_alives
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                pending.push((keep_alive_id, Instant::now()));
                if pending.len() > 16 {
                    pending.remove(0);
                }
            }
            let packet = CKeepAlive::new(keep_alive_id);
            self.enqueue_client_packet(&packet).await;
        }
    }

    pub fn handle_keep_alive(&self, player: &Player, keep_alive: &SKeepAlive) {
        let mut pending = self
            .pending_keep_alives
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pos) = pending
            .iter()
            .position(|(id, _)| *id == keep_alive.keep_alive_id)
        {
            let (_, send_time) = pending.swap_remove(pos);
            let ping = send_time.elapsed().as_millis() as u32;
            // Vanilla logic
            player.ping.store(
                (player.ping.load(Ordering::Relaxed) * 3 + ping) / 4,
                Ordering::Relaxed,
            );
            self.wait_for_keep_alive.store(false, Ordering::Relaxed);
        } else if keep_alive.keep_alive_id == self.keep_alive_id.load() {
            let ping = self.last_keep_alive_time.load().elapsed().as_millis() as u32;
            player.ping.store(
                (player.ping.load(Ordering::Relaxed) * 3 + ping) / 4,
                Ordering::Relaxed,
            );
            self.wait_for_keep_alive.store(false, Ordering::Relaxed);
        } else {
            debug!(
                "Ignored unexpected or duplicate keep alive id {} from player {}",
                keep_alive.keep_alive_id, player.gameprofile.name
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::{java_sound_recipient, server_with};
    use pumpkin_data::{dimension::Dimension, packet::clientbound::play::KEEP_ALIVE};
    use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;
    use tokio::{io::AsyncWriteExt, time::timeout};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn keep_alive_does_not_drop_a_partly_read_packet()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server_with(&folder, |config| {
            config.networking.java.keep_alive_time = 1;
        })
        .await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, peer) = java_sound_recipient(&server, &world, "PartialPacket")?;
        let (peer_read, mut peer_write) = tokio::io::split(peer);
        let mut decoder = TCPNetworkDecoder::new(peer_read);

        let reader = tokio::spawn({
            let (player, server) = (player.clone(), server.clone());
            async move {
                let client = player.client.java().unwrap();
                client.progress_player_packets(&player, &server).await;
            }
        });

        // Length, id and payload of two packets; the keep-alive arrives inside the first.
        peer_write.write_all(&[5, 1, 10, 11]).await?;
        let deadline = Duration::from_secs(5);
        while timeout(deadline, decoder.get_raw_packet()).await??.id != KEEP_ALIVE.0 {}
        peer_write.write_all(&[12, 13, 2, 2, 20]).await?;

        for (id, payload) in [(1, &[10, 11, 12, 13][..]), (2, &[20])] {
            let packet = timeout(deadline, async {
                loop {
                    if let Some(packet) = player.inbound_packets.pop() {
                        break packet;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await?;
            assert_eq!((packet.id, packet.payload.as_ref()), (id, payload));
        }

        player.client.java().ok_or("Expected Java client")?.close();
        timeout(deadline, reader).await??;
        server.shutdown().await;
        Ok(())
    }
}
