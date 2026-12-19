use super::ChunkPos;
use crate::level::SyncChunk;
use crossbeam::channel::{Receiver, Sender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::sync::{Mutex, Weak};
use tokio::sync::oneshot;

#[expect(clippy::type_complexity)]
pub struct ChunkListener {
    closed: AtomicBool,
    single: Mutex<Vec<(ChunkPos, oneshot::Sender<Result<SyncChunk, String>>)>>,
    global: Mutex<Vec<Sender<(ChunkPos, Weak<crate::chunk::ChunkData>)>>>,
}

impl Default for ChunkListener {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkListener {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            closed: AtomicBool::new(false),
            single: Mutex::new(Vec::new()),
            global: Mutex::new(Vec::new()),
        }
    }

    pub fn add_single_chunk_listener(
        &self,
        pos: ChunkPos,
    ) -> oneshot::Receiver<Result<SyncChunk, String>> {
        self.listen_or_loaded(pos, || None)
    }

    pub(crate) fn listen_or_loaded(
        &self,
        pos: ChunkPos,
        loaded: impl FnOnce() -> Option<SyncChunk>,
    ) -> oneshot::Receiver<Result<SyncChunk, String>> {
        let (tx, rx) = oneshot::channel();
        let mut single = self
            .single
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.closed.load(Ordering::Acquire) {
            let _ = tx.send(Err("Level is shutting down".to_owned()));
        } else if let Some(chunk) = loaded() {
            // Publication may already have sent the only notification for
            // this chunk. The listener lock closes the gap before registration.
            let _ = tx.send(Ok(chunk));
        } else {
            single.push((pos, tx));
        }
        rx
    }

    pub fn fail_single_chunk_listeners(&self, pos: ChunkPos, error: &str) {
        let mut single = self
            .single
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut i = 0;
        let mut len = single.len();
        while i < len {
            if single[i].0 == pos {
                let (_, send) = single.remove(i);
                let _ = send.send(Err(error.to_owned()));
                len -= 1;
                continue;
            }
            i += 1;
        }
    }

    pub fn add_global_chunk_listener(&self) -> Receiver<(ChunkPos, Weak<crate::chunk::ChunkData>)> {
        let (tx, rx) = crossbeam::channel::unbounded();
        let mut global = self
            .global
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.closed.load(Ordering::Acquire) {
            global.push(tx);
        }
        rx
    }

    // Registration checks closed under the same locks that drain the senders.
    // Wake waiters outside the lock so a waker can register another request.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let pending = std::mem::take(
            &mut *self
                .single
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        self.global
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        for (_, reply) in pending {
            let _ = reply.send(Err("Level is shutting down".to_owned()));
        }
    }

    pub(super) fn has_pending_requests(&self) -> bool {
        !self
            .single
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    pub(super) fn cancel_blocked(&self, blocked: &super::HashSetType<ChunkPos>) {
        self.single
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(pos, _)| !blocked.contains(pos));
    }

    pub fn process_new_chunk(&self, pos: ChunkPos, chunk: &SyncChunk) {
        {
            let mut single = self
                .single
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut i = 0;
            let mut len = single.len();
            while i < len {
                if single[i].0 == pos {
                    let (_, send) = single.remove(i);
                    let _ = send.send(Ok(chunk.clone()));
                    // log::debug!("single listener {i} send {pos:?}");
                    len -= 1;
                    continue;
                }
                i += 1;
            }
        }
        {
            let weak = Arc::downgrade(chunk);
            let mut global = self
                .global
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut i = 0;
            let mut len = global.len();
            while i < len {
                if matches!(global[i].send((pos, weak.clone())), Ok(())) {
                    // log::debug!("global listener {i} send {pos:?}");
                } else {
                    // log::debug!("one global listener dropped");
                    global.remove(i);
                    len -= 1;
                    continue;
                }
                i += 1;
            }
        }
    }
}

#[test]
fn closing_rejects_outstanding_and_late_chunk_requests() {
    let listeners = ChunkListener::new();
    let pos = ChunkPos::new(0, 0);
    let mut pending = listeners.add_single_chunk_listener(pos);
    let global = listeners.add_global_chunk_listener();
    listeners.close();
    listeners.process_new_chunk(pos, &crate::chunk::ChunkData::empty_sync(0, 0));
    assert!(matches!(pending.try_recv(), Ok(Err(_))));
    assert!(matches!(
        listeners.add_single_chunk_listener(pos).try_recv(),
        Ok(Err(_))
    ));
    assert!(matches!(
        global.try_recv(),
        Err(crossbeam::channel::TryRecvError::Disconnected)
    ));
    assert!(!listeners.has_pending_requests());
}
