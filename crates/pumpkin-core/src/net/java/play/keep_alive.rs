#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_protocol::java::client::play::CKeepAlive;
use std::time::{Duration, Instant};

impl JavaClient {
    /// Sends a keep-alive every `keep_alive_time` seconds and returns once the client has timed out.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::{java_sound_recipient, server_with};
    use crate::plugin::{
        BoxFuture, EventRwHandler, api::events::EventPriority, server::packet::PacketSentEvent,
    };
    use pumpkin_data::{
        dimension::Dimension,
        packet::clientbound::play::{DISCONNECT, KEEP_ALIVE},
    };
    use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;
    use tokio::{io::AsyncWriteExt, sync::Notify, time::timeout};

    /// Holds the writer at the disconnect packet.
    #[derive(Default)]
    struct StallDisconnect {
        entered: Notify,
        resume: Notify,
    }

    impl EventRwHandler<PacketSentEvent> for StallDisconnect {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == DISCONNECT.0 {
                    self.entered.notify_one();
                    self.resume.notified().await;
                }
            })
        }
    }

    fn spawn_reader(player: &Arc<Player>, server: &Arc<Server>) -> tokio::task::JoinHandle<()> {
        let (player, server) = (player.clone(), server.clone());
        tokio::spawn(async move {
            let client = player.client.java().unwrap();
            client.progress_player_packets(&player, &server).await;
        })
    }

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

        let reader = spawn_reader(&player, &server);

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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_timed_out_client_gets_no_more_packets_in() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = server_with(&folder, |config| {
            config.networking.java.keep_alive_time = 1;
        })
        .await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, mut peer) = java_sound_recipient(&server, &world, "TimedOut")?;
        let handler = Arc::new(StallDisconnect::default());
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);

        // The first keep-alive tick finds the client silent for too long.
        let client = player.client.java().ok_or("Expected Java client")?;
        client.last_packet_time.store(
            Instant::now()
                .checked_sub(Duration::from_secs(60))
                .ok_or("Expected an earlier instant")?,
        );
        let reader = spawn_reader(&player, &server);

        let deadline = Duration::from_secs(5);
        timeout(deadline, handler.entered.notified()).await?;
        peer.write_all(&[2, 1, 10]).await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!client.close_token.is_cancelled());
        assert!(player.inbound_packets.is_empty());

        handler.resume.notify_one();
        timeout(deadline, reader).await??;
        assert!(client.close_token.is_cancelled());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_timeout_does_not_replace_a_running_kick() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server_with(&folder, |config| {
            config.networking.java.keep_alive_time = 1;
        })
        .await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, peer) = java_sound_recipient(&server, &world, "KickedOnce")?;
        let (peer_read, mut peer_write) = tokio::io::split(peer);
        let client = player.client.java().ok_or("Expected Java client")?;
        client.last_packet_time.store(
            Instant::now()
                .checked_sub(Duration::from_secs(60))
                .ok_or("Expected an earlier instant")?,
        );
        // More than the pipe holds, so the writer stalls until the peer reads.
        assert!(client.try_enqueue_raw_packet_direct(KEEP_ALIVE.0, &vec![0; 1 << 17]));
        let reader = spawn_reader(&player, &server);

        // A length that is no valid VarInt kicks at once. The keep-alive tick that would time
        // the client out passes during that kick.
        peer_write.write_all(&[0xff; 5]).await?;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!client.close_token.is_cancelled());

        let mut decoder = TCPNetworkDecoder::new(peer_read);
        let mut disconnects = 0;
        while let Ok(Ok(packet)) =
            timeout(Duration::from_millis(500), decoder.get_raw_packet()).await
        {
            disconnects += usize::from(packet.id == DISCONNECT.0);
        }
        assert_eq!(disconnects, 1);

        timeout(Duration::from_secs(1), reader).await??;
        assert!(client.close_token.is_cancelled());
        server.shutdown().await;
        Ok(())
    }
}
