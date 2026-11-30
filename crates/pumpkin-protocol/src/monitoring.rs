use std::time::{Duration, Instant};

/// Network operations timed at the point where the work occurs.
#[derive(Clone, Copy)]
pub enum Stage {
    Login,
    Processing,
    InboundWait,
    OutboundWait,
    Encoding,
    Decoding,
    Compression,
    Decompression,
    Encryption,
    Decryption,
    Write,
}

impl Stage {
    pub const ALL: [Self; 11] = [
        Self::Login,
        Self::Processing,
        Self::InboundWait,
        Self::OutboundWait,
        Self::Encoding,
        Self::Decoding,
        Self::Compression,
        Self::Decompression,
        Self::Encryption,
        Self::Decryption,
        Self::Write,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Processing => "processing",
            Self::InboundWait => "inbound_queue_wait",
            Self::OutboundWait => "outbound_queue_wait",
            Self::Encoding => "encoding",
            Self::Decoding => "decoding",
            Self::Compression => "compression",
            Self::Decompression => "decompression",
            Self::Encryption => "encryption",
            Self::Decryption => "decryption",
            Self::Write => "socket_write",
        }
    }
}

/// Receives measurements from codecs without coupling the protocol crate to an exporter.
pub trait CodecObserver: Send + Sync {
    fn duration(&self, stage: Stage, duration: Duration);
    fn compression(&self, original: usize, compressed: usize);
    fn received(&self, packets: usize, wire_bytes: u64);
    fn sent(&self, packets: usize, wire_bytes: usize);
}

/// Measures one operation, including paths that return early.
pub struct Timer<'a> {
    observer: &'a dyn CodecObserver,
    stage: Stage,
    start: Instant,
}

impl<'a> Timer<'a> {
    #[must_use]
    #[expect(
        clippy::single_option_map,
        reason = "The optional observer is shared across codec entry points."
    )]
    pub fn start(observer: Option<&'a dyn CodecObserver>, stage: Stage) -> Option<Self> {
        observer.map(|observer| Self {
            observer,
            stage,
            start: Instant::now(),
        })
    }
}

impl Drop for Timer<'_> {
    fn drop(&mut self) {
        self.observer.duration(self.stage, self.start.elapsed());
    }
}
