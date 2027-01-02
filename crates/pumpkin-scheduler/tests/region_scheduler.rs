#![allow(clippy::unwrap_used, clippy::panic)]

use pumpkin_scheduler::{
    ExecutionDomain, ExecutorFuture, RegionDomainId, RegionOwner, RegionRoute, RegionScheduler,
    SchedulerConfig, SchedulerError, SchedulerService, TaskExecutor, TaskRequest,
};
use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::oneshot;

struct Executor;
impl TaskExecutor for Executor {
    fn spawn(&self, future: ExecutorFuture) -> Result<(), SchedulerError> {
        tokio::spawn(future);
        Ok(())
    }
}

#[tokio::test]
async fn inherited_callbacks_serialize_steps_and_can_reenter_a_suspended_caller() {
    use pumpkin_scheduler::RegionContext;

    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9121),
            generation: 1,
        },
        (),
    );
    let session = owner.begin(owner.route()).await.unwrap();
    let context = session.context();
    let active = AtomicBool::new(false);
    let overlap = AtomicBool::new(false);
    let start = std::sync::Barrier::new(3);
    std::thread::scope(|threads| {
        for callback in 0..3 {
            let owner = &owner;
            let context = &context;
            let active = &active;
            let overlap = &overlap;
            let start = &start;
            threads.spawn(move || {
                start.wait();
                for _ in 0..1000 {
                    let step = || {
                        if active.swap(true, Ordering::SeqCst) {
                            overlap.store(true, Ordering::SeqCst);
                        }
                        std::thread::yield_now();
                        active.store(false, Ordering::SeqCst);
                    };
                    match callback {
                        0 => context.with_region(owner.route(), step).unwrap(),
                        1 => owner.invoke(context, step).unwrap(),
                        _ => owner
                            .step_in(context, None, |(), _| {
                                assert_eq!(
                                    RegionContext::current().unwrap().route(),
                                    owner.route()
                                );
                                step();
                            })
                            .unwrap(),
                    }
                }
            });
        }
    });
    assert!(!overlap.load(Ordering::SeqCst));
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::scope(|threads| {
        let reply = owner
            .invoke(&context, || {
                RegionContext::suspend_execution(|| {
                    threads.spawn(|| {
                        let _ = send.send(owner.invoke(&context, || true));
                    });
                    receive.recv_timeout(Duration::from_secs(5))
                })
            })
            .unwrap();
        assert!(reply.unwrap().unwrap());
    });
}
fn start(
    id: u64,
    generation: u64,
    state: u64,
    capacity: usize,
    bytes: usize,
) -> RegionScheduler<u64> {
    RegionScheduler::start(
        RegionRoute {
            id: RegionDomainId::new(id),
            generation,
        },
        state,
        SchedulerConfig::new(
            NonZeroUsize::new(capacity).unwrap(),
            NonZeroUsize::MIN,
            Duration::from_millis(10),
        ),
        NonZeroUsize::new(bytes).unwrap(),
        &Executor,
    )
    .unwrap()
}

#[tokio::test]
async fn progress_observers_wake_without_reserving_the_next_turn() {
    use futures::FutureExt;
    let region = start(50, 1, 0, 2, 8192);
    let owner = region.owner();
    let held = owner.begin(region.route()).await.unwrap();
    let last = owner.completed_operations();
    let mut observer = std::pin::pin!(owner.wait_for_progress(last));
    let mut second = std::pin::pin!(owner.wait_for_progress(last));
    assert!(futures::poll!(&mut observer).is_pending());
    assert!(futures::poll!(&mut second).is_pending());
    assert!(owner.wait_for_progress(last).now_or_never().is_none());
    drop(held);
    let _next = owner.begin(region.route()).now_or_never().unwrap().unwrap();
    observer.now_or_never().unwrap().unwrap();
    second.now_or_never().unwrap().unwrap();
    owner
        .wait_for_progress(last)
        .now_or_never()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_queued_callback_can_use_its_submitters_cpu_pool() {
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};
    let region = start(51, 1, 0, 2, 8192);
    let target = region.clone();
    let simulation = CpuExecutor::shared(CpuWorkClass::Simulation).unwrap();
    let (release, wait) = oneshot::channel();
    let result = region
        .submit_owned(region.route(), 0, move |_| async move {
            let nested = simulation.clone();
            let owner = target.owner().clone();
            let child = owner
                .run_on(owner.route(), &simulation, move |parent| {
                    target.submit_callback(&parent, 0, move |_| async move {
                        wait.await.unwrap();
                        nested.run(|| 42).await
                    })
                })
                .await?;
            release.send(()).unwrap();
            child.await
        })
        .unwrap()
        .await;
    assert_eq!(result.unwrap(), 42);
}

#[tokio::test]
async fn a_rejected_worker_wait_stops_a_root_still_waiting_for_its_execution_permit() {
    use futures::FutureExt;
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};
    let source = start(52, 1, 0, 2, 8192);
    let target = start(53, 1, 0, 2, 8192);
    let ran = Arc::new(AtomicBool::new(false));
    let submission = target.clone();
    let changed = ran.clone();
    let (admitted, wait) = std::sync::mpsc::channel();
    let (rejected, rejected_wait) = oneshot::channel();
    let (released, release_wait) = std::sync::mpsc::channel();
    let simulation = CpuExecutor::shared(CpuWorkClass::Simulation).unwrap();
    let worker = source
        .owner()
        .run_on(source.route(), &simulation, move |_| {
            let mut task = submission.submit_owned(submission.route(), 0, move |_| async move {
                changed.store(true, Ordering::Release);
                Ok(())
            })?;
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(matches!(
                (&mut task).into_future().now_or_never(),
                Some(Err(SchedulerError::RegionBusy { .. }))
            ));
            rejected.send(()).unwrap();
            release_wait.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(task)
        });
    // The root holds the target but cannot use the submitter's execution permit yet.
    let gate = async {
        while !target.owner().has_active_operation() || target.snapshot().pending() != 1 {
            tokio::task::yield_now().await;
        }
        admitted.send(()).unwrap();
        rejected_wait.await.unwrap();
        while target.owner().has_active_operation() {
            tokio::task::yield_now().await;
        }
        released.send(()).unwrap();
    };
    let (task, ()) =
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(worker, gate) })
            .await
            .unwrap();
    assert!(matches!(task.unwrap().await, Err(SchedulerError::Stopped)));
    assert!(!ran.load(Ordering::Acquire));
    assert_eq!(target.retained_bytes(), 0);
}

#[tokio::test]
async fn a_worker_cannot_block_on_a_running_task_without_region_access() {
    use futures::FutureExt;
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};
    let region = start(58, 1, 0, 2, 8192);
    let route = region.route();
    let (entered, started) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    let mut task = region
        .submit(
            route,
            TaskRequest::new(region.domain(), move |_| async move {
                entered.send(()).unwrap();
                wait.await.unwrap();
                Ok(42)
            }),
        )
        .unwrap();
    started.await.unwrap();
    let (poll, task) = CpuExecutor::shared(CpuWorkClass::Simulation)
        .unwrap()
        .run(move || ((&mut task).into_future().now_or_never(), task))
        .await
        .unwrap();
    release.send(()).unwrap();
    assert!(matches!(poll, Some(Err(SchedulerError::RegionBusy { region })) if region == route.id));
    assert_eq!(task.await.unwrap(), 42);
}

#[tokio::test]
async fn an_unreserved_task_does_not_create_a_dependency_on_its_region() {
    let a = start(58, 1, 0, 2, 8192);
    let b = start(59, 1, 0, 2, 8192);
    let source = a.owner().begin(a.route()).await.unwrap();
    let target = b.owner().begin(b.route()).await.unwrap();
    let (release, wait) = oneshot::channel();
    let task = b
        .submit(
            b.route(),
            TaskRequest::new(b.domain(), move |_| async move {
                wait.await.unwrap();
                Ok(42)
            }),
        )
        .unwrap();
    let mut pending = Box::pin(source.context().scope(task));
    assert!(futures::poll!(&mut pending).is_pending());
    let mut reverse = Box::pin(target.context().scope(a.owner().begin(a.route())));
    assert!(futures::poll!(&mut reverse).is_pending());
    release.send(()).unwrap();
    assert_eq!(pending.await.unwrap(), 42);
    drop(source);
    reverse.await.unwrap();
}

#[tokio::test]
async fn a_worker_cannot_wait_on_a_callback_submitted_from_another_thread() {
    use futures::FutureExt;
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};
    let region = start(50, 1, 0, 2, 8192);
    let target = region.clone();
    let (entered, started) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    let mut callback = region
        .submit_owned(region.route(), 0, move |parent| async move {
            let child = target.submit_callback(&parent, 0, move |_| async move {
                entered.send(()).unwrap();
                wait.await.unwrap();
                Ok(42)
            })?;
            started.await.unwrap();
            Ok(child)
        })
        .unwrap()
        .await
        .unwrap();
    let (rejected, callback) = CpuExecutor::shared(CpuWorkClass::Simulation)
        .unwrap()
        .run(move || {
            let result = (&mut callback).into_future().now_or_never();
            (
                matches!(result, Some(Err(SchedulerError::RegionBusy { .. }))),
                callback,
            )
        })
        .await
        .unwrap();
    release.send(()).unwrap();
    assert_eq!(callback.await.unwrap(), 42);
    assert!(rejected);
}

#[tokio::test]
async fn worker_rejects_a_queued_owner_wait_without_running_the_mutation() {
    use futures::FutureExt;
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};
    let region = start(51, 1, 0, 2, 8192);
    let held = region.owner().begin(region.route()).await.unwrap();
    let mut task = region
        .submit_owned(region.route(), 0, |_| async {
            panic!("cancelled admission ran")
        })
        .unwrap();
    let mut task = CpuExecutor::shared(CpuWorkClass::Simulation)
        .unwrap()
        .run(move || {
            assert!(matches!(
                (&mut task).into_future().now_or_never(),
                Some(Err(SchedulerError::RegionBusy { .. }))
            ));
            task
        })
        .await
        .unwrap();
    drop(held);
    let result: Result<(), _> = (&mut task).await;
    assert!(matches!(result, Err(SchedulerError::Stopped)));
    assert_eq!(region.run_sync(0, |_| 42).await.unwrap(), 42);
}

#[tokio::test]
async fn a_cpu_worker_can_retry_a_busy_group_without_partially_running_it() {
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};
    let first = start(52, 1, 0, 2, 8192);
    let second = start(53, 1, 0, 2, 8192);
    let owners = vec![first.owner().clone(), second.owner().clone()];
    let held = second.owner().begin(second.route()).await.unwrap();
    let trial = owners.clone();
    let result: Option<()> = CpuExecutor::shared(CpuWorkClass::Simulation)
        .unwrap()
        .run(move || RegionOwner::try_run_group(trial, |_| panic!("busy group ran")))
        .await
        .unwrap()
        .unwrap();
    assert!(result.is_none());
    assert!(!first.owner().is_busy());
    drop(held);
    let result = RegionOwner::try_run_group(owners, |context| {
        assert!(context.contains_route(first.route()));
        assert!(context.contains_route(second.route()));
        42
    })
    .unwrap();
    assert_eq!(result, Some(42));
}

// The FIFO driver polls all earlier ready entries before this one.
async fn drain_ready(region: &RegionScheduler<u64>) {
    region
        .submit(
            region.route(),
            TaskRequest::new(region.domain(), |_| async { Ok(()) }),
        )
        .unwrap()
        .await
        .unwrap();
}

#[tokio::test]
async fn parked_region_does_not_hold_another_region_or_its_state() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let a = start(1, 1, 0, 1, 4096);
        let b = start(2, 1, 0, 2, 4096);
        let (release, wait) = oneshot::channel::<()>();
        let (entered, parked) = oneshot::channel();
        let pending = a
            .submit(
                a.route(),
                TaskRequest::new(a.domain(), |_| async move {
                    entered.send(()).unwrap();
                    wait.await.map_err(|_| SchedulerError::Stopped)
                }),
            )
            .unwrap();
        parked.await.unwrap();
        let children = b.clone();
        let domain = b.domain();
        let done = b
            .submit(
                b.route(),
                TaskRequest::new(domain, move |parent| async move {
                    assert_eq!(parent.domain(), domain);
                    let chain = parent.chain();
                    children
                        .submit(
                            children.route(),
                            TaskRequest::child(&parent, move |context| async move {
                                assert_eq!(context.chain(), chain);
                                assert_eq!(context.domain(), domain);
                                Ok(42)
                            }),
                        )?
                        .await
                }),
            )
            .unwrap();
        assert_eq!(done.await.unwrap(), 42);
        a.step(a.route(), Some(0), |value, _| *value += 1).unwrap();
        assert!(matches!(
            a.submit(
                a.route(),
                TaskRequest::new(a.domain(), |_| async { Ok(()) })
            ),
            Err(SchedulerError::QueueFull { .. })
        ));
        release.send(()).unwrap();
        pending.await.unwrap();
        a.stop();
        b.stop();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn retained_bytes_survive_a_dropped_handle_and_are_released_after_stop() {
    let owner = start(1, 1, 0, 2, 4096);
    let (_release, wait) = oneshot::channel::<()>();
    let handle = owner
        .submit(
            owner.route(),
            TaskRequest::new(owner.domain(), |_| async move {
                wait.await.map_err(|_| SchedulerError::Stopped)
            })
            .with_retained_bytes(3000),
        )
        .unwrap();
    drop(handle);
    assert!(owner.retained_bytes() >= 3000);
    assert!(matches!(
        owner.submit(
            owner.route(),
            TaskRequest::new(owner.domain(), |_| async { Ok(()) }).with_retained_bytes(3000)
        ),
        Err(SchedulerError::QueueBytesFull { .. })
    ));
    owner.stop();
    // A driver may still be dropping an in-flight poll after stop returns.
    tokio::time::timeout(Duration::from_secs(5), async {
        while owner.retained_bytes() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stale_routes_and_revisions_cannot_execute_mutations() {
    let owner = start(1, 3, 7, 2, 4096);
    let stale = RegionRoute {
        generation: 2,
        ..owner.route()
    };
    let ran = Arc::new(AtomicBool::new(false));
    assert!(matches!(
        owner.step(stale, None, |_, _| ran.store(true, Ordering::Relaxed)),
        Err(SchedulerError::StaleRegion { .. })
    ));
    assert!(!ran.load(Ordering::Relaxed));
    assert!(matches!(
        owner.submit(
            stale,
            TaskRequest::new(owner.domain(), |_| async { Ok(()) })
        ),
        Err(SchedulerError::StaleRegion { .. })
    ));
    assert!(matches!(
        owner.submit(
            owner.route(),
            TaskRequest::new(ExecutionDomain::Global, |_| async { Ok(()) })
        ),
        Err(SchedulerError::UnsupportedDomain { .. })
    ));
    assert_eq!(owner.retained_bytes(), 0);
    owner
        .step(owner.route(), Some(0), |state, token| {
            assert_eq!(token.route(), owner.route());
            assert_eq!(token.revision(), 1);
            *state += 2;
        })
        .unwrap();
    assert!(matches!(
        owner.step(owner.route(), Some(0), |_, _| ran
            .store(true, Ordering::Relaxed)),
        Err(SchedulerError::StaleRegionRevision { .. })
    ));
    assert!(!ran.load(Ordering::Relaxed));
    assert_eq!(owner.retire(owner.route()).unwrap(), 9);
    assert!(matches!(
        owner.step(owner.route(), None, |_, _| ()),
        Err(SchedulerError::Stopped)
    ));
    let replacement = start(1, 4, 9, 2, 4096);
    assert!(matches!(
        replacement.step(owner.route(), None, |_, _| ()),
        Err(SchedulerError::StaleRegion { .. })
    ));
    replacement.stop();
}

#[tokio::test]
async fn panic_invalidates_partially_modified_owner_state() {
    let owner = start(1, 1, 0, 1, 4096);
    let target = owner.clone();
    let work = owner
        .submit(
            owner.route(),
            TaskRequest::new(owner.domain(), move |_| async move {
                target.step(target.route(), None, |state, _| {
                    *state = 99;
                    panic!("injected owner failure");
                })?;
                Ok(())
            }),
        )
        .unwrap();
    assert!(work.await.is_err());
    assert!(matches!(
        owner.step(owner.route(), None, |_, _| ()),
        Err(SchedulerError::Stopped)
    ));
    assert!(matches!(
        owner.retire(owner.route()),
        Err(SchedulerError::Stopped)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inline_steps_share_one_lazily_started_task_driver() {
    #[derive(Clone)]
    struct CountingExecutor {
        starts: Arc<std::sync::atomic::AtomicUsize>,
        runtime: tokio::runtime::Handle,
    }
    impl TaskExecutor for CountingExecutor {
        fn spawn(&self, future: ExecutorFuture) -> Result<(), SchedulerError> {
            self.starts.fetch_add(1, Ordering::Relaxed);
            self.runtime.spawn(future);
            Ok(())
        }
    }
    let owner = RegionScheduler::new(
        RegionRoute {
            id: RegionDomainId::new(1),
            generation: 1,
        },
        0u64,
        SchedulerConfig::new(
            NonZeroUsize::MIN,
            NonZeroUsize::MIN,
            Duration::from_millis(10),
        ),
        NonZeroUsize::new(4096).unwrap(),
    );
    owner
        .step(owner.route(), Some(0), |state, _| *state = 7)
        .unwrap();
    assert!(matches!(
        owner.submit(
            owner.route(),
            TaskRequest::new(owner.domain(), |_| async { Ok(()) })
        ),
        Err(SchedulerError::Backend(_))
    ));
    assert_eq!(owner.retained_bytes(), 0);
    let executor = CountingExecutor {
        starts: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        runtime: tokio::runtime::Handle::current(),
    };
    let mut starts = Vec::new();
    for _ in 0..16 {
        let owner = owner.clone();
        let executor = executor.clone();
        starts.push(tokio::spawn(async move { owner.start_driver(&executor) }));
    }
    for start in starts {
        start.await.unwrap().unwrap();
    }
    assert_eq!(executor.starts.load(Ordering::Relaxed), 1);
    let target = owner.clone();
    let task = owner
        .submit(
            owner.route(),
            TaskRequest::new(owner.domain(), move |_| async move {
                target.step(target.route(), Some(1), |state, _| {
                    *state += 1;
                    *state
                })
            }),
        )
        .unwrap();
    assert_eq!(task.await.unwrap(), 8);
    owner.stop();
    assert!(matches!(
        owner.start_driver(&executor),
        Err(SchedulerError::Stopped)
    ));
    assert_eq!(owner.snapshot().pending(), 0);
    assert_eq!(executor.starts.load(Ordering::Relaxed), 1);
}

#[test]
fn owner_transfer_invalidates_old_routes_without_starting_an_executor() {
    let route = RegionRoute {
        id: RegionDomainId::new(20),
        generation: 1,
    };
    let owner = RegionOwner::new(route, vec![1]);
    let former = owner.clone();
    let revision = owner
        .step(route, None, |state, token| {
            state.push(2);
            token.revision()
        })
        .unwrap();
    owner
        .step(route, Some(revision), |state, _| state.push(3))
        .unwrap();
    assert!(matches!(
        owner.step(route, Some(revision), |state, _| state.push(99)),
        Err(SchedulerError::StaleRegionRevision { .. })
    ));
    let state = owner.retire(route).unwrap();
    let replacement = RegionOwner::new(
        RegionRoute {
            generation: 2,
            ..route
        },
        state,
    );
    assert!(matches!(
        former.step(route, None, |_, _| ()),
        Err(SchedulerError::Stopped)
    ));
    assert!(matches!(
        replacement.step(route, None, |_, _| ()),
        Err(SchedulerError::StaleRegion { .. })
    ));
    assert_eq!(
        replacement
            .step(replacement.route(), None, |state, _| state.clone())
            .unwrap(),
        [1, 2, 3]
    );
}

#[tokio::test]
async fn suspended_operation_excludes_roots_but_admits_its_callback() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let region = start(1, 1, 0, 8, 8192);
        let (entered, waiting) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        let root = region
            .submit_owned(region.route(), 0, move |context| async move {
                entered.send(context).unwrap();
                resume.await.map_err(|_| SchedulerError::Stopped)
            })
            .unwrap();
        let context = waiting.await.unwrap();
        let (started, mut started_rx) = oneshot::channel();
        let next_region = region.clone();
        let next = region
            .submit_owned(region.route(), 0, move |context| async move {
                started.send(()).unwrap();
                next_region.step_in(&context, None, |state, _| *state += 10)
            })
            .unwrap();
        drain_ready(&region).await;
        assert!(matches!(
            started_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(matches!(
            region.step(region.route(), None, |_, _| ()),
            Err(SchedulerError::RegionBusy { .. })
        ));
        assert!(matches!(
            region.retire(region.route()),
            Err(SchedulerError::RegionBusy { .. })
        ));
        region
            .step_in(&context, Some(0), |state, _| *state += 1)
            .unwrap();
        let other = start(2, 1, 0, 2, 8192);
        other
            .submit_owned(other.route(), 0, |_| async { Ok(()) })
            .unwrap()
            .await
            .unwrap();
        release.send(()).unwrap();
        root.await.unwrap();
        next.await.unwrap();
        assert!(matches!(
            region.step_in(&context, None, |_, _| ()),
            Err(SchedulerError::InactiveRegionContext)
        ));
        assert_eq!(
            region
                .step(region.route(), None, |state, _| *state)
                .unwrap(),
            11
        );
        region.stop();
        other.stop();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn matching_routes_do_not_authorize_a_different_owner() {
    let route = RegionRoute {
        id: RegionDomainId::new(42),
        generation: 1,
    };
    let first = RegionOwner::new(route, ());
    let second = RegionOwner::new(route, ());
    first
        .step(route, None, |(), token| {
            assert!(first.owns(&token));
            assert!(!second.owns(&token));
        })
        .unwrap();
    let session = first.begin(route).await.unwrap();
    let context = session.context();
    assert!(matches!(
        second.step_in(&context, None, |(), _| ()),
        Err(SchedulerError::ForeignContext)
    ));
    drop(session);
    let next = first.begin(route).await.unwrap();
    assert!(matches!(
        first.step_in(&context, None, |(), _| ()),
        Err(SchedulerError::InactiveRegionContext)
    ));
    next.step(None, |(), _| ()).unwrap();
}

#[tokio::test]
async fn stopping_owner_wakes_admission_even_while_a_session_is_parked() {
    let route = RegionRoute {
        id: RegionDomainId::new(1),
        generation: 1,
    };
    let owner = RegionOwner::new(route, ());
    let session = owner.begin(route).await.unwrap();
    let mut waiting = Box::pin(owner.begin(route));
    assert!(futures::poll!(&mut waiting).is_pending());
    owner.stop();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap(),
        Err(SchedulerError::Stopped)
    ));
    assert!(matches!(
        session.step(None, |(), _| ()),
        Err(SchedulerError::Stopped)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callbacks_keep_the_region_context_and_do_not_reacquire_the_root() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let region = start(1, 1, 0, 4, 8192);
        let root_region = region.clone();
        region
            .submit_owned(region.route(), 0, move |context| async move {
                assert_eq!(
                    pumpkin_scheduler::RegionContext::current().unwrap().route(),
                    context.route()
                );
                tokio::task::yield_now().await;
                let child_region = root_region.clone();
                let root_task =
                    root_region.submit_callback(&context, 0, move |child| async move {
                        tokio::task::yield_now().await;
                        assert_eq!(
                            pumpkin_scheduler::RegionContext::current().unwrap().route(),
                            child.route()
                        );
                        child_region.step_in(&child, None, |state, _| *state += 1)
                    })?;
                root_task.await?;
                root_region.step_in(&context, None, |state, _| assert_eq!(*state, 1))
            })
            .unwrap()
            .await
            .unwrap();
        assert!(pumpkin_scheduler::RegionContext::current().is_none());
        region.stop();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn suspended_context_is_not_visible_to_unrelated_work() {
    let route = RegionRoute {
        id: RegionDomainId::new(1),
        generation: 1,
    };
    let owner = RegionOwner::new(route, ());
    let session = owner.begin(route).await.unwrap();
    let context = session.context();
    let (_sender, wait) = oneshot::channel::<()>();
    let mut scoped = Box::pin(context.clone().scope(async {
        assert!(pumpkin_scheduler::RegionContext::current().is_some());
        let _ = wait.await;
    }));
    assert!(futures::poll!(&mut scoped).is_pending());
    assert!(pumpkin_scheduler::RegionContext::current().is_none());
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        context.with(|| panic!("callback failed"));
    }));
    assert!(panic.is_err());
    assert!(pumpkin_scheduler::RegionContext::current().is_none());
}

// Hold one region and check which lock the pair tries to acquire first.
// The order can change between test runs.
async fn owners_in_lock_order<S: Send + 'static>(
    a: RegionOwner<S>,
    b: RegionOwner<S>,
) -> (RegionOwner<S>, RegionOwner<S>) {
    let held = b.begin(b.route()).await.unwrap();
    let a_first = {
        let mut pair = Box::pin(a.begin_pair(&b));
        assert!(futures::poll!(&mut pair).is_pending());
        a.has_active_operation()
    };
    drop(held);
    if a_first { (a, b) } else { (b, a) }
}

#[tokio::test]
async fn opposing_transfers_reserve_owners_in_the_same_order() {
    let route = |id| RegionRoute {
        id: RegionDomainId::new(id),
        generation: 1,
    };
    let a = RegionOwner::new(route(1), vec![1u32]);
    let b = RegionOwner::new(route(2), vec![2u32]);
    let (a, b) = owners_in_lock_order(a, b).await;
    let held = b.begin(b.route()).await.unwrap();
    for (from, to) in [(&a, &b), (&b, &a)] {
        let mut transfer = Box::pin(from.begin_pair(to));
        assert!(futures::poll!(&mut transfer).is_pending());
        assert!(a.has_active_operation());
    }
    drop(held);
    tokio::time::timeout(Duration::from_secs(5), async {
        let forward = async {
            let (source, target) = a.begin_pair(&b).await.unwrap();
            tokio::task::yield_now().await;
            source
                .step_with(
                    &target,
                    (None, None),
                    |from, source_token, to, target_token| {
                        assert!(a.owns(&source_token));
                        assert!(b.owns(&target_token));
                        to.push(from.pop().unwrap());
                    },
                )
                .unwrap();
        };
        let backward = async {
            let (source, target) = b.begin_pair(&a).await.unwrap();
            source
                .step_with(&target, (None, None), |from, _, to, _| {
                    to.push(from.pop().unwrap());
                })
                .unwrap();
        };
        futures::join!(forward, backward);
    })
    .await
    .unwrap();
    assert_eq!(a.step(a.route(), None, |state, _| state.len()).unwrap(), 1);
    assert_eq!(b.step(b.route(), None, |state, _| state.len()).unwrap(), 1);
}

#[tokio::test]
async fn transfer_checks_both_revisions_before_changing_either_state() {
    let route = |id| RegionRoute {
        id: RegionDomainId::new(id),
        generation: 1,
    };
    let a = RegionOwner::new(route(1), 1u32);
    let b = RegionOwner::new(route(2), 2u32);
    let (source, target) = a.begin_pair(&b).await.unwrap();
    let called = AtomicBool::new(false);
    for revisions in [(Some(1), None), (Some(0), Some(1))] {
        assert!(matches!(
            source.step_with(&target, revisions, |_, _, _, _| called
                .store(true, Ordering::Relaxed)),
            Err(SchedulerError::StaleRegionRevision { .. })
        ));
    }
    assert!(!called.load(Ordering::Relaxed));
    assert_eq!(source.step(Some(0), |state, _| *state).unwrap(), 1);
    assert_eq!(target.step(Some(0), |state, _| *state).unwrap(), 2);
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = source.step_with(&target, (None, None), |state, _, _, _| {
            *state = 99;
            panic!("transfer failed");
        });
    }));
    assert!(panic.is_err());
    assert!(matches!(
        source.step(None, |_, _| ()),
        Err(SchedulerError::Stopped)
    ));
    assert!(matches!(
        target.step(None, |_, _| ()),
        Err(SchedulerError::Stopped)
    ));
}

#[tokio::test]
async fn cross_region_callback_reuses_its_ancestor_operation() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let a = start(1, 1, 0u64, 8, 16384);
        let b = start(2, 1, 0u64, 8, 16384);
        let ancestor = a.clone();
        let target = b.clone();
        a.submit_owned(a.route(), 0, move |_| async move {
            let back = ancestor.clone();
            target
                .submit_owned(target.route(), 0, move |_| async move {
                    let callback = back.clone();
                    back.submit_owned(back.route(), 0, move |context| async move {
                        callback.step_in(&context, None, |state, _| *state += 1)
                    })?
                    .await
                })?
                .await
        })
        .unwrap()
        .await
        .unwrap();
        assert_eq!(a.step(a.route(), None, |state, _| *state).unwrap(), 1);
        a.stop();
        b.stop();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn opposing_region_roots_report_a_dependency_cycle_instead_of_deadlocking() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let a = start(1, 1, 0u64, 8, 16384);
        let b = start(2, 1, 0u64, 8, 16384);
        let (a_entered, a_ready) = oneshot::channel();
        let (b_entered, b_ready) = oneshot::channel();
        let (release_a, wait_a) = oneshot::channel();
        let (release_b, wait_b) = oneshot::channel();
        let target = b.clone();
        let first = a
            .submit_owned(a.route(), 0, move |_| async move {
                a_entered.send(()).unwrap();
                wait_a.await.unwrap();
                target
                    .submit_owned(target.route(), 0, |_| async { Ok(()) })?
                    .await
            })
            .unwrap();
        let target = a.clone();
        let second = b
            .submit_owned(b.route(), 0, move |_| async move {
                b_entered.send(()).unwrap();
                wait_b.await.unwrap();
                target
                    .submit_owned(target.route(), 0, |_| async { Ok(()) })?
                    .await
            })
            .unwrap();
        a_ready.await.unwrap();
        b_ready.await.unwrap();
        release_a.send(()).unwrap();
        release_b.send(()).unwrap();
        let (first, second) = futures::join!(first.into_future(), second.into_future());
        assert!(matches!(
            (&first, &second),
            (Ok(()), Err(SchedulerError::RegionDependencyCycle { .. }))
                | (Err(SchedulerError::RegionDependencyCycle { .. }), Ok(()))
        ));
        // Failed requests must not leave an edge that blocks later work.
        a.submit_owned(a.route(), 0, move |_| async move {
            b.submit_owned(b.route(), 0, |_| async { Ok(()) })?.await
        })
        .unwrap()
        .await
        .unwrap();
        a.stop();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stopping_either_transfer_owner_cancels_reservation_waits() {
    let route = |id| RegionRoute {
        id: RegionDomainId::new(id),
        generation: 1,
    };
    let a = RegionOwner::new(route(1), ());
    let b = RegionOwner::new(route(2), ());
    let (a, b) = owners_in_lock_order(a, b).await;
    let _a_busy = a.begin(a.route()).await.unwrap();
    let mut transfer = Box::pin(a.begin_pair(&b));
    assert!(futures::poll!(&mut transfer).is_pending());
    b.stop();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), transfer)
            .await
            .unwrap(),
        Err(SchedulerError::Stopped)
    ));
}

#[tokio::test]
async fn retirement_waits_for_the_operation_and_revokes_its_callbacks() {
    let route = RegionRoute {
        id: RegionDomainId::new(1),
        generation: 1,
    };
    let owner = RegionOwner::new(route, vec![1u32]);
    let session = owner.begin(route).await.unwrap();
    let context = session.context();
    let mut retire = Box::pin(owner.retire_when_idle(route));
    assert!(futures::poll!(&mut retire).is_pending());
    session.step(None, |state, _| state.push(2)).unwrap();
    drop(session);
    assert_eq!(retire.await.unwrap(), vec![1, 2]);
    assert!(matches!(
        owner.step_in(&context, None, |_, _| ()),
        Err(SchedulerError::Stopped)
    ));
    assert!(matches!(
        owner.begin(route).await,
        Err(SchedulerError::Stopped)
    ));
}

#[tokio::test]
async fn callback_cannot_reserve_its_existing_owner_again() {
    let route = RegionRoute {
        id: RegionDomainId::new(1),
        generation: 1,
    };
    let owner = RegionOwner::new(route, ());
    let session = owner.begin(route).await.unwrap();
    session
        .context()
        .scope(async {
            assert!(matches!(
                owner.begin(route).await,
                Err(SchedulerError::RegionBusy { .. })
            ));
        })
        .await;
}

#[tokio::test]
async fn direct_operations_reenter_an_ancestor_without_a_task_driver() {
    let a = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(8001),
            generation: 1,
        },
        0u64,
    );
    let b = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(8002),
            generation: 1,
        },
        0u64,
    );
    tokio::time::timeout(
        Duration::from_secs(5),
        a.run(a.route(), |_| async {
            let a = &a;
            let b = &b;
            b.run(b.route(), |b_context| async move {
                b.step_in(&b_context, None, |state, _| *state += 1)?;
                a.run(a.route(), |a_context| async move {
                    a.step_in(&a_context, None, |state, _| *state += 1)
                })
                .await
            })
            .await
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(a.step(a.route(), None, |state, _| *state).unwrap(), 1);
    assert_eq!(b.step(b.route(), None, |state, _| *state).unwrap(), 1);
}

#[tokio::test]
async fn cancelling_a_cpu_caller_keeps_its_region_reserved_until_the_job_ends() {
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};
    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(8003),
            generation: 1,
        },
        0u64,
    );
    let executor = CpuExecutor::shared(CpuWorkClass::Simulation).unwrap();
    let (started, ready) = oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let target = owner.clone();
    let task = tokio::spawn(async move {
        target
            .run_on(target.route(), &executor, move |context| {
                let _ = started.send(());
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
                assert_eq!(
                    pumpkin_scheduler::RegionContext::current().unwrap().route(),
                    context.route()
                );
                Ok(())
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), ready)
        .await
        .unwrap()
        .unwrap();
    task.abort();
    let _ = task.await;
    let still_reserved =
        tokio::time::timeout(Duration::from_millis(25), owner.begin(owner.route()))
            .await
            .is_err();
    release.send(()).unwrap();
    let next = tokio::time::timeout(Duration::from_secs(5), owner.begin(owner.route()))
        .await
        .unwrap()
        .unwrap();
    assert!(still_reserved);
    assert_eq!(next.step(None, |state, _| *state).unwrap(), 0);
}

#[tokio::test]
async fn callback_keeps_its_reservation_after_the_root_returns() {
    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(100),
            generation: 1,
        },
        0u64,
    );
    let session = owner.begin(owner.route()).await.unwrap();
    let context = session.context();
    let callback_owner = owner.clone();
    let (started, ready) = oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let callback = std::thread::spawn(move || {
        callback_owner.invoke(&context, || {
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            callback_owner.step_in(&context, None, |state, _| *state += 1)
        })
    });
    ready.await.unwrap();
    drop(session);
    let mut next = std::pin::pin!(owner.begin(owner.route()));
    let pending = futures::poll!(&mut next).is_pending();
    release.send(()).unwrap();
    let result = callback.join().unwrap();
    assert!(
        pending,
        "a new root overlapped a callback from the previous root"
    );
    result.unwrap().unwrap();
    assert_eq!(
        next.await.unwrap().step(None, |state, _| *state).unwrap(),
        1
    );
}

#[tokio::test]
async fn grouped_callbacks_reuse_each_reserved_owner() {
    let a = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9101),
            generation: 1,
        },
        0u64,
    );
    let b = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9102),
            generation: 1,
        },
        0u64,
    );
    let callback_a = a.clone();
    let callback_b = b.clone();
    RegionOwner::run_group(vec![a.clone(), b.clone()], move |context| async move {
        for owner in [callback_a, callback_b] {
            let reference = &owner;
            let original = context.route();
            owner
                .run(owner.route(), move |selected| async move {
                    reference.step_in(&selected, None, |state, _| *state += 1)?;
                    assert!(selected.contains_route(original));
                    Ok(())
                })
                .await?;
        }
        Ok(())
    })
    .await
    .unwrap();
    for owner in [a, b] {
        let next = owner.begin(owner.route()).await.unwrap();
        assert_eq!(next.step(None, |value, _| *value).unwrap(), 1);
    }
}

#[tokio::test]
async fn inherited_invocations_keep_every_owner_alive_after_cancellation() {
    let a = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9111),
            generation: 1,
        },
        0u64,
    );
    let b = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9112),
            generation: 1,
        },
        0u64,
    );
    let (started, ready) = oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let (finished, done) = oneshot::channel();
    let owners = vec![a.clone(), b.clone()];
    let task = tokio::spawn(async move {
        RegionOwner::run_group(owners, |context| async move {
            let retained = context.retain()?;
            tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
                drop(retained);
                let _ = finished.send(());
            })
            .await
            .unwrap();
            Ok(())
        })
        .await
    });
    ready.await.unwrap();
    task.abort();
    let _ = task.await;
    for owner in [&a, &b] {
        assert!(
            tokio::time::timeout(Duration::from_millis(10), owner.begin(owner.route()))
                .await
                .is_err()
        );
        owner.stop();
        assert!(
            tokio::time::timeout(Duration::from_millis(10), owner.join())
                .await
                .is_err()
        );
    }
    release.send(()).unwrap();
    done.await.unwrap();
    for owner in [a, b] {
        tokio::time::timeout(Duration::from_secs(5), owner.join())
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn stopping_a_group_member_wakes_a_call_waiting_on_another_owner() {
    let owner = |id| {
        RegionOwner::new(
            RegionRoute {
                id: RegionDomainId::new(id),
                generation: 1,
            },
            (),
        )
    };
    let a = owner(9161);
    let b = owner(9162);
    let held = a.begin(a.route()).await.unwrap();
    let group = RegionOwner::run_group(vec![a.clone(), b.clone()], |_| async { Ok(()) });
    tokio::pin!(group);
    assert!(futures::poll!(&mut group).is_pending());
    b.stop();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), group)
            .await
            .unwrap(),
        Err(SchedulerError::Stopped)
    ));
    drop(held);
    assert!(a.begin(a.route()).await.is_ok());
}

#[tokio::test]
async fn a_cpu_group_can_select_each_owner_and_releases_them_together() {
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass, RegionContext};

    let owners = [9163, 9164, 9165].map(|id| {
        RegionOwner::new(
            RegionRoute {
                id: RegionDomainId::new(id),
                generation: 1,
            },
            0u32,
        )
    });
    let executor = CpuExecutor::shared(CpuWorkClass::Simulation).unwrap();
    let members = owners.clone();
    let expired = RegionOwner::run_group_on(owners.to_vec(), &executor, move |context| {
        for owner in members {
            context.with_region(owner.route(), || {
                let selected = RegionContext::current().unwrap();
                owner.step_in(&selected, None, |value, _| *value += 1)
            })??;
        }
        Ok(context)
    })
    .await
    .unwrap();
    for owner in owners {
        assert!(!expired.contains_route(owner.route()));
        assert_eq!(owner.completed_operations(), 1);
        assert_eq!(
            owner.step(owner.route(), None, |value, _| *value).unwrap(),
            1
        );
    }
}

#[tokio::test]
async fn cancelling_group_admission_releases_partial_reservations() {
    let a = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9121),
            generation: 1,
        },
        (),
    );
    let b = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9122),
            generation: 1,
        },
        (),
    );
    let (a, b) = owners_in_lock_order(a, b).await;
    let held = b.begin(b.route()).await.unwrap();
    let mut group = Box::pin(RegionOwner::run_group(
        vec![a.clone(), b.clone()],
        |_| async { Ok(()) },
    ));
    assert!(futures::poll!(&mut group).is_pending());
    assert!(a.has_active_operation());
    drop(group);
    assert!(!a.has_active_operation());
    assert!(b.has_active_operation());
    let _available = tokio::time::timeout(Duration::from_secs(5), a.begin(a.route()))
        .await
        .unwrap()
        .unwrap();
    drop(held);
}

#[tokio::test]
async fn waiting_callback_yields_the_worker_and_wakes_when_execution_resumes() {
    use pumpkin_scheduler::RegionContext;
    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9140),
            generation: 1,
        },
        (),
    );
    let session = owner.begin(owner.route()).await.unwrap();
    let context = session.context();
    let (started, running) = oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let blocking = context.clone();
    let thread = std::thread::spawn(move || {
        blocking.execute(|| {
            started.send(()).unwrap();
            // Keep a broken implementation from hanging the test runner.
            let _ = resume.recv_timeout(Duration::from_secs(3));
        });
    });
    running.await.unwrap();

    let mut cancelled = Box::pin(
        context
            .clone()
            .scope(async { panic!("cancelled callback ran") }),
    );
    assert!(futures::poll!(&mut cancelled).is_pending());
    let route = owner.route();
    let mut callback = std::pin::pin!(context.scope(async {
        assert_eq!(RegionContext::current().unwrap().route(), route);
        owner
            .run(route, |child| async move { Ok(child.route()) })
            .await
    }));
    assert!(futures::poll!(&mut callback).is_pending());
    assert!(RegionContext::current().is_none());
    drop(cancelled);
    release.send(()).unwrap();
    let completed = tokio::time::timeout(Duration::from_secs(3), callback)
        .await
        .unwrap();
    assert_eq!(completed.unwrap(), route);
    thread.join().unwrap();
}

#[tokio::test]
async fn unrelated_operation_cannot_adopt_another_regions_callback() {
    let region = start(1, 1, 0, 4, 8192);
    let other = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(2),
            generation: 1,
        },
        (),
    );
    let session = other.begin(other.route()).await.unwrap();
    let target = region.clone();
    region
        .submit_owned(region.route(), 0, move |context| async move {
            let submitted = session
                .context()
                .execute(|| target.submit_callback(&context, 0, |_| async { Ok(()) }));
            assert!(matches!(submitted, Err(SchedulerError::ForeignContext)));
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    region.stop();
}

#[tokio::test]
async fn queued_work_and_inline_ticks_share_one_region() {
    let region = start(9920, 1, 0, 4, 4096);
    let owner = region.owner();
    let (entered, waiting) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    let task = region
        .submit_owned(region.route(), 0, move |_| async move {
            entered.send(()).unwrap();
            resume.await.unwrap();
            Ok(())
        })
        .unwrap();
    waiting.await.unwrap();
    assert!(
        owner
            .try_run(|_| panic!("tick overlapped queued work"))
            .unwrap()
            .is_none()
    );
    release.send(()).unwrap();
    task.await.unwrap();
    let context = owner.try_run(Clone::clone).unwrap().unwrap();
    assert!(matches!(
        owner.validate_context(&context),
        Err(SchedulerError::InactiveRegionContext)
    ));
    assert_eq!(owner.completed_operations(), 2);
    region.stop();
}

#[test]
fn new_region_work_cannot_overtake_a_waiting_tick() {
    use futures::FutureExt;

    let route = RegionRoute {
        id: RegionDomainId::new(9923),
        generation: 1,
    };
    let owner = RegionOwner::new(route, ());
    let active = owner.begin(route).now_or_never().unwrap().unwrap();
    let mut tick = Box::pin(owner.begin(route));
    assert!(tick.as_mut().now_or_never().is_none());
    drop(active);

    let mut next = std::pin::pin!(owner.begin(route));
    assert!(next.as_mut().now_or_never().is_none());
    assert!(owner.try_run(|_| ()).unwrap().is_none());

    drop(tick);
    assert!(matches!(next.as_mut().now_or_never(), Some(Ok(_))));
}

#[test]
fn panicking_inline_tick_stops_the_region() {
    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9921),
            generation: 1,
        },
        (),
    );
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        owner.try_run(|_| panic!("tick interrupted"))
    }));
    assert!(result.is_err());
    assert!(!owner.has_active_operation());
    assert!(matches!(
        owner.try_run(|_| ()),
        Err(SchedulerError::Stopped)
    ));
    assert_eq!(owner.completed_operations(), 1);
}

#[test]
fn an_expired_inline_context_cannot_access_a_later_turn() {
    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9922),
            generation: 1,
        },
        (),
    );
    owner
        .try_run(|_| assert!(owner.has_active_operation()))
        .unwrap()
        .unwrap();
    assert!(!owner.has_active_operation());
    let (old, retained) = owner
        .try_run(|context| (context.clone(), context.retain().unwrap()))
        .unwrap()
        .unwrap();
    assert!(owner.try_run(|_| ()).unwrap().is_none());
    owner.validate_context(&old).unwrap();
    assert!(owner.has_active_operation());
    drop(retained);
    assert!(!owner.has_active_operation());

    for _ in 0..2 {
        owner
            .try_run(|current| {
                owner.validate_context(current).unwrap();
                assert!(!old.contains_route(owner.route()));
                assert!(matches!(
                    old.retain(),
                    Err(SchedulerError::InactiveRegionContext)
                ));
                assert!(matches!(
                    owner.step_in(&old, None, |(), _| ()),
                    Err(SchedulerError::InactiveRegionContext)
                ));
            })
            .unwrap()
            .unwrap();
    }
    assert_eq!(owner.completed_operations(), 4);
}

#[tokio::test]
async fn retaining_a_selected_region_keeps_the_entire_group_alive() {
    use pumpkin_scheduler::RegionContext;

    let owners: Vec<_> = (10_000..10_256)
        .map(|id| {
            RegionOwner::new(
                RegionRoute {
                    id: RegionDomainId::new(id),
                    generation: 1,
                },
                (),
            )
        })
        .collect();
    let routes = [owners[0].route(), owners[1].route()];
    let (group, nested) = RegionOwner::run_group(owners.clone(), |context| async move {
        let peer = routes
            .into_iter()
            .find(|route| *route != context.route())
            .unwrap();
        let group = context.retain()?;
        let nested = context.with_region(peer, || RegionContext::current().unwrap().retain())??;
        Ok((group, nested))
    })
    .await
    .unwrap();

    drop(group);
    assert!(owners.iter().all(RegionOwner::is_busy));
    assert!(owners.iter().all(RegionOwner::has_active_operation));
    let mut idle = std::pin::pin!(owners[0].wait_until_idle());
    assert!(futures::poll!(&mut idle).is_pending());
    owners[0].stop();
    assert!(owners[0].has_active_operation());
    drop(nested);
    assert!(futures::poll!(&mut idle).is_ready());
    for owner in &owners {
        assert!(!owner.has_active_operation());
        assert!(!owner.is_busy());
        assert_eq!(owner.completed_operations(), 1);
    }
}

#[tokio::test]
async fn nested_session_waits_participate_in_cycle_detection() {
    let owner = |id| {
        RegionOwner::new(
            RegionRoute {
                id: RegionDomainId::new(id),
                generation: 1,
            },
            (),
        )
    };
    let a = owner(1);
    let b = owner(2);
    let first = a.begin(a.route()).await.unwrap();
    let second = b.begin(b.route()).await.unwrap();
    let mut pending = Box::pin(first.context().scope(b.begin(b.route())));
    assert!(futures::poll!(&mut pending).is_pending());
    let mut reverse = Box::pin(second.context().scope(a.begin(a.route())));
    assert!(matches!(
        futures::poll!(&mut reverse),
        std::task::Poll::Ready(Err(SchedulerError::RegionDependencyCycle { .. }))
    ));
    drop(pending);
    drop(second);
    assert!(b.begin(b.route()).await.is_ok());
}

#[tokio::test]
async fn idle_waits_reject_self_and_indirect_cycles() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    let second = b.owner().begin(b.route()).await.unwrap();

    let mut own = std::pin::pin!(first.context().scope(a.owner().wait_until_idle()));
    assert!(matches!(
        futures::poll!(&mut own),
        std::task::Poll::Ready(Err(SchedulerError::RegionDependencyCycle { .. }))
    ));

    let mut wait = Box::pin(first.context().scope(b.owner().wait_until_idle()));
    assert!(futures::poll!(&mut wait).is_pending());
    let mut reverse = Box::pin(second.context().scope(a.owner().begin(a.route())));
    assert!(matches!(
        futures::poll!(&mut reverse),
        std::task::Poll::Ready(Err(SchedulerError::RegionDependencyCycle { .. }))
    ));
    drop(second);
    assert!(matches!(
        futures::poll!(&mut wait),
        std::task::Poll::Ready(Ok(()))
    ));
}

#[tokio::test]
async fn a_pending_join_blocks_a_reverse_dependency_only_until_cancelled() {
    use futures::FutureExt;

    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    let second = b.owner().begin(b.route()).await.unwrap();
    let _invocation = second.context().retain().unwrap();
    let reverse = || {
        second
            .context()
            .scope(a.owner().begin(a.route()))
            .now_or_never()
    };

    let mut join = Box::pin(first.context().scope(b.owner().join()));
    assert!(futures::poll!(&mut join).is_pending());
    assert!(matches!(
        reverse(),
        Some(Err(SchedulerError::RegionDependencyCycle { .. }))
    ));
    drop(join);
    assert!(reverse().is_none());
}

#[tokio::test]
async fn nested_session_reuses_the_callers_reservation() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let mut nested = std::pin::pin!(a.run(0, |_| async {
        let session = b.owner().begin(b.route()).await?;
        session
            .context()
            .scope(async {
                assert!(matches!(
                    a.owner().begin(a.route()).await,
                    Err(SchedulerError::RegionBusy { .. })
                ));
                a.run_sync(0, |context| {
                    a.step_in(context, None, |value, _| *value += 1)
                })
                .await?
            })
            .await
    }));
    assert!(matches!(
        futures::poll!(&mut nested),
        std::task::Poll::Ready(Ok(()))
    ));
    assert_eq!(a.owner().completed_operations(), 1);
}

#[tokio::test]
async fn a_started_child_keeps_its_reservation_when_the_root_returns() {
    let region = start(1, 1, 0, 3, 8192);
    let target = region.clone();
    let (entered, started) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    let root = region
        .submit_owned(region.route(), 0, move |parent| async move {
            let child = target.clone();
            let handle = target.submit_callback(&parent, 0, move |context| async move {
                entered.send(()).unwrap();
                resume.await.unwrap();
                child.step_in(&context, None, |state, _| *state += 1)?;
                let nested = child.clone();
                child
                    .submit_owned(child.route(), 0, move |context| async move {
                        nested.step_in(&context, None, |state, _| *state += 1)
                    })?
                    .await
            })?;
            started.await.unwrap();
            Ok(handle)
        })
        .unwrap();
    let child = root.await.unwrap();
    assert!(region.owner().try_run(|_| ()).unwrap().is_none());
    release.send(()).unwrap();
    child.await.unwrap();
    assert_eq!(
        region
            .step(region.route(), None, |state, _| *state)
            .unwrap(),
        2
    );
}

#[tokio::test]
async fn owner_shutdown_cancels_parked_tasks_and_releases_their_budget() {
    for retire in [false, true] {
        let region = start(1, 1, 0, 1, 4096);
        let (entered, started) = oneshot::channel();
        let task = region
            .submit(
                region.route(),
                TaskRequest::new(region.domain(), move |_| async {
                    entered.send(()).unwrap();
                    std::future::pending::<Result<(), SchedulerError>>().await
                }),
            )
            .unwrap();
        started.await.unwrap();
        if retire {
            region
                .owner()
                .begin(region.route())
                .await
                .unwrap()
                .retire()
                .unwrap();
        } else {
            region.owner().stop();
        }
        assert_eq!(region.retained_bytes(), 0);
        assert!(matches!(task.await, Err(SchedulerError::Stopped)));
    }
}

#[tokio::test]
async fn shutdown_waits_for_each_running_root_poll() {
    use futures::FutureExt;

    fn stop_during_poll(owner: &RegionOwner<u64>) {
        std::thread::scope(|threads| {
            threads.spawn(|| {
                owner.stop();
                assert!(owner.join().now_or_never().is_none());
            });
        });
    }

    let direct = start(1, 1, 0, 1, 4096);
    direct
        .owner()
        .run(direct.route(), |_| {
            stop_during_poll(direct.owner());
            std::future::ready(Ok(()))
        })
        .await
        .unwrap();
    assert!(matches!(direct.owner().join().now_or_never(), Some(Ok(()))));

    let inline = start(2, 1, 0, 1, 4096);
    inline
        .run(0, |_| async {
            tokio::task::yield_now().await;
            stop_during_poll(inline.owner());
            Ok(())
        })
        .await
        .unwrap();
    assert!(matches!(inline.owner().join().now_or_never(), Some(Ok(()))));

    let queued = start(3, 1, 0, 1, 4096);
    let owner = queued.owner().clone();
    queued
        .submit_owned(queued.route(), 0, move |_| async move {
            stop_during_poll(&owner);
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    assert!(matches!(queued.owner().join().now_or_never(), Some(Ok(()))));
}

#[tokio::test]
async fn shutdown_drains_suspended_roots_without_resuming_user_code() {
    use futures::FutureExt;

    let region = start(1, 1, 0, 1, 4096);
    let mut root = std::pin::pin!(region.run::<(), _, _>(0, |_| async {
        tokio::task::yield_now().await;
        panic!("resumed after shutdown")
    }));
    assert!(futures::poll!(&mut root).is_pending());
    region.owner().stop();
    assert!(region.owner().join().now_or_never().is_none());
    assert!(matches!(
        futures::poll!(&mut root),
        std::task::Poll::Ready(Err(SchedulerError::Stopped))
    ));
    assert!(matches!(region.owner().join().now_or_never(), Some(Ok(()))));
}

#[tokio::test]
async fn cancelling_a_parked_root_runs_cleanup_in_its_reservation_before_join() {
    use futures::FutureExt;
    use pumpkin_scheduler::RegionContext;

    struct Cleanup<'a>(&'a RegionOwner<u64>, &'a AtomicBool);

    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            assert_eq!(RegionContext::current().unwrap().route(), self.0.route());
            assert!(RegionContext::with_optional(None, || self.0.join().now_or_never()).is_none());
            self.1.store(true, Ordering::Release);
        }
    }

    let region = start(1, 1, 0, 1, 4096);
    let dropped = AtomicBool::new(false);
    let mut root = Box::pin(region.owner().run::<(), _, _>(region.route(), |_| async {
        let _cleanup = Cleanup(region.owner(), &dropped);
        std::future::pending().await
    }));
    assert!(futures::poll!(&mut root).is_pending());
    region.owner().stop();
    drop(root);
    assert!(dropped.load(Ordering::Acquire));
    assert!(matches!(region.owner().join().now_or_never(), Some(Ok(()))));
}

struct CheckCleanupRoute(RegionRoute);

impl Drop for CheckCleanupRoute {
    fn drop(&mut self) {
        assert_eq!(
            pumpkin_scheduler::RegionContext::current().unwrap().route(),
            self.0
        );
    }
}

#[tokio::test]
async fn stopping_a_parked_callback_runs_cleanup_in_its_reservation() {
    let region = start(1, 1, 0, 2, 8192);
    let target = region.clone();
    let (entered, started) = oneshot::channel();
    let child = region
        .submit_owned(region.route(), 0, move |parent| async move {
            let child = target.submit_callback(&parent, 0, move |context| async move {
                let _cleanup = CheckCleanupRoute(context.route());
                entered.send(()).unwrap();
                std::future::pending::<Result<(), SchedulerError>>().await
            })?;
            started.await.unwrap();
            Ok(child)
        })
        .unwrap()
        .await
        .unwrap();
    region.stop();
    assert!(matches!(child.await, Err(SchedulerError::Stopped)));
}

#[tokio::test]
async fn stopping_wakes_a_root_waiting_for_an_unrelated_event() {
    let region = start(1, 1, 0, 1, 4096);
    let owner = region.owner().clone();
    let (started, ready) = oneshot::channel();
    let root = tokio::spawn(async move {
        owner
            .run::<(), _, _>(owner.route(), |_| async move {
                started.send(()).unwrap();
                std::future::pending().await
            })
            .await
    });
    ready.await.unwrap();
    region.owner().stop();
    tokio::time::timeout(Duration::from_secs(5), region.owner().join())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(root.await, Ok(Err(SchedulerError::Stopped))));
}

#[tokio::test]
async fn panicking_after_an_owned_step_stops_the_region_and_its_queue() {
    let region = start(1, 1, 0, 2, 8192);
    let parked = region
        .submit(
            region.route(),
            TaskRequest::new(region.domain(), |_| {
                std::future::pending::<Result<(), SchedulerError>>()
            }),
        )
        .unwrap();
    let owner = region.owner().clone();
    let task = region
        .submit_owned::<(), _, _>(region.route(), 0, move |context| async move {
            owner.step_in(&context, None, |value, _| *value = 1)?;
            tokio::task::yield_now().await;
            panic!("interrupted after a successful state change")
        })
        .unwrap();
    assert!(matches!(
        task.await,
        Err(SchedulerError::TaskPanicked { .. })
    ));
    assert!(!region.owner().is_active());
    assert!(matches!(parked.await, Err(SchedulerError::Stopped)));
}

#[tokio::test]
async fn a_panicking_reentrant_poll_invalidates_the_owner_even_if_caught() {
    use futures::FutureExt;
    use std::panic::AssertUnwindSafe;

    let region = start(1, 1, 0, 1, 4096);
    region
        .run(0, |_| async {
            let nested = region.owner().run::<(), _, _>(region.route(), |_| async {
                panic!("reentrant callback failed")
            });
            assert!(AssertUnwindSafe(nested).catch_unwind().await.is_err());
            assert!(!region.owner().is_active());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_worker_can_select_a_region_while_its_caller_yields_the_permit() {
    let region = start(1, 1, 0, 1, 4096);
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::scope(|threads| {
        let result = region.owner().try_run(|context| {
            let context = context.clone();
            threads.spawn(move || {
                let _ = send.send(context.with_region(context.route(), || ()));
            });
            pumpkin_scheduler::RegionContext::suspend_execution(|| {
                receive.recv_timeout(Duration::from_secs(5))
            })
        });
        assert!(matches!(result.unwrap().unwrap(), Ok(Ok(()))));
    });
}

#[tokio::test]
async fn a_queued_root_cannot_select_a_stopped_ancestor() {
    use futures::FutureExt;

    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let session = a.owner().begin(a.route()).await.unwrap();
    let owner = a.owner().clone();
    let task = session
        .context()
        .with(|| {
            b.submit_owned(b.route(), 0, move |context| async move {
                owner.stop();
                assert!(matches!(owner.join().now_or_never(), Some(Ok(()))));
                context.with_region(owner.route(), || panic!("entered a stopped owner"))
            })
        })
        .unwrap();
    assert!(matches!(task.await, Err(SchedulerError::Stopped)));
}

#[tokio::test]
async fn a_caught_panic_stops_the_region_selected_for_a_partial_update() {
    use pumpkin_scheduler::RegionContext;

    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    a.run(0, |_| async {
        let a = &a;
        b.run(0, |context| async move {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                context.with_region(a.route(), || {
                    let selected = RegionContext::current().unwrap();
                    a.step_in(&selected, None, |state, _| *state = 42).unwrap();
                    panic!("interrupted after the first write");
                })
            }));
            assert!(result.is_err());
            assert!(!a.owner().is_active());
            assert_eq!(RegionContext::current().unwrap().route(), context.route());
            Ok(())
        })
        .await
    })
    .await
    .unwrap();
    assert!(b.owner().is_active());
}

#[tokio::test]
async fn queued_work_can_reenter_a_live_ancestor_after_its_submitter_returns() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let c = start(3, 1, 0, 1, 4096);
    let target = a.owner().clone();
    let submitter = b.route();

    a.run(0, |_| async {
        let task = b
            .run(0, |_| async {
                c.submit_owned(c.route(), 0, move |context| async move {
                    assert!(!context.contains_route(submitter));
                    target.run(target.route(), |_| async { Ok(()) }).await
                })
            })
            .await?;
        task.await
    })
    .await
    .unwrap();
    assert_eq!(a.owner().completed_operations(), 1);
}

#[tokio::test]
async fn cancelling_a_borrowed_wait_removes_its_dependency_and_keeps_the_result() {
    use futures::FutureExt;

    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    let second = b.owner().begin(b.route()).await.unwrap();
    let mut task = b.submit_owned(b.route(), 0, |_| async { Ok(42) }).unwrap();
    let reverse = || {
        second
            .context()
            .scope(a.owner().begin(a.route()))
            .now_or_never()
    };
    first
        .context()
        .scope(async {
            tokio::select! {
                biased;
                _ = &mut task => panic!("the target is still reserved"),
                () = async {
                    assert!(matches!(reverse(), Some(Err(SchedulerError::RegionDependencyCycle { .. }))));
                } => {}
            }
        })
        .await;

    assert!(reverse().is_none());
    drop(second);
    assert_eq!(task.await.unwrap(), 42);
}

#[tokio::test]
async fn dropping_a_pending_handle_removes_the_wait_without_cancelling_the_task() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 2, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    let second = b.owner().begin(b.route()).await.unwrap();
    let (complete, completed) = oneshot::channel();
    let task = first
        .context()
        .with(|| {
            b.submit_owned(b.route(), 0, move |_| async move {
                complete.send(()).unwrap();
                Ok(())
            })
        })
        .unwrap();
    let mut wait = Box::pin(first.context().scope(task));
    assert!(futures::poll!(&mut wait).is_pending());
    drop(wait);

    let mut reverse = Box::pin(second.context().scope(a.owner().begin(a.route())));
    assert!(futures::poll!(&mut reverse).is_pending());
    drop(first);
    reverse.await.unwrap();
    drop(second);
    completed.await.unwrap();
}

#[tokio::test]
async fn only_a_pending_wait_on_an_owned_task_can_close_a_cycle() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 2, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    let second = b.owner().begin(b.route()).await.unwrap();
    let task = b.submit_owned(b.route(), 0, |_| async { Ok(()) }).unwrap();
    let mut wait = Box::pin(first.context().scope(task));
    assert!(futures::poll!(&mut wait).is_pending());
    let mut reverse = Box::pin(second.context().scope(a.owner().begin(a.route())));
    assert!(matches!(
        futures::poll!(&mut reverse),
        std::task::Poll::Ready(Err(SchedulerError::RegionDependencyCycle { .. }))
    ));
    drop(second);
    // Finish the queued operation without polling its handle again.
    drain_ready(&b).await;
    let later = b.owner().begin(b.route()).await.unwrap();
    let mut reverse = Box::pin(later.context().scope(a.owner().begin(a.route())));
    assert!(futures::poll!(&mut reverse).is_pending());
    wait.await.unwrap();
}

#[tokio::test]
async fn waiting_on_a_callback_tracks_regions_acquired_after_submission() {
    let a = start(1, 1, 0, 3, 8192);
    let b = start(2, 1, 0, 1, 4096);
    let target = a.clone();
    let requested = b.clone();
    let root = a
        .submit_owned(a.route(), 0, move |parent| async move {
            let local = target.submit_callback(&parent, 0, |_| async { Ok(()) })?;
            let needs_b = target.submit_callback(&parent, 0, move |_| async move {
                requested.run(0, |_| async { Ok(()) }).await
            })?;
            b.run(0, |_| async move {
                local.await?;
                assert!(matches!(
                    needs_b.await,
                    Err(SchedulerError::RegionDependencyCycle { .. })
                ));
                Ok(())
            })
            .await
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), root)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_detached_child_does_not_block_its_parent_callback() {
    let a = start(1, 1, 0, 3, 128 * 1024);
    let b = start(2, 1, 0, 1, 4096);
    let target = a.clone();
    let nested = a.clone();
    let requested = b.clone();
    let (blocked, waiting) = oneshot::channel();
    let (resume, resumed) = oneshot::channel();
    let (finish, finished) = oneshot::channel();
    let root = a
        .submit_owned(a.route(), 0, move |parent| async move {
            let callback = target.submit_callback(&parent, 0, move |context| async move {
                let child = nested.submit_callback(&context, 0, move |_| async move {
                    let mut request = std::pin::pin!(requested.run(0, |_| async { Ok(()) }));
                    assert!(futures::poll!(&mut request).is_pending());
                    blocked.send(()).unwrap();
                    request.await?;
                    finish.send(()).unwrap();
                    Ok(())
                })?;
                drop(child);
                resumed.await.unwrap();
                Ok(())
            })?;
            b.run(0, |_| async move {
                waiting.await.unwrap();
                resume.send(()).unwrap();
                callback.await
            })
            .await
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        root.await.unwrap();
        finished.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_independent_wait_on_a_started_callback_detects_a_cycle() {
    let a = start(1, 1, 0, 3, 8192);
    let b = start(2, 1, 0, 1, 4096);
    let second = b.owner().begin(b.route()).await.unwrap();
    let (entered, started) = oneshot::channel();
    let target = a.clone();
    let mut child = a
        .submit_owned(a.route(), 0, move |parent| async move {
            let child = target.submit_callback(&parent, 0, move |_| async move {
                entered.send(()).unwrap();
                b.owner().begin(b.route()).await?;
                Ok(())
            })?;
            started.await.unwrap();
            Ok(child)
        })
        .unwrap()
        .await
        .unwrap();
    for _ in 0..2 {
        let mut wait = std::pin::pin!(second.context().scope(&mut child));
        assert!(matches!(
            futures::poll!(&mut wait),
            std::task::Poll::Ready(Err(SchedulerError::RegionDependencyCycle { .. }))
        ));
    }
    drop(second);
    child.await.unwrap();
    a.owner().wait_until_idle().await.unwrap();
}

#[tokio::test]
async fn detaching_a_task_also_removes_transitive_dependencies() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let c = start(3, 1, 0, 1, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    let third = c.owner().begin(c.route()).await.unwrap();
    let (entered, started) = oneshot::channel();
    let task = first
        .context()
        .with(|| {
            b.submit_owned(b.route(), 0, move |_| async move {
                entered.send(()).unwrap();
                c.owner().begin(c.route()).await?;
                Ok(())
            })
        })
        .unwrap();
    let mut wait = Box::pin(first.context().scope(task));
    assert!(futures::poll!(&mut wait).is_pending());
    started.await.unwrap();
    drop(wait);
    let mut reverse = Box::pin(third.context().scope(a.owner().begin(a.route())));
    assert!(futures::poll!(&mut reverse).is_pending());
    drop(first);
    reverse.await.unwrap();
    drop(third);
    b.owner().wait_until_idle().await.unwrap();
}

#[tokio::test]
async fn a_failed_wait_cannot_start_a_queued_mutation_later() {
    let a = start(1, 1, 0, 2, 8192);
    let b = start(2, 1, 0, 1, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    let second = b.owner().begin(b.route()).await.unwrap();
    let mut wait = Box::pin(first.context().scope(b.owner().begin(b.route())));
    assert!(futures::poll!(&mut wait).is_pending());
    let target = a.clone();
    let task = a
        .submit_owned(a.route(), 0, move |context| async move {
            target.step_in(&context, None, |state, _| *state += 1)
        })
        .unwrap();
    drain_ready(&a).await;
    assert!(matches!(
        second.context().scope(task).await,
        Err(SchedulerError::RegionDependencyCycle { .. })
    ));
    // A is still reserved. Rejection must wake the parked job to free its slot.
    drain_ready(&a).await;
    assert_eq!(a.retained_bytes(), 0);
    drop(wait);
    drop(first);
    drop(second);
    assert_eq!(a.step(a.route(), None, |state, _| *state).unwrap(), 0);
}

#[tokio::test]
async fn a_caught_synchronous_callback_panic_invalidates_its_session() {
    let region = start(1, 1, 0, 1, 4096);
    let session = region.owner().begin(region.route()).await.unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session.context().execute(|| {
            session.step(None, |value, _| *value = 1).unwrap();
            panic!("interrupted after the state change");
        });
    }));
    assert!(result.is_err());
    assert!(!region.owner().is_active());
}

#[tokio::test]
async fn a_cpu_job_cannot_join_an_ancestor_retained_through_a_queued_root() {
    use futures::FutureExt;
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};

    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 8192);
    let first = a.owner().begin(a.route()).await.unwrap();
    let worker = b.owner().clone();
    let task = first
        .context()
        .with(|| {
            b.submit_owned(b.route(), 0, move |_| async move {
                let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
                worker
                    .run_on(worker.route(), &executor, move |_| {
                        a.owner().stop();
                        Ok(a.owner().join().now_or_never())
                    })
                    .await
            })
        })
        .unwrap();
    assert!(matches!(
        task.await.unwrap(),
        Some(Err(SchedulerError::RegionDependencyCycle { .. }))
    ));
}

#[tokio::test]
async fn a_callback_cannot_wait_for_an_ancestor_it_retains() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 2, 8192);
    let first = a.owner().begin(a.route()).await.unwrap();
    let target = b.clone();
    let task = first
        .context()
        .with(|| {
            b.submit_owned(b.route(), 0, move |context| async move {
                target
                    .submit_callback(&context, 0, move |_| async move {
                        let mut idle = std::pin::pin!(a.owner().wait_until_idle());
                        assert!(matches!(
                            futures::poll!(&mut idle),
                            std::task::Poll::Ready(Err(
                                SchedulerError::RegionDependencyCycle { .. }
                            ))
                        ));
                        a.owner().stop();
                        let mut join = std::pin::pin!(a.owner().join());
                        assert!(matches!(
                            futures::poll!(&mut join),
                            std::task::Poll::Ready(Err(
                                SchedulerError::RegionDependencyCycle { .. }
                            ))
                        ));
                        Ok(())
                    })?
                    .await
            })
        })
        .unwrap();
    // There is no pending A to B edge. The callback itself holds A alive.
    task.await.unwrap();
    drop(first);
}

#[tokio::test]
async fn retaining_a_borrowed_ancestor_prevents_waiting_for_its_shutdown() {
    use futures::FutureExt;
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    first
        .context()
        .with(|| {
            b.submit_owned(b.route(), 0, move |context| async move {
                let retained = context.retain()?;
                a.owner().stop();
                assert!(matches!(
                    a.owner().join().now_or_never(),
                    Some(Err(SchedulerError::RegionDependencyCycle { .. }))
                ));
                drop(retained);
                a.owner().join().await
            })
        })
        .unwrap()
        .await
        .unwrap();
}

#[tokio::test]
async fn invoking_a_saved_ancestor_keeps_the_current_caller_reachable() {
    use pumpkin_scheduler::RegionContext;

    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let (a, b) = (a.owner(), b.owner());
    a.run(a.route(), |saved| async move {
        b.run(b.route(), |_| async move {
            let check = || {
                let current = RegionContext::current().unwrap();
                assert_eq!(current.route(), a.route());
                current.with_region(b.route(), || {
                    assert_eq!(RegionContext::current().unwrap().route(), b.route());
                })
            };
            a.invoke(&saved, check)??;
            a.step_in(&saved, None, |_, _| check())?
        })
        .await
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn retaining_an_ancestor_rejects_a_cycle_with_a_pending_wait() {
    use futures::FutureExt;

    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    let mut task = a.submit_owned(a.route(), 0, |_| async { Ok(()) }).unwrap();
    first
        .context()
        .with(|| {
            b.submit_owned(b.route(), 0, move |context| async move {
                let invocation = first.context().retain()?;
                for mut wait in [
                    a.owner().wait_until_idle().boxed(),
                    a.owner().join().boxed(),
                    (&mut task).into_future().boxed(),
                ] {
                    assert!(futures::poll!(&mut wait).is_pending());
                    assert!(matches!(
                        context.retain(),
                        Err(SchedulerError::RegionDependencyCycle { .. })
                    ));
                }
                drop(context.retain()?);
                drop(invocation);
                drop(first);
                task.await
            })
        })
        .unwrap()
        .await
        .unwrap();
}

#[tokio::test]
async fn releasing_a_borrowed_ancestor_removes_only_its_pending_dependency() {
    use futures::FutureExt;

    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let c = start(3, 1, 0, 1, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    let third = c.owner().begin(c.route()).await.unwrap();
    let (signal, waiting) = oneshot::channel();
    let task = first
        .context()
        .with(|| {
            b.submit_owned(b.route(), 0, move |context| async move {
                let retained = context.retain()?;
                let mut idle = std::pin::pin!(c.owner().wait_until_idle());
                assert!(futures::poll!(&mut idle).is_pending());
                drop(retained);
                signal.send(()).unwrap();
                idle.await
            })
        })
        .unwrap();
    waiting.await.unwrap();
    assert!(
        third
            .context()
            .scope(a.owner().begin(a.route()))
            .now_or_never()
            .is_none()
    );
    assert!(matches!(
        third
            .context()
            .scope(b.owner().begin(b.route()))
            .now_or_never(),
        Some(Err(SchedulerError::RegionDependencyCycle { .. }))
    ));
    drop(third);
    task.await.unwrap();
    drop(first);
}

#[tokio::test]
async fn shutdown_waits_for_self_selection_and_rejects_new_steps() {
    use futures::FutureExt;
    let a = start(1, 1, 0, 1, 4096);
    let session = a.owner().begin(a.route()).await.unwrap();
    let context = session.context();
    let (entered, ready) = std::sync::mpsc::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    std::thread::scope(|threads| {
        threads.spawn(|| {
            context
                .with_region(a.route(), move || {
                    entered.send(()).unwrap();
                    let _ = wait.recv_timeout(Duration::from_secs(5));
                })
                .unwrap();
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        a.owner().stop();
        assert!(a.owner().join().now_or_never().is_none());
        resume.send(()).unwrap();
    });
    a.owner().join().await.unwrap();
    assert!(matches!(
        context.with_region(a.route(), || panic!("entered after shutdown")),
        Err(SchedulerError::Stopped)
    ));
}

#[tokio::test]
async fn transfer_callbacks_can_reenter_either_session_in_both_orders() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    for (from, to) in [(a.owner(), b.owner()), (b.owner(), a.owner())] {
        let (source, target) = from.begin_pair(to).await.unwrap();
        for (session, peer) in [(&source, to), (&target, from)] {
            let update = peer.run(peer.route(), |context| async move {
                peer.step_in(&context, None, |state, _| *state += 1)
            });
            let mut callback = std::pin::pin!(session.context().scope(update));
            assert!(matches!(
                futures::poll!(&mut callback),
                std::task::Poll::Ready(Ok(()))
            ));
            assert!(session.context().contains_route(peer.route()));
        }
        drop(target);
        assert!(!source.context().contains_route(to.route()));
        let next = source.context().scope(to.begin(to.route())).await.unwrap();
        assert!(next.step(None, |state, _| *state).unwrap() > 0);
    }
}

#[tokio::test]
async fn a_selected_peer_can_reacquire_a_released_transfer_session() {
    use pumpkin_scheduler::RegionContext;

    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let (source, target) = a.owner().begin_pair(b.owner()).await.unwrap();
    let selected = source
        .context()
        .with_region(b.route(), || RegionContext::current().unwrap())
        .unwrap();
    drop(source);
    selected
        .clone()
        .scope(a.owner().begin(a.route()))
        .await
        .unwrap();
    drop(target);
    assert!(matches!(
        selected.scope(a.owner().begin(a.route())).await,
        Err(SchedulerError::InactiveRegionContext)
    ));
}

#[tokio::test]
async fn a_parked_single_region_group_releases_its_callers_transfer_peer() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let (source, target) = a.owner().begin_pair(b.owner()).await.unwrap();
    let mut group = std::pin::pin!(
        source
            .context()
            .scope(RegionOwner::run_group(vec![a.owner().clone()], |_| {
                std::future::pending::<Result<(), SchedulerError>>()
            },))
    );
    assert!(futures::poll!(&mut group).is_pending());
    drop(target);
    assert!(!b.owner().is_busy());
}

#[tokio::test]
async fn an_expired_callback_cannot_submit_a_new_root() {
    let region = start(1, 1, 0, 1, 4096);
    let session = region.owner().begin(region.route()).await.unwrap();
    let context = session.context();
    drop(session);

    let submission = context.with(|| region.submit_owned(region.route(), 0, |_| async { Ok(()) }));
    assert!(matches!(
        submission,
        Err(SchedulerError::InactiveRegionContext)
    ));
}

#[tokio::test]
async fn a_panic_stops_the_peer_even_when_the_first_queue_owns_its_last_session() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let (source, target) = a.owner().begin_pair(b.owner()).await.unwrap();
    let task = a
        .submit(
            a.route(),
            TaskRequest::new(a.domain(), move |_| async move {
                let _target = target;
                std::future::pending::<Result<(), SchedulerError>>().await
            }),
        )
        .unwrap();

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        source.context().execute(|| panic!("partial transfer"));
    }));
    assert!(result.is_err());
    assert!(matches!(task.await, Err(SchedulerError::Stopped)));
    assert!(!a.owner().is_active());
    assert!(!b.owner().is_active());
}

#[tokio::test]
async fn a_panicking_transfer_stops_both_queues_and_releases_retained_callbacks() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let (source, target) = a.owner().begin_pair(b.owner()).await.unwrap();
    // Cancelling either task needs the other owner's state lock.
    let park = |region: &RegionScheduler<u64>, peer: &pumpkin_scheduler::RegionSession<u64>| {
        let guard = peer.context().retain().unwrap();
        region
            .submit(
                region.route(),
                TaskRequest::new(region.domain(), move |_| async move {
                    let _guard = guard;
                    std::future::pending::<Result<(), SchedulerError>>().await
                }),
            )
            .unwrap()
    };
    let left = park(&a, &target);
    let right = park(&b, &source);
    let (completed, result) = std::sync::mpsc::channel();
    let transfer = std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = source.step_with(&target, (None, None), |_, _, _, _| {
                panic!("transfer failed")
            });
        }));
        completed.send(outcome.is_err()).unwrap();
    });
    assert!(result.recv_timeout(Duration::from_secs(5)).unwrap());
    transfer.join().unwrap();
    assert_eq!(a.retained_bytes(), 0);
    assert_eq!(b.retained_bytes(), 0);
    for task in [left, right] {
        assert!(matches!(task.await, Err(SchedulerError::Stopped)));
    }
}

#[tokio::test]
async fn ambiguous_routes_are_rejected_for_groups_and_transfers() {
    let a = start(1, 1, 0, 1, 4096);
    let alias = RegionOwner::new(a.route(), 1);
    let b = start(2, 1, 0, 1, 4096);
    let owners = vec![a.owner().clone(), b.owner().clone(), alias.clone()];
    assert!(matches!(
        RegionOwner::run_group(owners.clone(), |_| async { Ok(()) }).await,
        Err(SchedulerError::DuplicateRegionOwner)
    ));
    assert!(matches!(
        a.owner().begin_pair(&alias).await,
        Err(SchedulerError::DuplicateRegionOwner)
    ));
    assert!(owners.iter().all(|owner| owner.completed_operations() == 0));
    let source = a.owner().begin(a.route()).await.unwrap();
    let target = alias.begin(alias.route()).await.unwrap();
    assert!(matches!(
        source.step_with(&target, (None, None), |_, _, _, _| ()),
        Err(SchedulerError::DuplicateRegionOwner)
    ));
}

#[tokio::test]
async fn nested_groups_reject_an_alias_of_a_callers_route() {
    let a = start(1, 1, 0, 1, 4096);
    let alias = RegionOwner::new(a.route(), 1);
    let b = start(2, 1, 0, 1, 4096);
    a.run(0, |_| async {
        let groups = [vec![alias.clone()], vec![alias.clone(), b.owner().clone()]];
        for members in groups {
            assert!(matches!(
                RegionOwner::run_group(members, |_| async { Ok(()) }).await,
                Err(SchedulerError::DuplicateRegionOwner)
            ));
        }
        assert!(matches!(
            alias.begin_pair(b.owner()).await,
            Err(SchedulerError::DuplicateRegionOwner)
        ));
        RegionOwner::run_group(vec![a.owner().clone(), b.owner().clone()], |_| async {
            Ok(())
        })
        .await
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stopping_a_parked_group_drains_invocations_and_releases_the_other_owner() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let (entered, ready) = oneshot::channel();
    let members = vec![a.owner().clone(), b.owner().clone()];
    let group = tokio::spawn(RegionOwner::run_group(members, |context| async move {
        let _cleanup = CheckCleanupRoute(context.route());
        entered.send(()).unwrap();
        std::future::pending::<Result<(), SchedulerError>>().await
    }));
    ready.await.unwrap();
    assert!(a.owner().is_busy() && b.owner().is_busy());
    b.owner().stop();
    let mut join = std::pin::pin!(b.owner().join());
    assert!(futures::poll!(&mut join).is_pending());
    // Nothing in the body wakes the task. A member's stop must do so.
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), group)
            .await
            .unwrap()
            .unwrap(),
        Err(SchedulerError::Stopped)
    ));
    assert!(matches!(
        futures::poll!(&mut join),
        std::task::Poll::Ready(Ok(()))
    ));
    assert!(!a.owner().is_busy());
    assert!(!b.owner().is_busy());
}

#[tokio::test]
async fn caught_group_panic_invalidates_every_member() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 4096);
    let members = vec![a.owner().clone(), b.owner().clone()];
    let candidates = members.clone();
    RegionOwner::run_group(members, |context| async move {
        let peer = candidates
            .iter()
            .find(|owner| owner.route() != context.route())
            .unwrap();
        let selected = context.with_region(peer.route(), || {
            pumpkin_scheduler::RegionContext::current().unwrap()
        })?;
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            selected.execute(|| {
                peer.step_in(&selected, None, |state, _| *state += 1)
                    .unwrap();
                panic!("failed after changing a peer");
            });
        }));
        assert!(failed.is_err());
        Ok(())
    })
    .await
    .unwrap();
    assert!(!a.owner().is_active());
    assert!(!b.owner().is_active());
}

#[tokio::test]
async fn a_cpu_group_stopped_before_execution_skips_the_callback() {
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};
    let simulation = CpuExecutor::shared(CpuWorkClass::Simulation).unwrap();
    for count in [1, 2] {
        let a = start(1, 1, 0, 1, 4096);
        let b = start(2, 1, 0, 1, 4096);
        // A stopped root cannot resume to observe the worker's result.
        let session = a.owner().begin(a.route()).await.unwrap();
        session
            .context()
            .scope(async {
                let owners = [a.owner().clone(), b.owner().clone()];
                let mut job = std::pin::pin!(RegionOwner::run_group_on(
                    owners[..count].to_vec(),
                    &simulation,
                    |_| -> Result<(), SchedulerError> {
                        panic!("a stopped group ran on the worker");
                    }
                ));
                // The worker must wait for this poll to yield the shared execution permit.
                assert!(futures::poll!(&mut job).is_pending());
                owners[count - 1].stop();
                assert!(matches!(job.await, Err(SchedulerError::Stopped)));
            })
            .await;
    }
}

#[tokio::test]
async fn a_cpu_group_cannot_wait_on_a_retained_submitter() {
    use futures::FutureExt;
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};

    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 8192);
    let members = [3, 4].map(|id| {
        RegionOwner::new(
            RegionRoute {
                id: RegionDomainId::new(id),
                generation: 1,
            },
            (),
        )
    });
    let session = a.owner().begin(a.route()).await.unwrap();
    let task = session
        .context()
        .with(|| {
            b.submit_owned(b.route(), 0, move |_| async move {
                let simulation = CpuExecutor::shared(CpuWorkClass::Simulation)?;
                RegionOwner::run_group_on(members.to_vec(), &simulation, move |_| {
                    Ok(a.owner().wait_until_idle().now_or_never())
                })
                .await
            })
        })
        .unwrap();
    // The submitter isn't waiting on B, but the worker retains the full chain.
    assert!(matches!(
        task.await.unwrap(),
        Some(Err(SchedulerError::RegionDependencyCycle { .. }))
    ));
    drop(session);
}

#[tokio::test]
async fn a_suspended_group_does_not_pin_a_detached_submitter() {
    let a = start(1, 1, 0, 1, 4096);
    let b = start(2, 1, 0, 1, 8192);
    let c = start(3, 1, 0, 1, 4096);
    let first = a.owner().begin(a.route()).await.unwrap();
    let third = c.owner().begin(c.route()).await.unwrap();
    let (entered, ready) = oneshot::channel();
    let d = start(4, 1, 0, 1, 4096);
    let members = vec![b.owner().clone(), d.owner().clone()];
    let task = first
        .context()
        .with(|| {
            b.submit_owned(b.route(), 0, move |_| async move {
                RegionOwner::run_group(members, |_| async move {
                    entered.send(()).unwrap();
                    c.owner().begin(c.route()).await?;
                    Ok(())
                })
                .await
            })
        })
        .unwrap();
    ready.await.unwrap();
    let mut reverse = std::pin::pin!(third.context().scope(a.owner().begin(a.route())));
    assert!(futures::poll!(&mut reverse).is_pending());
    drop(first);
    reverse.await.unwrap();
    drop(third);
    task.await.unwrap();
}
