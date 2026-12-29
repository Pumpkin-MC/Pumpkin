use std::{num::NonZeroUsize, time::Duration};

use pumpkin_scheduler::{
    ExecutionDomain, ExecutorFuture, SchedulerConfig, SchedulerError, SchedulerService,
    SchedulerState, TaskExecutor, TaskRequest, WorldDomainId, WorldScheduler,
};
use tokio::sync::oneshot;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct TokioExecutor;

impl TaskExecutor for TokioExecutor {
    fn spawn(&self, future: ExecutorFuture) -> Result<(), SchedulerError> {
        tokio::spawn(future);
        Ok(())
    }
}

fn start(id: u64, capacity: usize) -> Result<WorldScheduler, SchedulerError> {
    WorldScheduler::start(
        WorldDomainId::new(id),
        SchedulerConfig::new(
            NonZeroUsize::new(capacity).unwrap_or(NonZeroUsize::MIN),
            NonZeroUsize::MIN,
            Duration::from_millis(10),
        ),
        &TokioExecutor,
    )
}

#[tokio::test(flavor = "current_thread")]
async fn stopping_a_world_keeps_the_active_poll_visible_until_it_returns() -> TestResult {
    let scheduler = start(1, 2)?;
    let world = scheduler.clone();
    let active = scheduler.submit(TaskRequest::new(scheduler.domain(), move |_| async move {
        world.stop();
        Ok(world.snapshot())
    }))?;
    let queued = scheduler.submit(TaskRequest::new(scheduler.domain(), |_| async { Ok(()) }))?;

    let snapshot = active.await?;
    assert_eq!(snapshot.running(), 1);
    assert_eq!(snapshot.ready(), 0);
    assert_eq!(snapshot.pending(), 0);
    assert_eq!(scheduler.snapshot().running(), 0);
    assert!(matches!(queued.await, Err(SchedulerError::Stopped)));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn worlds_have_independent_capacity_and_preserve_child_domains() -> TestResult {
    tokio::time::timeout(Duration::from_secs(5), async {
        let first = start(1, 1)?;
        let second = start(2, 2)?;
        let (release, released) = oneshot::channel::<()>();
        let pending = first.submit(TaskRequest::new(first.domain(), |_| async move {
            released.await.map_err(|_| SchedulerError::Stopped)
        }))?;
        assert!(matches!(
            first.submit(TaskRequest::new(first.domain(), |_| async { Ok(()) })),
            Err(SchedulerError::QueueFull { .. })
        ));
        assert!(matches!(
            second.submit(TaskRequest::new(first.domain(), |_| async { Ok(()) })),
            Err(SchedulerError::UnsupportedDomain { .. })
        ));
        assert!(matches!(
            second.submit(TaskRequest::new(ExecutionDomain::Global, |_| async {
                Ok(())
            })),
            Err(SchedulerError::UnsupportedDomain { .. })
        ));
        let children = second.clone();
        let domain = second.domain();
        let result = second.submit(TaskRequest::new(domain, move |parent| async move {
            assert_eq!(parent.domain(), domain);
            let chain = parent.chain();
            children
                .submit(TaskRequest::child(&parent, move |child| async move {
                    assert_eq!(child.domain(), domain);
                    assert_eq!(child.chain(), chain);
                    Ok(42)
                }))?
                .await
        }))?;
        assert_eq!(result.domain(), domain);
        assert_eq!(result.await?, 42);
        first.stop();
        assert!(matches!(pending.await, Err(SchedulerError::Stopped)));
        assert_eq!(first.state(), SchedulerState::Stopped);
        assert_eq!(first.snapshot().pending(), 0);
        assert!(matches!(
            first.submit(TaskRequest::new(first.domain(), |_| async { Ok(()) })),
            Err(SchedulerError::Stopped)
        ));
        drop(release);
        second.stop();
        Ok::<_, Box<dyn std::error::Error>>(())
    })
    .await?
}
