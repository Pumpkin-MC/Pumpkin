//! Connections can share compressed chunks. Each writer encrypts them in send order.

use bytes::Bytes;
use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use pumpkin_protocol::{CompressionLevel, java::packet_encoder::TCPNetworkEncoder};
use std::sync::OnceLock;
use tokio::sync::{OnceCell, Semaphore, SemaphorePermit};

pub(super) async fn slot() -> Result<SemaphorePermit<'static>, String> {
    static LIMIT: OnceLock<Semaphore> = OnceLock::new();
    // Limit concurrent compression so a burst of writes leaves CPU time for ticks and generation.
    LIMIT
        .get_or_init(|| {
            let cpus = std::thread::available_parallelism().map_or(1, usize::from);
            Semaphore::new(cpus.div_ceil(2).min(16))
        })
        .acquire()
        .await
        .map_err(|err| err.to_string())
}

struct ChunkCompression {
    source: Bytes,
    level: CompressionLevel,
    frame: Shared<BoxFuture<'static, Result<Bytes, String>>>,
}

#[derive(Default)]
pub(in crate::net) struct ChunkFrame(OnceCell<ChunkCompression>);

impl ChunkFrame {
    pub(super) async fn prepare(
        &self,
        data: &Bytes,
        level: CompressionLevel,
    ) -> Result<Option<Bytes>, String> {
        let prepared = self
            .0
            .get_or_try_init(|| async {
                let permit = slot().await?;
                let payload = data.clone();
                // The compression job must outlive the first client if it disconnects.
                let job = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let mut encoder = TCPNetworkEncoder::new(tokio::io::sink());
                    encoder.set_compression((0, level));
                    let mut bytes = Vec::new();
                    encoder
                        .frame_packet(&payload, &mut bytes)
                        .map(|()| Bytes::from(bytes))
                });
                let frame = async move {
                    job.await
                        .map_err(|err| err.to_string())?
                        .map_err(|err| err.to_string())
                }
                .boxed()
                .shared();
                Ok::<_, String>(ChunkCompression {
                    source: data.clone(),
                    level,
                    frame,
                })
            })
            .await?;
        if prepared.level != level || !std::ptr::eq(prepared.source.as_ref(), data.as_ref()) {
            return Ok(None);
        }
        prepared.frame.clone().await.map(Some)
    }
}
