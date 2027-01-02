use super::{ChunkPos, HashMapType, HashSetType};
use crate::level::SyncChunk;
use crossbeam::channel::{Receiver, Sender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::sync::{Mutex, Weak};
use tokio::sync::oneshot;

struct ChunkRequest {
    holds_guest_admission: bool,
    reply: oneshot::Sender<Result<SyncChunk, String>>,
}

#[expect(clippy::type_complexity)]
pub struct ChunkListener {
    closed: AtomicBool,
    single: Mutex<HashMapType<ChunkPos, Vec<ChunkRequest>>>,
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
            single: Mutex::new(HashMapType::with_hasher(rustc_hash::FxBuildHasher)),
            global: Mutex::new(Vec::new()),
        }
    }

    pub fn add_single_chunk_listener(
        &self,
        pos: ChunkPos,
    ) -> oneshot::Receiver<Result<SyncChunk, String>> {
        self.listen_or_loaded(pos, false, || None)
    }

    pub(crate) fn listen_or_loaded(
        &self,
        pos: ChunkPos,
        holds_guest_admission: bool,
        loaded: impl FnOnce() -> Option<SyncChunk>,
    ) -> oneshot::Receiver<Result<SyncChunk, String>> {
        let (tx, rx) = oneshot::channel();
        let mut single = self.pending();
        if self.closed.load(Ordering::Acquire) {
            let _ = tx.send(Err("Level is shutting down".to_owned()));
        } else if let Some(chunk) = loaded() {
            // Publication may already have sent the only notification for
            // this chunk. The listener lock closes the gap before registration.
            let _ = tx.send(Ok(chunk));
        } else {
            single.entry(pos).or_default().push(ChunkRequest {
                holds_guest_admission,
                reply: tx,
            });
        }
        rx
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashMapType<ChunkPos, Vec<ChunkRequest>>> {
        self.single
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn fail_single_chunk_listeners(&self, pos: ChunkPos, error: &str) {
        let waiting = self.pending().remove(&pos).unwrap_or_default();
        for request in waiting {
            let _ = request.reply.send(Err(error.to_owned()));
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
        let pending = std::mem::take(&mut *self.pending());
        self.global
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        for request in pending.into_values().flatten() {
            let _ = request.reply.send(Err("Level is shutting down".to_owned()));
        }
    }

    pub(super) fn cancel_guest_requests(&self, mut needs_generation: impl FnMut(ChunkPos) -> bool) {
        // Walk each position's dependencies once, outside the pending request lock.
        let mut guests: HashSetType<_> = self
            .pending()
            .iter()
            .filter_map(|(&pos, waiting)| {
                waiting
                    .iter()
                    .any(|request| request.holds_guest_admission && !request.reply.is_closed())
                    .then_some(pos)
            })
            .collect();
        guests.retain(|&pos| needs_generation(pos));
        self.cancel_where(|pos, request| request.holds_guest_admission && guests.contains(&pos));
    }

    pub(super) fn has_pending_requests(&self) -> bool {
        self.cancel_where(|_, _| false)
    }

    pub(super) fn cancel_blocked(&self, blocked: &HashSetType<ChunkPos>) {
        self.cancel_where(|pos, _| blocked.contains(&pos));
    }

    fn cancel_where(&self, cancel: impl Fn(ChunkPos, &ChunkRequest) -> bool) -> bool {
        // Dropping a sender under the lock could wake a task that tries to register again.
        let mut cancelled = Vec::new();
        let mut pending = self.pending();
        pending.retain(|&pos, waiting| {
            cancelled.extend(waiting.extract_if(.., |request| {
                request.reply.is_closed() || cancel(pos, request)
            }));
            !waiting.is_empty()
        });
        let remaining = !pending.is_empty();
        drop(pending);
        drop(cancelled);
        remaining
    }

    pub fn process_new_chunk(&self, pos: ChunkPos, chunk: &SyncChunk) {
        let waiting = self.pending().remove(&pos).unwrap_or_default();
        for request in waiting {
            let _ = request.reply.send(Ok(chunk.clone()));
        }
        let mut global = self
            .global
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !global.is_empty() {
            let weak = Arc::downgrade(chunk);
            global.retain(|listener| listener.send((pos, weak.clone())).is_ok());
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

#[test]
fn chunk_waiters_can_register_again_when_they_wake() {
    use std::task::{Context, Wake, Waker};
    struct Check(Arc<ChunkListener>, AtomicBool);
    impl Wake for Check {
        fn wake(self: Arc<Self>) {
            self.1
                .store(self.0.single.try_lock().is_ok(), Ordering::Release);
        }
    }
    let pos = ChunkPos::new(1, 2);
    for action in 0..4 {
        let listener = Arc::new(ChunkListener::new());
        let probe = Arc::new(Check(listener.clone(), AtomicBool::new(false)));
        let waker = Waker::from(probe.clone());
        let mut waiting = std::pin::pin!(listener.listen_or_loaded(pos, true, || None));
        assert!(
            waiting
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        match action {
            0 => listener.process_new_chunk(pos, &crate::chunk::ChunkData::empty_sync(1, 2)),
            1 => listener.fail_single_chunk_listeners(pos, "Unavailable"),
            2 => listener.cancel_guest_requests(|_| true),
            _ => listener.cancel_blocked(&std::iter::once(pos).collect()),
        }
        assert!(probe.1.load(Ordering::Acquire), "action {action}");
        assert!(!listener.has_pending_requests());
    }
}

#[test]
fn guest_waiters_share_the_dependency_check_for_their_chunk() {
    let listener = ChunkListener::new();
    let pos = ChunkPos::new(2, 3);
    let other = ChunkPos::new(3, 3);
    let mut guests: Vec<_> = (0..500)
        .map(|_| listener.listen_or_loaded(pos, true, || None))
        .collect();
    let mut regular = listener.add_single_chunk_listener(pos);
    let mut adjacent = listener.add_single_chunk_listener(other);
    let mut checks = 0;
    listener.cancel_guest_requests(|p| {
        assert_eq!(p, pos);
        checks += 1;
        true
    });
    assert_eq!(checks, 1);
    assert!(
        guests
            .iter_mut()
            .all(|rx| matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed)))
    );
    let data = crate::chunk::ChunkData::empty_sync(2, 3);
    listener.process_new_chunk(pos, &data);
    assert!(Arc::ptr_eq(&regular.try_recv().unwrap().unwrap(), &data));
    assert!(matches!(
        adjacent.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    drop(adjacent);
    assert!(!listener.has_pending_requests());
}
