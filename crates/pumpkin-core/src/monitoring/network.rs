use crate::{net::ClientPlatform, server::Server};
use crossbeam::queue::ArrayQueue;
use metrics::{
    Counter, Gauge, Histogram, counter, describe_counter, describe_gauge, describe_histogram,
    gauge, histogram,
};
pub use pumpkin_protocol::monitoring::Timer;
use pumpkin_protocol::monitoring::{CodecObserver, Stage};
use std::{sync::Arc, time::Duration};

const CAPACITY: usize = 16384;
const DURATION: &str = "pumpkin_network_operation_duration_seconds";

pub struct NetworkMetrics {
    pub java: Arc<NetworkProtocol>,
    pub bedrock: Arc<NetworkProtocol>,
    #[cfg(target_os = "linux")]
    pub tcp: Arc<super::tcp::TcpMetrics>,
}

impl NetworkMetrics {
    pub(super) fn register() -> Self {
        describe_histogram!(
            DURATION,
            "Duration of completed or interrupted network operations in seconds."
        );
        describe_counter!(
            "pumpkin_network_packets_total",
            "Game protocol packets by direction."
        );
        describe_counter!(
            "pumpkin_network_bytes_total",
            "Encoded game traffic bytes by direction."
        );
        describe_counter!(
            "pumpkin_network_connections_accepted_total",
            "Accepted game transport connections."
        );
        describe_gauge!(
            "pumpkin_network_connections",
            "Current open game transport connections."
        );
        describe_counter!(
            "pumpkin_network_unexpected_disconnects_total",
            "Connections dropped due to timeouts or detected transport failures."
        );
        describe_counter!(
            "pumpkin_network_authentication_attempts_total",
            "Completed game authentication attempts."
        );
        describe_counter!(
            "pumpkin_network_authentication_failures_total",
            "Failed game authentication attempts."
        );
        describe_counter!(
            "pumpkin_network_backpressure_events_total",
            "Packet queue capacity or byte limit events."
        );
        describe_counter!(
            "pumpkin_network_invalid_packets_total",
            "Detected invalid game frames or packets."
        );
        describe_counter!(
            "pumpkin_network_compression_bytes_total",
            "Input and output payload bytes for packet compression."
        );
        describe_gauge!(
            "pumpkin_network_inbound_queue_packets",
            "Packets awaiting simulation-thread processing."
        );
        describe_gauge!(
            "pumpkin_network_outbound_queue_bytes",
            "Payload bytes pending in outgoing queues."
        );
        describe_counter!(
            "pumpkin_network_samples_dropped_total",
            "Network timing samples dropped due to a full monitoring queue."
        );
        Self {
            java: Arc::new(NetworkProtocol::register("java")),
            bedrock: Arc::new(NetworkProtocol::register("bedrock")),
            #[cfg(target_os = "linux")]
            tcp: Arc::new(super::tcp::TcpMetrics::register()),
        }
    }

    pub(super) fn collect(&self) {
        self.java.collect();
        self.bedrock.collect();
    }

    pub(super) fn sample_queues(&self, server: &Server) {
        let mut java = (0, 0);
        let mut bedrock = (0, 0);
        server.for_each_player(|player| match player.client.as_ref() {
            ClientPlatform::Java(client) => {
                java.0 += player.inbound_packets.len();
                java.1 += client
                    .pending_bytes
                    .load(std::sync::atomic::Ordering::Relaxed);
            }
            ClientPlatform::Bedrock(client) => {
                bedrock.0 += player.inbound_packets.len();
                if !client.is_sub_client() {
                    bedrock.1 += client
                        .pending_bytes
                        .load(std::sync::atomic::Ordering::Relaxed);
                }
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        });
        for (metrics, (packets, bytes)) in [(&self.java, java), (&self.bedrock, bedrock)] {
            metrics.queue_packets.set(packets as f64);
            metrics.queue_bytes.set(bytes as f64);
        }
    }
}

pub struct NetworkProtocol {
    in_packets: Counter,
    in_bytes: Counter,
    out_packets: Counter,
    out_bytes: Counter,
    pub accepted: Counter,
    pub connected: Gauge,
    pub unexpected: Counter,
    pub invalid: Counter,
    pub pressure: Counter,
    auth: Counter,
    auth_failed: Counter,
    raw_compressed_bytes: Counter,
    compressed_bytes: Counter,
    queue_packets: Gauge,
    queue_bytes: Gauge,
    dropped: Counter,
    durations: [Histogram; Stage::ALL.len()],
    samples: ArrayQueue<(Stage, Duration)>,
}

impl NetworkProtocol {
    fn register(protocol: &'static str) -> Self {
        Self {
            in_packets: counter!("pumpkin_network_packets_total", "protocol" => protocol, "direction" => "incoming"),
            out_packets: counter!("pumpkin_network_packets_total", "protocol" => protocol, "direction" => "outgoing"),
            in_bytes: counter!("pumpkin_network_bytes_total", "protocol" => protocol, "direction" => "incoming"),
            out_bytes: counter!("pumpkin_network_bytes_total", "protocol" => protocol, "direction" => "outgoing"),
            raw_compressed_bytes: counter!("pumpkin_network_compression_bytes_total", "protocol" => protocol, "stage" => "before"),
            compressed_bytes: counter!("pumpkin_network_compression_bytes_total", "protocol" => protocol, "stage" => "after"),
            accepted: counter!("pumpkin_network_connections_accepted_total", "protocol" => protocol),
            connected: gauge!("pumpkin_network_connections", "protocol" => protocol),
            unexpected: counter!("pumpkin_network_unexpected_disconnects_total", "protocol" => protocol),
            invalid: counter!("pumpkin_network_invalid_packets_total", "protocol" => protocol),
            pressure: counter!("pumpkin_network_backpressure_events_total", "protocol" => protocol),
            auth: counter!("pumpkin_network_authentication_attempts_total", "protocol" => protocol),
            auth_failed: counter!("pumpkin_network_authentication_failures_total", "protocol" => protocol),
            queue_packets: gauge!("pumpkin_network_inbound_queue_packets", "protocol" => protocol),
            queue_bytes: gauge!("pumpkin_network_outbound_queue_bytes", "protocol" => protocol),
            dropped: counter!("pumpkin_network_samples_dropped_total", "protocol" => protocol),
            durations: Stage::ALL.map(
                |stage| histogram!(DURATION, "protocol" => protocol, "stage" => stage.label()),
            ),
            samples: ArrayQueue::new(CAPACITY),
        }
    }

    pub fn authentication(&self, failed: bool) {
        self.auth.increment(1);
        if failed {
            self.auth_failed.increment(1);
        }
    }

    pub fn accept(&self) -> Connection<'_> {
        self.accepted.increment(1);
        self.connected.increment(1.0);
        Connection(&self.connected)
    }

    pub fn timer(&self, stage: Stage) -> Option<Timer<'_>> {
        Timer::start(Some(self), stage)
    }

    fn collect(&self) {
        for _ in 0..self.samples.len() {
            if let Some((stage, duration)) = self.samples.pop() {
                self.durations[stage as usize].record(duration);
            }
        }
    }
}

pub struct Connection<'a>(&'a Gauge);

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        self.0.decrement(1.0);
    }
}

impl CodecObserver for NetworkProtocol {
    fn duration(&self, stage: Stage, duration: Duration) {
        if self.samples.push((stage, duration)).is_err() {
            self.dropped.increment(1);
        }
    }

    fn compression(&self, original: usize, compressed: usize) {
        self.raw_compressed_bytes.increment(original as u64);
        self.compressed_bytes.increment(compressed as u64);
    }

    fn received(&self, packets: usize, wire_bytes: u64) {
        self.in_packets.increment(packets as u64);
        self.in_bytes.increment(wire_bytes);
    }

    fn sent(&self, packets: usize, wire_bytes: usize) {
        self.out_packets.increment(packets as u64);
        self.out_bytes.increment(wire_bytes as u64);
    }
}

pub struct QueuedPacket {
    pub packet: pumpkin_protocol::RawPacket,
    pub queued_at: Option<std::time::Instant>,
}
