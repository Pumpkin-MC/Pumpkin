use metrics::{Counter, Gauge, counter, describe_counter, describe_gauge, gauge};
use std::{
    os::fd::{AsFd, AsRawFd, OwnedFd},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU32, Ordering},
    },
};

const MAX_TRACKED_SOCKETS: usize = 4096;

pub struct Probe {
    socket: OwnedFd,
    last_retransmits: AtomicU32,
}

pub struct TcpMetrics {
    sockets: Mutex<Vec<Weak<Probe>>>,
    retransmits: Counter,
    send: Gauge,
    receive: Gauge,
}

impl TcpMetrics {
    pub(super) fn register() -> Self {
        describe_counter!(
            "pumpkin_network_tcp_retransmissions_total",
            "TCP retransmissions sampled from Java sockets on Linux."
        );
        describe_gauge!(
            "pumpkin_network_tcp_buffer_utilization_ratio",
            "Queued TCP payload bytes divided by kernel-reported buffer capacity, across sampled Java sockets."
        );
        Self {
            sockets: Mutex::new(Vec::new()),
            retransmits: counter!("pumpkin_network_tcp_retransmissions_total"),
            send: gauge!("pumpkin_network_tcp_buffer_utilization_ratio", "direction" => "outgoing"),
            receive: gauge!("pumpkin_network_tcp_buffer_utilization_ratio", "direction" => "incoming"),
        }
    }

    pub fn track(&self, stream: &tokio::net::TcpStream) -> Option<Arc<Probe>> {
        let mut sockets = self
            .sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sockets.retain(|socket| socket.strong_count() > 0);
        if sockets.len() >= MAX_TRACKED_SOCKETS {
            return None;
        }
        let probe = Arc::new(Probe {
            socket: stream.as_fd().try_clone_to_owned().ok()?,
            last_retransmits: AtomicU32::new(0),
        });
        sockets.push(Arc::downgrade(&probe));
        Some(probe)
    }

    pub(super) fn sample(&self) {
        let sockets: Vec<_> = self
            .sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        let mut send = (0u64, 0u64);
        let mut receive = (0u64, 0u64);
        for probe in sockets {
            let fd = probe.socket.as_raw_fd();
            // SAFETY: tcp_info is a C integer-only struct and all zero bytes are valid.
            let info: libc::tcp_info = unsafe { std::mem::zeroed() };
            if let Some(info) = socket_option(fd, libc::IPPROTO_TCP, libc::TCP_INFO, info) {
                let previous = probe
                    .last_retransmits
                    .swap(info.tcpi_total_retrans, Ordering::Relaxed);
                self.retransmits
                    .increment(u64::from(info.tcpi_total_retrans.wrapping_sub(previous)));
            }
            for (totals, request, option) in [
                (&mut send, libc::TIOCOUTQ, libc::SO_SNDBUF),
                (&mut receive, libc::FIONREAD, libc::SO_RCVBUF),
            ] {
                let mut queued = 0i32;
                // SAFETY: The probe owns the fd, and these ioctl requests write a C integer.
                let result = unsafe { libc::ioctl(fd, request, &raw mut queued) };
                if result == 0
                    && let Some(capacity) = socket_option(fd, libc::SOL_SOCKET, option, 0i32)
                    && capacity > 0
                    && queued >= 0
                {
                    totals.0 += queued as u64;
                    totals.1 += capacity as u64;
                }
            }
        }
        self.send.set(send.0 as f64 / send.1.max(1) as f64);
        self.receive.set(receive.0 as f64 / receive.1.max(1) as f64);
    }
}

// Callers supply the initialized C value corresponding to the given socket option.
fn socket_option<T>(
    fd: libc::c_int,
    level: libc::c_int,
    option: libc::c_int,
    mut value: T,
) -> Option<T> {
    let mut length = size_of::<T>() as libc::socklen_t;
    // SAFETY: The caller owns the fd and provides writable storage of the correct type and size.
    let result =
        unsafe { libc::getsockopt(fd, level, option, (&raw mut value).cast(), &raw mut length) };
    (result == 0).then_some(value)
}
