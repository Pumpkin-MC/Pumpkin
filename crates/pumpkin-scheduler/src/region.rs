use std::{
    cell::RefCell,
    future::{Future, poll_fn},
    marker::PhantomData,
    num::NonZeroUsize,
    rc::Rc,
    sync::{Arc, Mutex, OnceLock, Weak, mpsc},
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

/// Identifies the object coordinating a region and the version of that assignment.
/// After regions merge or split, resolve the route again instead of reusing the old one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegionRoute {
    pub id: RegionDomainId,
    pub generation: u64,
}

/// Proof that the caller may access region state during this synchronous call.
/// It cannot be moved to another worker or kept across an await.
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
    stopped: Option<oneshot::Sender<()>>,
    invocations: usize,
    idle_waiters: Vec<oneshot::Sender<()>>,
}

/// Keeps a callback counted as running until it finishes accessing the region's state.
pub struct RegionInvocation<S> {
    owner: RegionOwner<S>,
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
        if !state
            .session
            .as_ref()
            .is_some_and(|session| Weak::ptr_eq(session, &Arc::downgrade(reservation)))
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

struct RegionReservation {
    completed: Arc<std::sync::atomic::AtomicU64>,
    state: Arc<dyn ReservationState>,
    _permit: OwnedMutexGuard<()>,
}

impl Drop for RegionReservation {
    fn drop(&mut self) {
        // Invalidate old callback contexts before allowing the next operation to start.
        self.completed
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.state.release();
    }
}

impl<S> Drop for RegionInvocation<S> {
    fn drop(&mut self) {
        let mut state = self
            .owner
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

/// Keeps inherited reservations active while synchronous work runs on another worker.
#[must_use]
pub struct RegionInvocationGuard {
    reservation: Arc<RegionReservation>,
    inherited: Vec<Arc<RegionReservation>>,
}

impl Drop for RegionInvocationGuard {
    fn drop(&mut self) {
        self.reservation.state.release_invocation();
        for reservation in &self.inherited {
            reservation.state.release_invocation();
        }
    }
}

/// Identifies the active region operation when callbacks move between workers.
///
/// It carries no state borrow. State access checks that the operation is still active.
///
/// Cloning the context does not keep the operation alive; work that outlives its caller
/// must hold a `RegionInvocationGuard` until it finishes.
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
    owners: Arc<[RegionContext]>,
    execution: Arc<AsyncMutex<()>>,
    depth: u8,
}

thread_local! {
    static REGION_CONTEXT: RefCell<Option<RegionContext>> = const { RefCell::new(None) };
    static EXECUTION_STEP: RefCell<Option<Rc<ExecutionStep>>> = const { RefCell::new(None) };
}

struct ExecutionStep {
    execution: Arc<AsyncMutex<()>>,
    permit: RefCell<Option<OwnedMutexGuard<()>>>,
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

struct ExecutionGuard(Option<Rc<ExecutionStep>>);

impl Drop for ExecutionGuard {
    fn drop(&mut self) {
        EXECUTION_STEP.with(|step| step.replace(self.0.take()));
    }
}

struct ResumeExecution(Rc<ExecutionStep>);

impl Drop for ResumeExecution {
    fn drop(&mut self) {
        let permit = lock_execution(&self.0.execution);
        self.0.permit.replace(Some(permit));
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
        let target = Arc::downgrade(identity);
        let mut context = Some(self);
        while let Some(current) = context {
            if Weak::ptr_eq(&current.inner.owner, &target) {
                return Some(current);
            }
            let peer = current
                .inner
                .owners
                .iter()
                .find(|owner| Weak::ptr_eq(&owner.inner.owner, &target));
            if let Some(owner) = peer {
                return Some(owner);
            }
            context = current.inner.parent.as_ref();
        }
        None
    }

    /// Retains the current owner and its live peers and ancestors until the guard is dropped.
    pub fn retain(&self) -> Result<RegionInvocationGuard, SchedulerError> {
        let reservation = self
            .inner
            .session
            .upgrade()
            .ok_or(SchedulerError::InactiveRegionContext)?;
        reservation.state.retain_invocation(&reservation)?;
        let mut guard = RegionInvocationGuard {
            reservation,
            inherited: Vec::new(),
        };
        if self.inner.parent.is_none() && self.inner.owners.is_empty() {
            return Ok(guard);
        }
        let mut contexts = vec![self];
        let mut seen = Vec::new();
        while let Some(context) = contexts.pop() {
            if seen.contains(&Arc::as_ptr(&context.inner)) {
                continue;
            }
            seen.push(Arc::as_ptr(&context.inner));
            contexts.extend(context.inner.owners.iter());
            if let Some(parent) = context.inner.parent.as_ref() {
                contexts.push(parent);
            }
            if let Some(reservation) = context.inner.session.upgrade() {
                if Arc::ptr_eq(&guard.reservation, &reservation)
                    || guard
                        .inherited
                        .iter()
                        .any(|held| Arc::ptr_eq(held, &reservation))
                {
                    continue;
                }
                reservation.state.retain_invocation(&reservation)?;
                guard.inherited.push(reservation);
            }
        }
        Ok(guard)
    }

    fn group(contexts: &[Self]) -> Option<Self> {
        let mut context = contexts.first()?.clone();
        if contexts.len() > 1 {
            Arc::make_mut(&mut context.inner).owners = Arc::from(contexts[1..].to_vec());
        }
        Some(context)
    }

    /// Selects a reserved owner without acquiring another operation.
    pub fn with_region<R>(
        &self,
        route: RegionRoute,
        work: impl FnOnce() -> R,
    ) -> Result<R, SchedulerError> {
        let mut current = Some(self);
        while let Some(context) = current {
            let selected = std::iter::once(context)
                .chain(context.inner.owners.iter())
                .find(|owner| owner.route() == route && owner.inner.session.strong_count() != 0);
            if let Some(selected) = selected {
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

    /// Includes reservations inherited through nested callbacks. State access still requires validation.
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

    /// Serializes a synchronous step with the other callbacks of this operation.
    ///
    /// The operation's reservation remains held between steps.
    /// This prevents related callbacks on different workers from mutating live state
    /// concurrently even though they share the same ownership reservation.
    pub fn execute<R>(&self, operation: impl FnOnce() -> R) -> R {
        if self.is_executing() {
            return self.with(operation);
        }
        self.execute_with(lock_execution(&self.inner.execution), operation)
    }

    fn is_executing(&self) -> bool {
        EXECUTION_STEP.with(|step| {
            step.borrow()
                .as_ref()
                .is_some_and(|step| Arc::ptr_eq(&step.execution, &self.inner.execution))
        })
    }

    fn execute_with<R>(&self, permit: OwnedMutexGuard<()>, operation: impl FnOnce() -> R) -> R {
        let step = Rc::new(ExecutionStep {
            execution: self.inner.execution.clone(),
            permit: RefCell::new(Some(permit)),
        });
        let _guard = ExecutionGuard(EXECUTION_STEP.with(|current| current.replace(Some(step))));
        self.with(operation)
    }

    /// Lets a synchronous plugin callback reenter while its caller is suspended.
    ///
    /// No live state borrow may cross this boundary.
    /// The execution gate is released during the callback, but region reservations stay
    /// held so unrelated operations cannot take over the state before the caller resumes.
    pub fn suspend_execution<R>(callback: impl FnOnce() -> R) -> R {
        let Some(step) = EXECUTION_STEP.with(|step| step.borrow().clone()) else {
            return callback();
        };
        let _context = ExecutionGuard(EXECUTION_STEP.with(RefCell::take));
        drop(step.permit.take());
        let _resume = ResumeExecution(step);
        callback()
    }

    /// Applies an invocation's context, including an explicit absence of region ownership.
    pub fn with_optional<R>(context: Option<Self>, operation: impl FnOnce() -> R) -> R {
        if context.is_none() && REGION_CONTEXT.with(|current| current.borrow().is_none()) {
            return operation();
        }
        let _guard = ContextGuard(REGION_CONTEXT.with(|current| current.replace(context)));
        operation()
    }

    /// Restores the operation identity for each poll, including after a worker move.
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

/// Keeps a region locked for one operation and its callbacks, including across awaits.
/// The state itself is borrowed only inside `step`; awaiting does not hold a state mutex.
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

    pub fn step<R>(
        &self,
        expected_revision: Option<u64>,
        operation: impl for<'a> FnOnce(&'a mut S, RegionOwnerToken<'a>) -> R,
    ) -> Result<R, SchedulerError> {
        self.owner
            .step_in(&self.context, expected_revision, operation)
    }

    /// Takes the state once all callbacks using this operation have finished.
    /// Queued roots lose access before the state is returned.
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

/// Holds either a new session or a reference to the calling operation's existing session.
struct RegionOperation<S> {
    context: RegionContext,
    _session: Option<RegionSession<S>>,
    _reservation: Option<Arc<RegionReservation>>,
    _dependency: Option<RegionDependency>,
}

struct ByteBudget {
    used: usize,
    maximum: usize,
}

struct BytePermit {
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
    }
}

/// Coordinates exclusive access to one region's state.
///
/// A region owner allows one independent operation at a time. Plugin callbacks reuse
///
/// the calling operation's access, which stays active across awaits. Waiting for another
/// operation to finish does not occupy a simulation worker.
/// `step_in` locks `S` for a short state change. `invoke` and the `run*` helpers also make
/// related callbacks take turns when working with live objects stored outside `S`.
pub struct RegionOwner<S> {
    completed: Arc<std::sync::atomic::AtomicU64>,
    route: RegionRoute,
    state: Arc<Mutex<RegionState<S>>>,
    identity: Arc<()>,
    operation_lock: Arc<AsyncMutex<()>>,
    stopped: Shared<oneshot::Receiver<()>>,
}

impl<S> Clone for RegionOwner<S> {
    fn clone(&self) -> Self {
        Self {
            completed: self.completed.clone(),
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
            completed: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            route,
            state: Arc::new(Mutex::new(RegionState {
                state: Some(state),
                revision: 0,
                active: true,
                session: None,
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
    pub fn completed_operations(&self) -> u64 {
        self.completed.load(std::sync::atomic::Ordering::Acquire)
    }

    #[must_use]
    pub fn is_active(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
    }

    pub fn stop(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.invalidate();
    }

    /// Waits for synchronous invocations to finish. Stop the owner first to prevent new ones.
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
        self.check_route(context.inner.route)?;
        if !Weak::ptr_eq(&context.inner.owner, &Arc::downgrade(&self.identity)) {
            return Err(SchedulerError::ForeignContext);
        }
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
            owner: self.clone(),
            _reservation: reservation,
        })
    }

    /// Waits for the previous operation without occupying a worker thread.
    /// Callers must limit the number and memory use of tasks waiting to start a session.
    pub async fn begin(&self, route: RegionRoute) -> Result<RegionSession<S>, SchedulerError> {
        self.check_route(route)?;
        if RegionContext::current()
            .is_some_and(|context| context.for_owner(&self.identity).is_some())
        {
            return Err(SchedulerError::RegionBusy {
                region: self.route.id,
            });
        }
        let acquire = self.operation_lock.clone().lock_owned().fuse();
        let stopped = self.stopped.clone().fuse();
        futures::pin_mut!(acquire, stopped);
        let permit = futures::select_biased! {
            _ = stopped => return Err(SchedulerError::Stopped),
            permit = acquire => permit,
        };
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.active {
            return Err(SchedulerError::Stopped);
        }
        let reservation = Arc::new(RegionReservation {
            completed: self.completed.clone(),
            state: self.state.clone(),
            _permit: permit,
        });
        state.session = Some(Arc::downgrade(&reservation));
        let context = RegionContext {
            inner: Arc::new(RegionContextInner {
                owner: Arc::downgrade(&self.identity),
                session: Arc::downgrade(&reservation),
                route: self.route,
                task: None,
                parent: None,
                owners: Arc::from([]),
                execution: Arc::default(),
                depth: 0,
            }),
        };
        Ok(RegionSession {
            owner: self.clone(),
            reservation,
            context,
        })
    }

    /// Reserves this owner for an operation without starting a task driver.
    ///
    /// Callbacks reuse an ancestor's reservation. State still belongs in `step_in`;
    /// the operation must not keep state borrows across an await.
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
        let owner = self.clone();
        executor
            .run(move || {
                let context = operation.context.clone();
                let result = owner
                    .invoke(&context, || work(context.clone()))
                    .and_then(|result| result);
                drop(operation);
                result
            })
            .await?
    }

    /// Reserves a group for asynchronous work without occupying a CPU worker.
    ///
    /// Owners are acquired in a consistent order, and nested dependencies are checked for
    /// cycles. The caller must include every owner its operation can access.
    pub async fn run_group<T, F, Fut>(mut owners: Vec<Self>, work: F) -> Result<T, SchedulerError>
    where
        F: FnOnce(RegionContext) -> Fut,
        Fut: Future<Output = Result<T, SchedulerError>>,
    {
        if owners.len() == 1 {
            return owners[0].run(owners[0].route, work).await;
        }
        let operations = Self::acquire_owners(&mut owners).await?;
        let contexts: Vec<_> = operations
            .iter()
            .map(|operation| operation.context.clone())
            .collect();
        let context = RegionContext::group(&contexts).ok_or(SchedulerError::EmptyRegionGroup)?;
        context
            .clone()
            .scope(async move { work(context).await })
            .await
    }

    async fn acquire_owners(
        owners: &mut [Self],
    ) -> Result<Vec<RegionOperation<S>>, SchedulerError> {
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
        let stopped =
            futures::future::select_all(owners.iter().map(|owner| owner.stopped.clone())).fuse();
        let acquire = Self::acquire_group(owners).fuse();
        futures::pin_mut!(stopped, acquire);
        futures::select_biased! {
            _ = stopped => Err(SchedulerError::Stopped),
            result = acquire => result,
        }
    }

    /// Reserves interacting regions in a consistent order before starting synchronous work.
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
        executor
            .run(move || {
                let contexts: Vec<_> = operations
                    .iter()
                    .map(|operation| operation.context.clone())
                    .collect();
                let mut invocations = Vec::with_capacity(owners.len());
                for (owner, context) in owners.iter().zip(&contexts) {
                    invocations.push(owner.enter(context)?);
                }
                let context =
                    RegionContext::group(&contexts).ok_or(SchedulerError::EmptyRegionGroup)?;
                let result = context.execute(|| work(context.clone()));
                drop(invocations);
                drop(operations);
                result
            })
            .await?
    }

    async fn acquire_group(owners: &[Self]) -> Result<Vec<RegionOperation<S>>, SchedulerError> {
        let origin = RegionContext::current();
        let mut operations: Vec<RegionOperation<S>> = Vec::with_capacity(owners.len());
        for owner in owners {
            let operation = if origin
                .as_ref()
                .and_then(|context| context.for_owner(&owner.identity))
                .is_some()
            {
                owner.acquire_operation(owner.route).await?
            } else {
                // Only a blocked request can create a wait cycle. If the first poll
                // would block, record the dependency before awaiting the same request.
                let mut acquire = std::pin::pin!(owner.begin(owner.route));
                let mut session = match futures::poll!(acquire.as_mut()) {
                    Poll::Ready(result) => result?,
                    Poll::Pending if origin.is_none() && operations.is_empty() => acquire.await?,
                    Poll::Pending => {
                        let held = origin.iter().chain(operations.iter().map(|op| &op.context));
                        let _waiting = RegionDependency::for_contexts(held, owner)?;
                        acquire.await?
                    }
                };
                session.context.set_parent(origin.clone())?;
                let dependency = origin
                    .as_ref()
                    .map(|origin| RegionDependency::new(origin, owner))
                    .transpose()?;
                RegionOperation {
                    context: session.context(),
                    _session: Some(session),
                    _reservation: None,
                    _dependency: dependency,
                }
            };
            operations.push(operation);
        }
        Ok(operations)
    }

    async fn acquire_operation(
        &self,
        route: RegionRoute,
    ) -> Result<RegionOperation<S>, SchedulerError> {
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
                _session: None,
                _reservation: Some(reservation),
                _dependency: None,
            });
        }
        let dependency = origin
            .as_ref()
            .map(|origin| RegionDependency::new(origin, self))
            .transpose()?;
        let mut session = self.begin(route).await?;
        session.context.set_parent(origin)?;
        Ok(RegionOperation {
            context: session.context(),
            _session: Some(session),
            _reservation: None,
            _dependency: dependency,
        })
    }

    /// Waits for the current operation, then takes state for an ownership transfer.
    pub async fn retire_when_idle(&self, route: RegionRoute) -> Result<S, SchedulerError> {
        self.begin(route).await?.retire()
    }

    /// Checks the token's origin, rather than trusting a matching numeric route.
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

    pub fn validate_context(&self, context: &RegionContext) -> Result<(), SchedulerError> {
        self.check_route(context.inner.route)?;
        if !Weak::ptr_eq(&context.inner.owner, &Arc::downgrade(&self.identity)) {
            return Err(SchedulerError::ForeignContext);
        }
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

    /// Commits a short state step after validating its route and optional source revision.
    ///
    /// The closure must release its borrows on return and must not recursively enter this owner.
    /// Plugin callbacks belong outside the closure so they can re-enter through `step_in`.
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
        self.check_route(context.inner.route)?;
        if !Weak::ptr_eq(&context.inner.owner, &Arc::downgrade(&self.identity)) {
            return Err(SchedulerError::ForeignContext);
        }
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

    /// Takes quiescent state for transfer. The new owner must use a new generation.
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

/// A task queue for one region, with a state lock and a limit on queued input memory.
/// Awaiting tasks let other tasks run; use `submit_owned` to keep a region locked across awaits.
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

    /// Creates a region owner without starting an asynchronous driver.
    /// Synchronous steps are available immediately; queued tasks need `start_driver` first.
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
                used: 0,
                maximum: maximum_bytes.get(),
            })),
        }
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
        if self.inner.get().is_none() {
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

    /// Queues an operation that keeps the region locked until it finishes, including across awaits.
    ///
    /// Unrelated operations wait. Plugin callbacks use the calling operation's context
    ///
    /// for short state changes. Calls back into that operation reuse its region access;
    /// requests that would make two independent operations wait on each other return an error.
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

    /// Schedules a callback on a live operation without acquiring another root reservation.
    /// Returns `ForeignContext` if the caller is running an unrelated operation.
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

    /// Runs a state step after checking that the task driver is still active.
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
        let mut budget = self
            .bytes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = budget
            .used
            .checked_add(bytes)
            .filter(|&next| next <= budget.maximum)
            .ok_or(SchedulerError::QueueBytesFull {
                domain: self.domain(),
            })?;
        budget.used = next;
        drop(budget);
        let permit = BytePermit {
            budget: self.bytes.clone(),
            bytes,
        };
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

    /// Takes quiescent state for transfer. The new owner must use a new generation.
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
