//! Coordinates access to chunks, entities and players that tick together.
//!
//! The world groups nearby chunks into regions and assigns each a [`RegionOwner`].
//! Most gameplay needs just one owner. An interaction that crosses a boundary,
//! such as moving a player between regions, can reserve both regions for the
//! duration of the operation. Other regions remain free to tick.
//!
//! # Operations and callbacks
//!
//! A reservation gives an operation and its callbacks exclusive use of a region.
//! If a plugin inspects the block that triggered an event, its callback can
//! reuse the caller's reservation through [`RegionContext`]. Acquiring a second
//! reservation would leave the plugin waiting for its own caller to finish.
//!
//! A reservation can last across an await. A borrow of the owner's state lasts
//! only for a synchronous step. This lets a plugin inspect or change the region
//! while its caller is suspended. When the caller resumes, it must account for
//! changes made by the callback.
//!
//! # Changes to the region map
//!
//! The world can replace a region after a merge or split. A [`RegionRoute`]
//! identifies the assignment a caller observed. The owner checks that assignment
//! before granting access. Even when the assignment stays the same, another
//! step can change the state. A caller applying a result can supply the
//! revision it started from to detect an intervening step.

use std::{
    cell::RefCell,
    collections::HashSet,
    future::{Future, poll_fn},
    marker::PhantomData,
    num::NonZeroUsize,
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    task::{Context, Poll, ready},
};

use futures::{
    FutureExt,
    channel::oneshot,
    future::Shared,
    lock::{Mutex as AsyncMutex, OwnedMutexGuard},
    task::{ArcWake, waker_ref},
};

use crate::{
    CpuExecutor, ExecutionDomain, GlobalScheduler, RegionDomainId, SchedulerConfig, SchedulerError,
    SchedulerService, SchedulerSnapshot, SchedulerState, TaskContext, TaskExecutor, TaskHandle,
    TaskRequest,
};

mod dependency;
mod transfer;
use dependency::RegionDependency;

const MAXIMUM_REGION_DEPTH: u8 = 64;

/// Identifies one assignment of a region to an owner.
///
/// Keep the route with any work prepared for that assignment. If the world
/// merges or splits the region, look up the affected positions again before
/// retrying the work.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RegionRoute {
    pub id: RegionDomainId,
    pub generation: u64,
}

/// Identifies the owner and revision of one synchronous state change.
///
/// The token borrows the owner for the duration of the step. A caller can
/// save the revision to check a later result, but cannot send the token to
/// a worker or keep it across an await.
pub struct RegionOwnerToken<'a> {
    owner: &'a (),
    route: RegionRoute,
    revision: u64,
    scope: PhantomData<&'a mut ()>,
    local: PhantomData<Rc<()>>,
}

impl RegionOwnerToken<'_> {
    #[must_use]
    pub const fn route(&self) -> RegionRoute {
        self.route
    }
    /// The revision the owner records if this step returns normally.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }
}

struct RegionState<S> {
    state: Option<S>,
    revision: u64,
    active: bool,
    session: Option<Weak<RegionReservation>>,
    local_context: Option<RegionContext>,
    stopped: Option<oneshot::Sender<()>>,
    invocations: usize,
    idle_waiters: Vec<oneshot::Sender<()>>,
}

/// Keeps a callback counted as running until it finishes accessing the region's state.
pub struct RegionInvocation<S> {
    state: Arc<Mutex<RegionState<S>>>,
    _reservation: Arc<RegionReservation>,
}

trait ReservationState: Send + Sync {
    fn release(&self);
    fn retain_invocation(&self, reservation: &Arc<RegionReservation>)
    -> Result<(), SchedulerError>;
    fn release_invocation(&self);
}

impl<S: Send> ReservationState for Mutex<RegionState<S>> {
    fn release(&self) {
        self.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session = None;
    }
    fn retain_invocation(
        &self,
        reservation: &Arc<RegionReservation>,
    ) -> Result<(), SchedulerError> {
        let mut state = self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.active {
            return Err(SchedulerError::Stopped);
        }
        if state
            .session
            .as_ref()
            .is_none_or(|session| session.as_ptr() != Arc::as_ptr(reservation))
        {
            return Err(SchedulerError::InactiveRegionContext);
        }
        state.invocations += 1;
        Ok(())
    }

    fn release_invocation(&self) {
        let mut state = self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if std::thread::panicking() {
            state.invalidate();
        }
        state.invocations -= 1;
        let waiters = if state.invocations == 0 {
            std::mem::take(&mut state.idle_waiters)
        } else {
            Vec::new()
        };
        drop(state);
        for waiter in waiters {
            let _ = waiter.send(());
        }
    }
}

#[derive(Default)]
struct OperationStatus {
    running: AtomicBool,
    completed: AtomicU64,
}

struct RegionReservation {
    status: Arc<OperationStatus>,
    state: Arc<dyn ReservationState>,
    _permit: OwnedMutexGuard<()>,
}

impl Drop for RegionReservation {
    fn drop(&mut self) {
        // Invalidate old callback contexts before allowing the next operation to start.
        self.status.completed.fetch_add(1, Ordering::Release);
        self.state.release();
        // The permit still excludes the next operation until this drop returns.
        self.status.running.store(false, Ordering::Release);
    }
}

impl<S> Drop for RegionInvocation<S> {
    fn drop(&mut self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if std::thread::panicking() {
            state.invalidate();
        }
        state.invocations -= 1;
        let signals = if state.invocations == 0 {
            std::mem::take(&mut state.idle_waiters)
        } else {
            Vec::new()
        };
        drop(state);
        for signal in signals {
            let _ = signal.send(());
        }
    }
}

/// Keeps the regions used by a callback reserved until the guard is dropped.
///
/// Move the guard returned by [`RegionContext::retain`] into a worker job
/// that may outlive the task waiting for it. The guard also keeps shutdown
/// waiting for the job to finish.
#[must_use]
pub struct RegionInvocationGuard {
    reservation: Arc<RegionReservation>,
    inherited: Vec<Arc<RegionReservation>>,
}

impl RegionInvocationGuard {
    fn retain_peer(&mut self, context: &RegionContext) -> Result<(), SchedulerError> {
        if let Some(reservation) = context.inner.session.upgrade() {
            reservation.state.retain_invocation(&reservation)?;
            self.inherited.push(reservation);
        }
        Ok(())
    }
}

impl Drop for RegionInvocationGuard {
    fn drop(&mut self) {
        self.reservation.state.release_invocation();
        for reservation in &self.inherited {
            reservation.state.release_invocation();
        }
    }
}

/// Identifies the region operation a callback belongs to.
///
/// [`RegionOwner::run`] supplies a context and makes it available through
/// [`current`](Self::current) each time it polls the operation. A nested
/// callback can use [`RegionOwner::step_in`] to borrow the state for a short
/// update without trying to reserve the region a second time.
///
/// The context can follow the operation to another worker. A clone holds no
/// borrow of the state and expires when the reservation ends. If a worker can
/// outlive the caller, use [`retain`](Self::retain) before handing it the job.
#[derive(Clone, Debug)]
pub struct RegionContext {
    inner: Arc<RegionContextInner>,
}

#[derive(Clone, Debug)]
struct RegionContextInner {
    owner: Weak<()>,
    session: Weak<RegionReservation>,
    route: RegionRoute,
    task: Option<TaskContext>,
    parent: Option<RegionContext>,
    owners: Vec<RegionContext>,
    execution: Arc<AsyncMutex<()>>,
    depth: u8,
}

thread_local! {
    static REGION_CONTEXT: RefCell<Option<RegionContext>> = const { RefCell::new(None) };
    static EXECUTION_STEPS: RefCell<Vec<ExecutionStep>> = const { RefCell::new(Vec::new()) };
}

struct ExecutionStep {
    execution: Arc<AsyncMutex<()>>,
    permit: OwnedMutexGuard<()>,
}

/// A synchronous caller can wait for the same lock as an async callback.
/// Only allocate a wakeup channel if another worker holds the lock.
fn lock_execution(execution: &Arc<AsyncMutex<()>>) -> OwnedMutexGuard<()> {
    struct Waiter(mpsc::SyncSender<()>);

    impl ArcWake for Waiter {
        fn wake_by_ref(waiter: &Arc<Self>) {
            let _ = waiter.0.try_send(());
        }
    }

    if let Some(permit) = execution.try_lock_owned() {
        return permit;
    }
    let (send, receive) = mpsc::sync_channel(1);
    let waiter = Arc::new(Waiter(send));
    let waker = waker_ref(&waiter);
    let mut cx = Context::from_waker(&waker);
    let mut lock = execution.clone().lock_owned();
    loop {
        if let Poll::Ready(permit) = lock.poll_unpin(&mut cx) {
            return permit;
        }
        let _ = receive.recv();
    }
}

struct ExecutionGuard;

impl Drop for ExecutionGuard {
    fn drop(&mut self) {
        EXECUTION_STEPS.with(|steps| steps.borrow_mut().pop());
    }
}

/// Restores the suspended step at its original depth after a nested callback.
struct ResumeExecution {
    execution: Arc<AsyncMutex<()>>,
    stack_index: usize,
}

impl Drop for ResumeExecution {
    fn drop(&mut self) {
        let step = ExecutionStep {
            execution: self.execution.clone(),
            permit: lock_execution(&self.execution),
        };
        EXECUTION_STEPS.with(|steps| steps.borrow_mut().insert(self.stack_index, step));
    }
}

struct ContextGuard(Option<RegionContext>);

impl Drop for ContextGuard {
    fn drop(&mut self) {
        REGION_CONTEXT.with(|context| {
            context.replace(self.0.take());
        });
    }
}

impl RegionContext {
    #[must_use]
    pub fn route(&self) -> RegionRoute {
        self.inner.route
    }

    #[must_use]
    pub fn current() -> Option<Self> {
        REGION_CONTEXT.with(|context| context.borrow().clone())
    }

    fn for_owner(&self, identity: &Arc<()>) -> Option<&Self> {
        let target = Arc::as_ptr(identity);
        let mut context = Some(self);
        while let Some(current) = context {
            if current.inner.owner.as_ptr() == target {
                return Some(current);
            }
            let peer = current
                .inner
                .owners
                .iter()
                .find(|owner| owner.inner.owner.as_ptr() == target);
            if let Some(owner) = peer {
                return Some(owner);
            }
            context = current.inner.parent.as_ref();
        }
        None
    }

    /// Keeps this region and the regions held by callers and group members
    /// reserved until the returned guard is dropped.
    pub fn retain(&self) -> Result<RegionInvocationGuard, SchedulerError> {
        let reservation = self
            .inner
            .session
            .upgrade()
            .ok_or(SchedulerError::InactiveRegionContext)?;
        reservation.state.retain_invocation(&reservation)?;
        let mut guard = RegionInvocationGuard {
            reservation,
            inherited: Vec::with_capacity(self.inner.owners.len()),
        };
        if self.inner.parent.is_none() {
            // Group acquisition already rejected duplicate owners. Only a nested
            // callback can reach the same reservation through several contexts.
            for peer in &self.inner.owners {
                guard.retain_peer(peer)?;
            }
            return Ok(guard);
        }
        let mut contexts = vec![self];
        let mut seen = HashSet::new();
        let mut held = HashSet::from([self.inner.session.as_ptr()]);
        while let Some(context) = contexts.pop() {
            if !seen.insert(Arc::as_ptr(&context.inner)) {
                continue;
            }
            contexts.extend(context.inner.owners.iter());
            if let Some(parent) = context.inner.parent.as_ref() {
                contexts.push(parent);
            }
            if held.insert(context.inner.session.as_ptr()) {
                guard.retain_peer(context)?;
            }
        }
        Ok(guard)
    }

    fn group(operations: &[RegionOperation]) -> Result<Self, SchedulerError> {
        let (first, rest) = operations
            .split_first()
            .ok_or(SchedulerError::EmptyRegionGroup)?;
        let mut context = first.context.clone();
        if !rest.is_empty() {
            Arc::make_mut(&mut context.inner).owners = rest
                .iter()
                .map(|operation| operation.context.clone())
                .collect();
        }
        Ok(context)
    }

    /// Makes a region already reserved by this operation current for `work`.
    ///
    /// For example, a transfer can select the destination while adding the
    /// entity, then return to the source. The previous context is restored
    /// when the call returns. A route outside the group and its callers
    /// returns [`SchedulerError::RegionNotOwned`].
    pub fn with_region<R>(
        &self,
        route: RegionRoute,
        work: impl FnOnce() -> R,
    ) -> Result<R, SchedulerError> {
        let mut current = Some(self);
        while let Some(context) = current {
            let selected = std::iter::once(context)
                .chain(context.inner.owners.iter())
                .filter(|owner| owner.route() == route)
                .find_map(|owner| {
                    owner
                        .inner
                        .session
                        .upgrade()
                        .map(|session| (owner, session))
                });
            if let Some((selected, _session)) = selected {
                let mut selected = selected.clone();
                if !Arc::ptr_eq(&selected.inner, &self.inner) {
                    selected.set_parent(Some(self.clone()))?;
                }
                return Ok(selected.with(work));
            }
            current = context.inner.parent.as_ref();
        }
        Err(SchedulerError::RegionNotOwned { region: route.id })
    }

    /// Checks whether this operation or one of its callers holds the route.
    ///
    /// A positive result is only a snapshot. The owner validates the context
    /// again when the caller borrows state.
    #[must_use]
    pub fn contains_route(&self, route: RegionRoute) -> bool {
        let mut current = Some(self);
        while let Some(context) = current {
            if context.route() == route && context.inner.session.strong_count() != 0 {
                return true;
            }
            if context
                .inner
                .owners
                .iter()
                .any(|owner| owner.route() == route && owner.inner.session.strong_count() != 0)
            {
                return true;
            }
            current = context.inner.parent.as_ref();
        }
        false
    }

    fn set_parent(&mut self, parent: Option<Self>) -> Result<(), SchedulerError> {
        if let Some(parent) = parent {
            if parent.inner.session.strong_count() == 0 {
                return Err(SchedulerError::InactiveRegionContext);
            }
            let inner = Arc::make_mut(&mut self.inner);
            inner.depth = parent
                .inner
                .depth
                .checked_add(1)
                .filter(|depth| *depth <= MAXIMUM_REGION_DEPTH)
                .ok_or(SchedulerError::RegionReentryLimit)?;
            inner.execution = parent.inner.execution.clone();
            inner.parent = Some(parent);
        }
        Ok(())
    }

    /// Carries the operation identity through one synchronous call on this worker.
    pub fn with<R>(&self, operation: impl FnOnce() -> R) -> R {
        Self::with_optional(Some(self.clone()), operation)
    }

    /// Runs a synchronous step in turn with other callbacks of this operation.
    ///
    /// Callbacks on different workers may share a reservation. This method
    /// serializes their access to live objects stored outside the owner.
    /// A nested call on the same worker can continue the current step.
    pub fn execute<R>(&self, operation: impl FnOnce() -> R) -> R {
        if self.is_executing() {
            return self.with(operation);
        }
        self.execute_with(lock_execution(&self.inner.execution), operation)
    }

    fn is_executing(&self) -> bool {
        EXECUTION_STEPS.with(|steps| {
            steps
                .borrow()
                .iter()
                .any(|step| Arc::ptr_eq(&step.execution, &self.inner.execution))
        })
    }

    fn execute_with<R>(&self, permit: OwnedMutexGuard<()>, operation: impl FnOnce() -> R) -> R {
        let step = ExecutionStep {
            execution: self.inner.execution.clone(),
            permit,
        };
        EXECUTION_STEPS.with(|steps| steps.borrow_mut().push(step));
        let _guard = ExecutionGuard;
        self.with(operation)
    }

    /// Lets a plugin call back into the current operation while its caller waits.
    ///
    /// Release any state borrows before calling this method. The region stays
    /// reserved, but another callback can run a step until the caller resumes.
    pub fn suspend_execution<R>(callback: impl FnOnce() -> R) -> R {
        let Some((index, step)) = EXECUTION_STEPS.with(|steps| {
            let mut steps = steps.borrow_mut();
            let context = Self::current()?;
            let index = steps
                .iter()
                .rposition(|step| Arc::ptr_eq(&step.execution, &context.inner.execution))?;
            Some((index, steps.remove(index)))
        }) else {
            return callback();
        };
        drop(step.permit);
        let _resume = ResumeExecution {
            execution: step.execution,
            stack_index: index,
        };
        callback()
    }

    /// Installs the supplied context for one call and restores the previous one.
    ///
    /// Pass `None` when a worker starts an unrelated job so that it cannot
    /// inherit access to the caller's regions.
    pub fn with_optional<R>(context: Option<Self>, operation: impl FnOnce() -> R) -> R {
        if context.is_none() && REGION_CONTEXT.with(|current| current.borrow().is_none()) {
            return operation();
        }
        let _guard = ContextGuard(REGION_CONTEXT.with(|current| current.replace(context)));
        operation()
    }

    /// Runs a future with this context installed for each poll.
    ///
    /// While the future is pending, other callbacks in the operation can run
    /// on the same reservation. The context alone does not keep it alive.
    pub async fn scope<F: Future>(self, future: F) -> F::Output {
        Self::scope_optional(Some(self), future).await
    }

    /// Applies the invocation context for one poll at a time. A suspended callback
    /// keeps its region reserved but lets other callbacks in the operation run.
    // ASYNC: Yield the worker while another callback is using the region.
    pub async fn scope_optional<F: Future>(context: Option<Self>, future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let mut waiting = None;
        poll_fn(move |cx| {
            let Some(context) = &context else {
                return Self::with_optional(None, || future.as_mut().poll(cx));
            };
            if context.is_executing() {
                waiting = None;
                return context.with(|| future.as_mut().poll(cx));
            }
            let lock = waiting.get_or_insert_with(|| context.inner.execution.clone().lock_owned());
            let permit = ready!(lock.poll_unpin(cx));
            waiting = None;
            context.execute_with(permit, || future.as_mut().poll(cx))
        })
        .await
    }
}

/// Reserves one region for a sequence of state changes.
///
/// Obtain a session with [`RegionOwner::begin`]. Each [`step`](Self::step)
/// borrows the state and releases it before returning. Between steps the
/// caller can await a result while holding the session. A callback that uses
/// the same reservation may change the state during that wait.
///
/// Dropping the session releases the region once any retained callbacks
/// have finished. Use [`retire`](Self::retire) to take the state out of service.
pub struct RegionSession<S> {
    owner: RegionOwner<S>,
    reservation: Arc<RegionReservation>,
    context: RegionContext,
}

impl<S: Send + 'static> RegionSession<S> {
    #[must_use]
    pub fn context(&self) -> RegionContext {
        self.context.clone()
    }

    /// Borrows the state for one synchronous update.
    ///
    /// Pass the previous token's revision to reject a result if another step
    /// ran in the meantime. A mismatch leaves the state unchanged and skips
    /// the closure.
    pub fn step<R>(
        &self,
        expected_revision: Option<u64>,
        operation: impl for<'a> FnOnce(&'a mut S, RegionOwnerToken<'a>) -> R,
    ) -> Result<R, SchedulerError> {
        self.owner
            .step_in(&self.context, expected_revision, operation)
    }

    /// Takes the state and prevents further access through this owner.
    ///
    /// Returns [`SchedulerError::RegionBusy`] if a callback still holds a
    /// reference to the reservation. This consumes the session even on failure.
    pub fn retire(self) -> Result<S, SchedulerError> {
        let mut owner = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !owner.active {
            return Err(SchedulerError::Stopped);
        }
        if Arc::strong_count(&self.reservation) != 1 {
            return Err(SchedulerError::RegionBusy {
                region: self.owner.route.id,
            });
        }
        owner.invalidate();
        let state = owner.state.take().ok_or(SchedulerError::Stopped)?;
        drop(owner);
        Ok(state)
    }
}

/// Keeps a reservation alive while an operation or a nested callback uses it.
struct RegionOperation {
    context: RegionContext,
    reservation: Arc<RegionReservation>,
    dependency: Option<RegionDependency>,
}

struct ByteBudget {
    waiting: usize,
    used: usize,
    maximum: usize,
}

struct BytePermit {
    waiting: bool,
    budget: Arc<Mutex<ByteBudget>>,
    bytes: usize,
}

impl Drop for BytePermit {
    fn drop(&mut self) {
        let mut budget = self
            .budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budget.used -= self.bytes;
        if self.waiting {
            budget.waiting -= 1;
        }
    }
}

/// Reserves a region for one operation and its callbacks at a time.
///
/// The world looks up the owner for the chunk or entity an operation will
/// access. Clones share the same state and reservation. If an operation
/// needs several regions, pass their owners to [`run_group`](Self::run_group)
/// before making any changes.
///
/// # Choosing an operation
///
/// For a single synchronous change to `S`, use [`step`](Self::step). For a
/// tick that can move on when a region is busy, use [`try_run`](Self::try_run).
/// To wait for the region, use [`run`](Self::run) for an asynchronous operation
/// or [`run_on`](Self::run_on) for a synchronous job on a CPU worker.
///
/// # Calling back into a region
///
/// An operation can raise a plugin event and wait for a response. Finish
/// the current state borrow before raising the event. The callback can then
/// pass the operation's [`RegionContext`] to [`step_in`](Self::step_in).
/// If the response depends on the previous state, pass the earlier revision
/// when applying it so a callback's changes cannot go unnoticed.
pub struct RegionOwner<S> {
    status: Arc<OperationStatus>,
    route: RegionRoute,
    state: Arc<Mutex<RegionState<S>>>,
    identity: Arc<()>,
    operation_lock: Arc<AsyncMutex<()>>,
    stopped: Shared<oneshot::Receiver<()>>,
}

impl<S> Clone for RegionOwner<S> {
    fn clone(&self) -> Self {
        Self {
            status: self.status.clone(),
            route: self.route,
            state: self.state.clone(),
            identity: self.identity.clone(),
            operation_lock: self.operation_lock.clone(),
            stopped: self.stopped.clone(),
        }
    }
}

impl<S> RegionState<S> {
    fn invalidate(&mut self) {
        self.active = false;
        if let Some(stopped) = self.stopped.take() {
            let _ = stopped.send(());
        }
    }

    fn prepare_step(
        &self,
        route: RegionRoute,
        context: Option<&RegionContext>,
        expected_revision: Option<u64>,
    ) -> Result<u64, SchedulerError> {
        if !self.active {
            return Err(SchedulerError::Stopped);
        }
        match (context, &self.session) {
            (Some(context), Some(session))
                if session.strong_count() != 0 && Weak::ptr_eq(&context.inner.session, session) => {
            }
            (Some(_), _) => return Err(SchedulerError::InactiveRegionContext),
            (None, Some(_)) => return Err(SchedulerError::RegionBusy { region: route.id }),
            (None, None) => {}
        }
        if let Some(expected) = expected_revision
            && expected != self.revision
        {
            return Err(SchedulerError::StaleRegionRevision {
                expected,
                actual: self.revision,
            });
        }
        self.revision
            .checked_add(1)
            .ok_or(SchedulerError::RegionRevisionExhausted)
    }
}

impl<S: Send + 'static> RegionOwner<S> {
    #[must_use]
    pub fn new(route: RegionRoute, state: S) -> Self {
        let (stop, stopped) = oneshot::channel();
        Self {
            status: Arc::default(),
            route,
            state: Arc::new(Mutex::new(RegionState {
                state: Some(state),
                revision: 0,
                active: true,
                session: None,
                local_context: None,
                stopped: Some(stop),
                invocations: 0,
                idle_waiters: Vec::new(),
            })),
            identity: Arc::new(()),
            operation_lock: Arc::new(AsyncMutex::new(())),
            stopped: stopped.shared(),
        }
    }

    #[must_use]
    pub const fn route(&self) -> RegionRoute {
        self.route
    }

    #[must_use]
    pub const fn domain(&self) -> ExecutionDomain {
        ExecutionDomain::Region(self.route.id)
    }

    /// Counts completed root reservations, including their retained callbacks.
    ///
    /// Unlike the state revision, this also changes when an operation mutates live objects
    /// outside `S`. Tick plans use it to detect work that ran while they waited for a region.
    #[must_use]
    /// Counts reservations released after the last callback finishes.
    ///
    /// An operation can change an entity without borrowing `S`. The tick
    /// scheduler uses this count to distinguish a single long operation from
    /// several short ones when a region is busy on two successive checks.
    pub fn completed_operations(&self) -> u64 {
        self.status.completed.load(Ordering::Acquire)
    }

    /// Reports an active reservation, including callbacks that outlive their caller.
    /// Region clocks can check this without taking a lock on every idle region.
    /// Gameplay still has to reserve the region before accessing its state.
    #[must_use]
    pub fn has_active_operation(&self) -> bool {
        self.status.running.load(Ordering::Acquire)
    }

    /// Checks whether the permit is held, including while a reservation starts or ends.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.operation_lock.try_lock().is_none()
    }

    /// Waits for the current operation to finish without starting a new one.
    /// Another caller can reserve the region as soon as this returns.
    pub async fn wait_until_idle(&self) {
        drop(self.operation_lock.lock().await);
    }

    #[must_use]
    pub fn is_active(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
    }

    /// Rejects new access and wakes callers waiting to start an operation.
    ///
    /// A synchronous callback may already be using the region. Call
    /// [`join`](Self::join) before replacing objects it can still access.
    pub fn stop(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.invalidate();
    }

    /// Waits for the last registered synchronous invocation to finish.
    ///
    /// Stop the owner first to prevent new invocations. To wait for a whole
    /// reservation, including time spent awaiting a result, use
    /// [`wait_until_idle`](Self::wait_until_idle).
    pub async fn join(&self) {
        let idle = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.invocations == 0 {
                return;
            }
            let (signal, idle) = oneshot::channel();
            state.idle_waiters.push(signal);
            idle
        };
        let _ = idle.await;
    }

    /// Runs synchronous gameplay under an existing reservation, without borrowing `S`.
    /// Retirement can revoke access immediately and then await `join` before replacing the owner.
    pub fn invoke<R>(
        &self,
        context: &RegionContext,
        work: impl FnOnce() -> R,
    ) -> Result<R, SchedulerError> {
        let invocation = self.enter(context)?;
        let _invocation = invocation;
        Ok(context.execute(work))
    }

    /// Retains an active operation until its state access has finished.
    pub fn enter(&self, context: &RegionContext) -> Result<RegionInvocation<S>, SchedulerError> {
        self.check_context_owner(context)?;
        let reservation = context
            .inner
            .session
            .upgrade()
            .ok_or(SchedulerError::InactiveRegionContext)?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.prepare_step(self.route, Some(context), None)?;
        state.invocations += 1;
        Ok(RegionInvocation {
            state: self.state.clone(),
            _reservation: reservation,
        })
    }

    /// Tries to run a synchronous operation on this worker.
    ///
    /// Returns `Ok(None)` before calling `work` if the region is busy or this
    /// worker already has a region context. The caller can then use
    /// [`run`](Self::run) to wait or reuse a reservation inherited from a caller.
    pub fn try_run<T>(
        &self,
        work: impl FnOnce(&RegionContext) -> T,
    ) -> Result<Option<T>, SchedulerError> {
        if RegionContext::current().is_some() {
            return Ok(None);
        }
        let Some(permit) = self.operation_lock.try_lock_owned() else {
            return Ok(None);
        };
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Register the turn before releasing the state lock. Shutdown must see
        // either an idle region or a running callback it has to wait for.
        state.prepare_step(self.route, None, None)?;
        let reservation = self.reserve(&mut state, permit);
        let context = self.local_context(&mut state, &reservation);
        state.invocations += 1;
        let _invocation = RegionInvocationGuard {
            reservation,
            inherited: Vec::new(),
        };
        drop(state);
        Ok(Some(context.execute(|| work(&context))))
    }

    /// Waits for a new session without occupying a worker thread.
    ///
    /// The caller bounds the number of requests waiting here and the memory
    /// they hold. A callback already holding this region must use its context
    /// instead. Starting another session would wait for its own caller.
    pub async fn begin(&self, route: RegionRoute) -> Result<RegionSession<S>, SchedulerError> {
        self.check_route(route)?;
        if RegionContext::current()
            .is_some_and(|context| context.for_owner(&self.identity).is_some())
        {
            return Err(SchedulerError::RegionBusy {
                region: self.route.id,
            });
        }
        let _dependency = RegionContext::current()
            .as_ref()
            .map(|context| RegionDependency::new(context, self))
            .transpose()?;
        let operation = self.begin_operation(None).await?;
        Ok(RegionSession {
            owner: self.clone(),
            reservation: operation.reservation,
            context: operation.context,
        })
    }

    async fn begin_operation(
        &self,
        execution: Option<&Arc<AsyncMutex<()>>>,
    ) -> Result<RegionOperation, SchedulerError> {
        // A free region needs no shutdown waiter. Check active under the state
        // lock after taking the permit, including when shutdown raced us.
        let permit = if let Some(permit) = self.operation_lock.try_lock_owned() {
            permit
        } else {
            let acquire = self.operation_lock.clone().lock_owned().fuse();
            let stopped = self.stopped.clone().fuse();
            futures::pin_mut!(acquire, stopped);
            futures::select_biased! {
                _ = stopped => return Err(SchedulerError::Stopped),
                permit = acquire => permit,
            }
        };
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.active {
            return Err(SchedulerError::Stopped);
        }
        let reservation = self.reserve(&mut state, permit);
        Ok(RegionOperation {
            context: execution.map_or_else(
                || self.local_context(&mut state, &reservation),
                |lock| self.context(&reservation, Some(lock)),
            ),
            reservation,
            dependency: None,
        })
    }

    fn reserve(
        &self,
        state: &mut RegionState<S>,
        permit: OwnedMutexGuard<()>,
    ) -> Arc<RegionReservation> {
        let reservation = Arc::new(RegionReservation {
            status: self.status.clone(),
            state: self.state.clone(),
            _permit: permit,
        });
        state.session = Some(Arc::downgrade(&reservation));
        self.status.running.store(true, Ordering::Release);
        reservation
    }

    fn local_context(
        &self,
        state: &mut RegionState<S>,
        reservation: &Arc<RegionReservation>,
    ) -> RegionContext {
        // A plugin may keep its context after the callback returns. Reusing
        // it would let the old callback act on the next operation. A nested
        // callback can also keep the lock alive through a different context.
        if let Some(context) = &mut state.local_context
            && let Some(inner) = Arc::get_mut(&mut context.inner)
            && Arc::strong_count(&inner.execution) == 1
        {
            inner.session = Arc::downgrade(reservation);
            return context.clone();
        }
        let context = self.context(reservation, None);
        state.local_context = Some(context.clone());
        context
    }

    fn context(
        &self,
        reservation: &Arc<RegionReservation>,
        execution: Option<&Arc<AsyncMutex<()>>>,
    ) -> RegionContext {
        RegionContext {
            inner: Arc::new(RegionContextInner {
                owner: Arc::downgrade(&self.identity),
                session: Arc::downgrade(reservation),
                route: self.route,
                task: None,
                parent: None,
                owners: Vec::new(),
                execution: execution.cloned().unwrap_or_default(),
                depth: 0,
            }),
        }
    }

    /// Runs an asynchronous operation under a reservation for this region.
    ///
    /// A callback that already has access through a caller reuses that
    /// reservation. Other callers wait until the region is available. The
    /// operation can await a result between calls to [`step_in`](Self::step_in).
    pub async fn run<T, F, Fut>(&self, route: RegionRoute, work: F) -> Result<T, SchedulerError>
    where
        F: FnOnce(RegionContext) -> Fut,
        Fut: Future<Output = Result<T, SchedulerError>>,
    {
        let operation = self.acquire_operation(route).await?;
        let context = operation.context.clone();
        context
            .clone()
            .scope(async move { work(context).await })
            .await
    }

    /// Waits for the region to become available, then runs synchronous work on a CPU worker.
    /// The region stays locked until the job finishes, even if the caller stops awaiting its result.
    pub async fn run_on<T, F>(
        &self,
        route: RegionRoute,
        executor: &CpuExecutor,
        work: F,
    ) -> Result<T, SchedulerError>
    where
        T: Send + 'static,
        F: FnOnce(RegionContext) -> Result<T, SchedulerError> + Send + 'static,
    {
        let operation = self.acquire_operation(route).await?;
        let invocation = operation.context.retain()?;
        executor
            .run(move || {
                let _invocation = invocation;
                let context = operation.context.clone();
                let result = context.execute(|| work(context.clone()));
                drop(operation);
                result
            })
            .await?
    }

    /// Reserves all the regions an asynchronous operation can access.
    ///
    /// Supply each owner once. The scheduler acquires them in a consistent
    /// order and checks nested requests for cycles. Use
    /// [`RegionContext::with_region`] to select an owner within the group.
    /// The callback starts only after the entire group is available.
    pub async fn run_group<T, F, Fut>(mut owners: Vec<Self>, work: F) -> Result<T, SchedulerError>
    where
        F: FnOnce(RegionContext) -> Fut,
        Fut: Future<Output = Result<T, SchedulerError>>,
    {
        if owners.len() == 1 {
            return owners[0].run(owners[0].route, work).await;
        }
        let operations = Self::acquire_owners(&mut owners).await?;
        let context = RegionContext::group(&operations)?;
        let _invocation = context.retain()?;
        context
            .clone()
            .scope(async move { work(context).await })
            .await
    }

    async fn acquire_owners(owners: &mut [Self]) -> Result<Vec<RegionOperation>, SchedulerError> {
        if owners.is_empty() {
            return Err(SchedulerError::EmptyRegionGroup);
        }
        owners.sort_unstable_by_key(|owner| Arc::as_ptr(&owner.identity));
        if owners
            .windows(2)
            .any(|pair| Arc::ptr_eq(&pair[0].identity, &pair[1].identity))
        {
            return Err(SchedulerError::DuplicateRegionOwner);
        }
        // Most groups can start immediately. Only subscribe to every owner's
        // shutdown signal if we have to wait for one of them.
        let acquire = Self::acquire_group(owners).fuse();
        futures::pin_mut!(acquire);
        if let Poll::Ready(result) = futures::poll!(acquire.as_mut()) {
            return result;
        }
        let stopped =
            futures::future::select_all(owners.iter().map(|owner| owner.stopped.clone())).fuse();
        futures::pin_mut!(stopped);
        futures::select_biased! {
            _ = stopped => Err(SchedulerError::Stopped),
            result = acquire => result,
        }
    }

    /// Reserves a group of regions before sending a job to a CPU worker.
    ///
    /// As with [`run_on`](Self::run_on), cancelling the caller after submission
    /// leaves the reservations with the job until the worker finishes.
    pub async fn run_group_on<T, F>(
        mut owners: Vec<Self>,
        executor: &CpuExecutor,
        work: F,
    ) -> Result<T, SchedulerError>
    where
        T: Send + 'static,
        F: FnOnce(RegionContext) -> Result<T, SchedulerError> + Send + 'static,
    {
        if owners.len() == 1 {
            return owners[0].run_on(owners[0].route, executor, work).await;
        }
        let operations = Self::acquire_owners(&mut owners).await?;
        let context = RegionContext::group(&operations)?;
        let invocation = context.retain()?;
        executor
            .run(move || {
                let _invocation = invocation;
                let result = context.execute(|| work(context.clone()));
                drop(operations);
                result
            })
            .await?
    }

    async fn acquire_group(owners: &[Self]) -> Result<Vec<RegionOperation>, SchedulerError> {
        let origin = RegionContext::current();
        let mut operations: Vec<RegionOperation> = Vec::with_capacity(owners.len());
        for owner in owners {
            let operation = if origin
                .as_ref()
                .and_then(|context| context.for_owner(&owner.identity))
                .is_some()
            {
                owner.acquire_operation(owner.route).await?
            } else {
                // Callbacks in a group execute one at a time, even when they
                // select different members of the group.
                let execution = origin
                    .as_ref()
                    .or_else(|| operations.first().map(|op| &op.context))
                    .map(|context| &context.inner.execution);
                // Only a blocked request can create a wait cycle. If the first poll
                // would block, record the dependency before awaiting the same request.
                let mut acquire = std::pin::pin!(owner.begin_operation(execution));
                let mut operation = match futures::poll!(acquire.as_mut()) {
                    Poll::Ready(result) => result?,
                    Poll::Pending if origin.is_none() && operations.is_empty() => acquire.await?,
                    Poll::Pending => {
                        let held = origin.iter().chain(operations.iter().map(|op| &op.context));
                        let _waiting = RegionDependency::for_contexts(held, owner)?;
                        acquire.await?
                    }
                };
                operation.context.set_parent(origin.clone())?;
                operation.dependency = origin
                    .as_ref()
                    .map(|origin| RegionDependency::new(origin, owner))
                    .transpose()?;
                operation
            };
            operations.push(operation);
        }
        Ok(operations)
    }

    async fn acquire_operation(
        &self,
        route: RegionRoute,
    ) -> Result<RegionOperation, SchedulerError> {
        self.check_route(route)?;
        let origin = RegionContext::current();
        if origin
            .as_ref()
            .is_some_and(|origin| origin.inner.depth >= MAXIMUM_REGION_DEPTH)
        {
            return Err(SchedulerError::RegionReentryLimit);
        }
        if let Some(context) = origin
            .as_ref()
            .and_then(|origin| origin.for_owner(&self.identity))
        {
            let reservation = context
                .inner
                .session
                .upgrade()
                .ok_or(SchedulerError::InactiveRegionContext)?;
            self.validate_context(context)?;
            let mut context = context.clone();
            context.set_parent(origin)?;
            return Ok(RegionOperation {
                context,
                reservation,
                dependency: None,
            });
        }
        let dependency = origin
            .as_ref()
            .map(|origin| RegionDependency::new(origin, self))
            .transpose()?;
        let mut operation = self
            .begin_operation(origin.as_ref().map(|ctx| &ctx.inner.execution))
            .await?;
        operation.context.set_parent(origin)?;
        operation.dependency = dependency;
        Ok(operation)
    }

    /// Waits for the current operation, then takes state for an ownership transfer.
    pub async fn retire_when_idle(&self, route: RegionRoute) -> Result<S, SchedulerError> {
        self.begin(route).await?.retire()
    }

    /// Checks that this owner issued the token. Two owners can have the same numeric route.
    #[must_use]
    pub fn owns(&self, token: &RegionOwnerToken<'_>) -> bool {
        std::ptr::eq(Arc::as_ptr(&self.identity), token.owner)
    }

    fn token(&self, revision: u64) -> RegionOwnerToken<'_> {
        RegionOwnerToken {
            owner: &self.identity,
            route: self.route,
            revision,
            scope: PhantomData,
            local: PhantomData,
        }
    }

    fn check_route(&self, route: RegionRoute) -> Result<(), SchedulerError> {
        if route != self.route {
            return Err(SchedulerError::StaleRegion {
                region: route.id,
                generation: route.generation,
            });
        }
        Ok(())
    }

    fn check_context_owner(&self, context: &RegionContext) -> Result<(), SchedulerError> {
        self.check_route(context.inner.route)?;
        if context.inner.owner.as_ptr() != Arc::as_ptr(&self.identity) {
            return Err(SchedulerError::ForeignContext);
        }
        Ok(())
    }

    /// Checks that the context belongs to the current operation on this owner.
    ///
    /// A matching route alone cannot distinguish two successive operations
    /// on the same region. This check does not extend the reservation.
    pub fn validate_context(&self, context: &RegionContext) -> Result<(), SchedulerError> {
        self.check_context_owner(context)?;
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.active {
            return Err(SchedulerError::Stopped);
        }
        if !state.session.as_ref().is_some_and(|session| {
            session.strong_count() != 0 && Weak::ptr_eq(session, &context.inner.session)
        }) {
            return Err(SchedulerError::InactiveRegionContext);
        }
        Ok(())
    }

    /// Borrows the state for one synchronous change outside a session.
    ///
    /// If an operation has reserved the region, this returns
    /// [`SchedulerError::RegionBusy`]. A callback in that operation can use
    /// [`step_in`](Self::step_in) instead.
    ///
    /// Each normal return advances the revision, even if the closure only
    /// read the state. A panic invalidates the owner because the state may
    /// have been partially updated. Finish the step before calling plugins
    /// or entering this owner again.
    pub fn step<R>(
        &self,
        route: RegionRoute,
        expected_revision: Option<u64>,
        operation: impl for<'a> FnOnce(&'a mut S, RegionOwnerToken<'a>) -> R,
    ) -> Result<R, SchedulerError> {
        self.check_route(route)?;
        self.step_checked(None, expected_revision, operation)
    }

    /// Executes a callback on the operation that already owns the region.
    /// A foreign, expired, or superseded context cannot authorize state access.
    pub fn step_in<R>(
        &self,
        context: &RegionContext,
        expected_revision: Option<u64>,
        operation: impl for<'a> FnOnce(&'a mut S, RegionOwnerToken<'a>) -> R,
    ) -> Result<R, SchedulerError> {
        self.check_context_owner(context)?;
        self.step_checked(Some(context), expected_revision, operation)
    }

    fn step_checked<R>(
        &self,
        context: Option<&RegionContext>,
        expected_revision: Option<u64>,
        operation: impl for<'a> FnOnce(&'a mut S, RegionOwnerToken<'a>) -> R,
    ) -> Result<R, SchedulerError> {
        let mut owner = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let revision = owner.prepare_step(self.route, context, expected_revision)?;
        let state = owner.state.as_mut().ok_or(SchedulerError::Stopped)?;
        let token = self.token(revision);
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(state, token)));
        match result {
            Ok(value) => {
                owner.revision = revision;
                Ok(value)
            }
            Err(payload) => {
                owner.invalidate();
                drop(owner);
                std::panic::resume_unwind(payload)
            }
        }
    }

    /// Removes the state from an idle owner for transfer to another region.
    /// A replacement using the same region ID must use a new generation.
    pub fn retire(&self, route: RegionRoute) -> Result<S, SchedulerError> {
        self.check_route(route)?;
        let mut owner = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !owner.active {
            return Err(SchedulerError::Stopped);
        }
        if owner.session.is_some() {
            return Err(SchedulerError::RegionBusy {
                region: self.route.id,
            });
        }
        owner.invalidate();
        let state = owner.state.take().ok_or(SchedulerError::Stopped)?;
        drop(owner);
        Ok(state)
    }
}

/// Combines a [`RegionOwner`] with an optional task queue for one region.
///
/// Use [`new`](Self::new) for regions whose ticks run directly on simulation
/// workers. [`run`](Self::run) and [`run_sync`](Self::run_sync) use the caller's
/// task and only count requests against the waiting limit while the region
/// is busy.
///
/// Start the driver with [`start_driver`](Self::start_driver) when requests
/// must run independently of the submitting task. A queued request holds its
/// input budget until it finishes or is dropped. [`submit`](Self::submit)
/// only queues the task. Use [`submit_owned`](Self::submit_owned) to reserve
/// the region while the task runs.
pub struct RegionScheduler<S> {
    inner: Arc<OnceLock<GlobalScheduler>>,
    config: SchedulerConfig,
    route: RegionRoute,
    owner: RegionOwner<S>,
    bytes: Arc<Mutex<ByteBudget>>,
}

impl<S> Clone for RegionScheduler<S> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            config: self.config,
            route: self.route,
            owner: self.owner.clone(),
            bytes: self.bytes.clone(),
        }
    }
}

impl<S: Send + 'static> RegionScheduler<S> {
    pub fn start(
        route: RegionRoute,
        state: S,
        config: SchedulerConfig,
        maximum_bytes: NonZeroUsize,
        executor: &dyn TaskExecutor,
    ) -> Result<Self, SchedulerError> {
        let scheduler = Self::new(route, state, config, maximum_bytes);
        scheduler.start_driver(executor)?;
        Ok(scheduler)
    }

    /// Creates a region owner that can run gameplay immediately.
    ///
    /// Queued tasks require [`start_driver`](Self::start_driver). The byte
    /// limit covers queued inputs and callers waiting for a reservation.
    #[must_use]
    pub fn new(
        route: RegionRoute,
        state: S,
        config: SchedulerConfig,
        maximum_bytes: NonZeroUsize,
    ) -> Self {
        Self {
            inner: Arc::new(OnceLock::new()),
            config,
            route,
            owner: RegionOwner::new(route, state),
            bytes: Arc::new(Mutex::new(ByteBudget {
                waiting: 0,
                used: 0,
                maximum: maximum_bytes.get(),
            })),
        }
    }

    /// Gameplay and queued requests must use the same lock, including during a merge.
    #[must_use]
    pub const fn owner(&self) -> &RegionOwner<S> {
        &self.owner
    }

    fn reserve(&self, bytes: usize, waiting: bool) -> Result<BytePermit, SchedulerError> {
        let mut budget = self
            .bytes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if waiting && budget.waiting >= self.config.maximum_tasks().get() {
            return Err(SchedulerError::QueueFull {
                domain: self.domain(),
            });
        }
        let next = budget
            .used
            .checked_add(bytes)
            .filter(|&next| next <= budget.maximum)
            .ok_or(SchedulerError::QueueBytesFull {
                domain: self.domain(),
            })?;
        budget.used = next;
        budget.waiting += usize::from(waiting);
        drop(budget);
        Ok(BytePermit {
            waiting,
            budget: self.bytes.clone(),
            bytes,
        })
    }

    /// Runs a synchronous callback immediately if its region is free.
    ///
    /// A caller already using this region can reuse its reservation. Other
    /// callers wait asynchronously for the current operation to finish.
    pub async fn run_sync<T>(
        &self,
        retained_bytes: usize,
        work: impl FnOnce(&RegionContext) -> T,
    ) -> Result<T, SchedulerError> {
        let mut pending = Some(work);
        if let Some(result) = self.owner.try_run(|context| {
            let work = pending
                .take()
                .ok_or(SchedulerError::InactiveRegionContext)?;
            Ok(work(context))
        })? {
            return result;
        }
        let work = pending.ok_or(SchedulerError::InactiveRegionContext)?;
        self.run(retained_bytes, move |context| async move {
            self.owner.invoke(&context, || work(&context))
        })
        .await
    }

    /// Runs a request on the caller's task.
    ///
    /// While the request waits for a reservation it counts towards the task
    /// and byte limits. Include any heap data it holds in `retained_bytes`.
    /// Cancelling the wait releases that capacity without starting the work.
    pub async fn run<T, F, Fut>(&self, retained_bytes: usize, work: F) -> Result<T, SchedulerError>
    where
        F: FnOnce(RegionContext) -> Fut,
        Fut: Future<Output = Result<T, SchedulerError>>,
    {
        let mut acquire = std::pin::pin!(self.owner.acquire_operation(self.route));
        let operation = match futures::poll!(&mut acquire) {
            Poll::Ready(result) => result?,
            Poll::Pending => {
                let _permit = self.reserve(retained_bytes.saturating_add(size_of::<F>()), true)?;
                acquire.await?
            }
        };
        let context = operation.context.clone();
        context
            .clone()
            .scope(async move { work(context).await })
            .await
    }

    /// Starts the task driver once. Inline owner steps do not need an executor.
    pub fn start_driver(&self, executor: &dyn TaskExecutor) -> Result<(), SchedulerError> {
        let owner = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !owner.active {
            return Err(SchedulerError::Stopped);
        }
        if let Some(driver) = self.inner.get() {
            if driver.state() == SchedulerState::Stopped {
                return Err(SchedulerError::Stopped);
            }
        } else {
            let driver = GlobalScheduler::start_domain(self.domain(), self.config, executor)?;
            // The owner guard serializes initialization with stop and retirement.
            if let Err(driver) = self.inner.set(driver) {
                driver.stop();
            }
        }
        Ok(())
    }

    #[must_use]
    pub const fn route(&self) -> RegionRoute {
        self.route
    }
    #[must_use]
    pub const fn domain(&self) -> ExecutionDomain {
        ExecutionDomain::Region(self.route.id)
    }
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.bytes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .used
    }

    /// Queues an operation that keeps the region reserved across awaits.
    ///
    /// When a callback returns to a region already held by a queued caller,
    /// it can reuse that caller's reservation. If two independent operations
    /// would have to wait for each other, the scheduler reports
    /// [`SchedulerError::RegionDependencyCycle`].
    pub fn submit_owned<T, F, Fut>(
        &self,
        route: RegionRoute,
        retained_bytes: usize,
        work: F,
    ) -> Result<TaskHandle<T>, SchedulerError>
    where
        T: Send + 'static,
        F: FnOnce(RegionContext) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, SchedulerError>> + Send + 'static,
    {
        self.owner.check_route(route)?;
        let origin = RegionContext::current();
        if origin
            .as_ref()
            .is_some_and(|origin| origin.inner.depth >= MAXIMUM_REGION_DEPTH)
        {
            return Err(SchedulerError::RegionReentryLimit);
        }
        if let Some(context) = origin
            .as_ref()
            .and_then(|origin| origin.for_owner(&self.owner.identity))
        {
            return self.submit_callback(context, retained_bytes, work);
        }
        let dependency = origin
            .as_ref()
            .map(|origin| RegionDependency::new(origin, &self.owner))
            .transpose()?;
        let owner = self.owner.clone();
        self.submit(
            route,
            TaskRequest::new(self.domain(), move |task| async move {
                let _dependency = dependency;
                let mut session = owner.begin(route).await?;
                session.context.set_parent(origin)?;
                Arc::make_mut(&mut session.context.inner).task = Some(task);
                let context = session.context();
                context
                    .clone()
                    .scope(async move { work(context).await })
                    .await
            })
            .with_retained_bytes(retained_bytes),
        )
    }

    /// Queues a child task under a reservation created by [`submit_owned`](Self::submit_owned).
    ///
    /// The parent must still be active when the scheduler accepts the child.
    /// The callback checks the reservation again when it starts. A context
    /// from an unrelated operation or one without a queued task returns
    /// [`SchedulerError::ForeignContext`].
    pub fn submit_callback<T, F, Fut>(
        &self,
        context: &RegionContext,
        retained_bytes: usize,
        work: F,
    ) -> Result<TaskHandle<T>, SchedulerError>
    where
        T: Send + 'static,
        F: FnOnce(RegionContext) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, SchedulerError>> + Send + 'static,
    {
        self.owner.validate_context(context)?;
        let task = context
            .inner
            .task
            .as_ref()
            .ok_or(SchedulerError::ForeignContext)?;
        let parent = RegionContext::current().unwrap_or_else(|| context.clone());
        // A different operation has its own lock and could run alongside this callback.
        if !Arc::ptr_eq(&parent.inner.execution, &context.inner.execution) {
            return Err(SchedulerError::ForeignContext);
        }
        let mut callback = context.clone();
        callback.set_parent(Some(parent))?;
        let context = callback;
        let owner = self.owner.clone();
        self.submit(
            self.route,
            TaskRequest::child(task, move |_| async move {
                context
                    .clone()
                    .scope(async move {
                        owner.validate_context(&context)?;
                        work(context).await
                    })
                    .await
            })
            .with_retained_bytes(retained_bytes),
        )
    }

    /// Borrows state through the active operation, including from a plugin callback.
    pub fn step_in<R>(
        &self,
        context: &RegionContext,
        expected_revision: Option<u64>,
        operation: impl for<'a> FnOnce(&'a mut S, RegionOwnerToken<'a>) -> R,
    ) -> Result<R, SchedulerError> {
        if self
            .inner
            .get()
            .is_some_and(|inner| inner.state() == SchedulerState::Stopped)
        {
            return Err(SchedulerError::Stopped);
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.owner.step_in(context, expected_revision, operation)
        }));
        match result {
            Ok(result) => result,
            Err(payload) => {
                if let Some(inner) = self.inner.get() {
                    inner.stop();
                }
                std::panic::resume_unwind(payload)
            }
        }
    }

    /// Borrows the state for one step. If a task driver has been started,
    /// stopping that driver also prevents further steps.
    pub fn step<R>(
        &self,
        route: RegionRoute,
        expected_revision: Option<u64>,
        operation: impl for<'a> FnOnce(&'a mut S, RegionOwnerToken<'a>) -> R,
    ) -> Result<R, SchedulerError> {
        if self
            .inner
            .get()
            .is_some_and(|inner| inner.state() == SchedulerState::Stopped)
        {
            return Err(SchedulerError::Stopped);
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.owner.step(route, expected_revision, operation)
        }));
        match result {
            Ok(result) => result,
            Err(payload) => {
                if let Some(inner) = self.inner.get() {
                    inner.stop();
                }
                std::panic::resume_unwind(payload)
            }
        }
    }

    /// Queues work for a route without reserving the region.
    ///
    /// The caller must start the task driver first. A task that needs access
    /// to live state across awaits should use [`submit_owned`](Self::submit_owned).
    pub fn submit<T: Send + 'static>(
        &self,
        route: RegionRoute,
        request: TaskRequest<T>,
    ) -> Result<TaskHandle<T>, SchedulerError> {
        if route != self.route {
            return Err(SchedulerError::StaleRegion {
                region: route.id,
                generation: route.generation,
            });
        }
        if !self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
        {
            return Err(SchedulerError::Stopped);
        }
        let inner = self.inner.get().ok_or_else(|| {
            SchedulerError::Backend("region task driver has not been started".into())
        })?;
        let bytes = request.retained_bytes;
        let permit = self.reserve(bytes, false)?;
        let TaskRequest {
            domain,
            parent,
            work,
            retained_bytes,
        } = request;
        inner.submit(TaskRequest {
            domain,
            parent,
            retained_bytes,
            work: Box::new(move |context| {
                Box::pin(async move {
                    let _permit = permit;
                    work(context).await
                })
            }),
        })
    }

    /// Stops state access before cancelling queued work.
    pub fn stop(&self) {
        self.owner.stop();
        if let Some(inner) = self.inner.get() {
            inner.stop();
        }
    }

    /// Removes the state from an idle owner for transfer to another region.
    /// A replacement using the same region ID must use a new generation.
    pub fn retire(&self, route: RegionRoute) -> Result<S, SchedulerError> {
        if self
            .inner
            .get()
            .is_some_and(|inner| inner.state() == SchedulerState::Stopped)
        {
            return Err(SchedulerError::Stopped);
        }
        let state = self.owner.retire(route)?;
        if let Some(inner) = self.inner.get() {
            inner.stop();
        }
        Ok(state)
    }
}

impl<S: Send + 'static> SchedulerService for RegionScheduler<S> {
    fn config(&self) -> SchedulerConfig {
        self.config
    }
    fn state(&self) -> SchedulerState {
        if self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
        {
            self.inner
                .get()
                .map_or(SchedulerState::Accepting, SchedulerService::state)
        } else {
            SchedulerState::Stopped
        }
    }
    fn snapshot(&self) -> SchedulerSnapshot {
        self.inner.get().map_or(
            SchedulerSnapshot {
                ready: 0,
                running: 0,
                pending: 0,
                slow_turns: 0,
            },
            SchedulerService::snapshot,
        )
    }
    fn submit(&self, request: TaskRequest) -> Result<TaskHandle, SchedulerError> {
        self.submit(self.route, request)
    }
}
