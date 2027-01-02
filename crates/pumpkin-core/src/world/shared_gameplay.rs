//! Retry shared work when the regions blocking it make progress.

use super::{World, region::RegionAccessError};
use pumpkin_scheduler::{
    CpuExecutor, CpuWorkClass, RegionContext, RegionOwner, RegionRoute, SchedulerError,
};
use rustc_hash::FxHashMap;
use std::{sync::Arc, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnAdmission {
    Drain,
    Retry(Instant),
    Try,
}

#[derive(Clone)]
pub(super) enum TurnScope {
    World,
    Owners(Vec<RegionOwner<()>>),
}

impl TurnScope {
    fn busy_owner(&self, world: &World) -> Option<RegionOwner<()>> {
        match self {
            Self::World => world.regions().busy_owner(),
            Self::Owners(owners) => owners
                .iter()
                .find(|owner| owner.has_active_operation())
                .cloned(),
        }
    }

    async fn reserve(
        self,
        world: &Arc<World>,
        apply: impl FnOnce(&Arc<World>, Option<&RegionContext>) + Send + 'static,
    ) -> Result<(), RegionAccessError> {
        match self {
            Self::World => {
                world
                    .run_shared_gameplay(move |world| apply(&world, None))
                    .await
            }
            Self::Owners(owners) => {
                let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
                let world = world.clone();
                RegionOwner::run_group_on(owners, &executor, move |context| {
                    apply(&world, Some(&context));
                    Ok(())
                })
                .await
                .map_err(Into::into)
            }
        }
    }

    async fn try_reserve(
        self,
        world: &Arc<World>,
        apply: impl FnOnce(&Arc<World>, Option<&RegionContext>) + Send + 'static,
    ) -> Result<(), RegionAccessError> {
        world
            .run_simulation(move |world| match self {
                Self::World => world.try_shared_gameplay((), |world, ()| apply(world, None)),
                Self::Owners(owners) => {
                    RegionOwner::try_run_group(owners, |context| apply(&world, Some(context)))
                }
            })
            .await??;
        Ok(())
    }
}

// If a drain is canceled, the next drain still needs the worker's result, including a panic.
struct TurnCompletion(Option<tokio::sync::oneshot::Sender<Result<bool, SchedulerError>>>);

impl Drop for TurnCompletion {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(Err(SchedulerError::Backend(
                "Deferred gameplay panicked".into(),
            )));
        }
    }
}

struct OwnerProgress {
    completed: u64,
    seen: bool,
}

#[derive(Default)]
pub(super) struct SharedTurn {
    replaying: Option<tokio::sync::oneshot::Receiver<Result<bool, SchedulerError>>>,
    blocked: Vec<(RegionOwner<()>, u64)>,
    crossings: FxHashMap<RegionRoute, OwnerProgress>,
}

impl SharedTurn {
    pub(super) const fn idle(&self) -> bool {
        self.replaying.is_none()
    }

    pub(super) fn clear(&mut self) {
        self.blocked.clear();
        self.crossings.clear();
    }

    // A queued crossing may change routes or disappear between batches.
    pub(super) fn begin_batch(&mut self) {
        self.crossings
            .retain(|_, entry| std::mem::take(&mut entry.seen));
    }

    fn remember(&mut self, scope: &TurnScope, owner: &RegionOwner<()>) {
        let completed = owner.completed_operations();
        if !owner.has_active_operation() {
            return;
        }
        match scope {
            TurnScope::World => self.blocked.push((owner.clone(), completed)),
            TurnScope::Owners(_) => {
                self.crossings.insert(
                    owner.route(),
                    OwnerProgress {
                        completed,
                        seen: true,
                    },
                );
            }
        }
    }

    pub(super) async fn collect(&mut self) -> Result<bool, RegionAccessError> {
        let Some(replaying) = self.replaying.as_mut() else {
            return Ok(false);
        };
        let completed = replaying.await;
        self.replaying = None;
        completed.unwrap_or(Ok(false)).map_err(Into::into)
    }

    pub(super) async fn run(
        &mut self,
        world: &Arc<World>,
        admission: TurnAdmission,
        work: impl FnOnce(&Arc<World>) + Send + 'static,
    ) -> Result<bool, RegionAccessError> {
        self.run_in(world, TurnScope::World, admission, move |world, _| {
            work(world);
            Ok(true)
        })
        .await
    }

    // A crossing waits only for its route. A gateway can affect the whole world.
    fn plan(
        &mut self,
        world: &World,
        scope: &TurnScope,
        admission: TurnAdmission,
    ) -> Option<TurnAdmission> {
        if admission == TurnAdmission::Drain {
            self.clear();
            return Some(admission);
        }
        let mut progressed = false;
        let mut unchanged = |owner: &RegionOwner<()>, completed| {
            progressed = true;
            owner.has_active_operation() && owner.completed_operations() == completed
        };
        let stalled = match scope {
            TurnScope::World => self
                .blocked
                .iter()
                .any(|(owner, completed)| unchanged(owner, *completed) && owner.is_active()),
            TurnScope::Owners(owners) => owners.iter().any(|owner| {
                self.crossings.get_mut(&owner.route()).is_some_and(|entry| {
                    entry.seen = true;
                    unchanged(owner, entry.completed)
                })
            }),
        };
        if stalled {
            return None;
        }
        let plan = if let TurnAdmission::Retry(deadline) = admission
            && progressed
            && Instant::now() < deadline
        {
            // If owners take turns being busy, waiting for all to be idle can starve this turn.
            admission
        } else if let Some(owner) = scope.busy_owner(world) {
            if !progressed {
                self.remember(scope, &owner);
            }
            return None;
        } else {
            TurnAdmission::Try
        };
        match scope {
            TurnScope::World => self.blocked.clear(),
            TurnScope::Owners(owners) => {
                for owner in owners {
                    self.crossings.remove(&owner.route());
                }
            }
        }
        Some(plan)
    }

    pub(super) async fn run_in(
        &mut self,
        world: &Arc<World>,
        scope: TurnScope,
        admission: TurnAdmission,
        work: impl FnOnce(&Arc<World>, Option<&RegionContext>) -> Result<bool, SchedulerError>
        + Send
        + 'static,
    ) -> Result<bool, RegionAccessError> {
        self.collect().await?;
        let Some(plan) = self.plan(world, &scope, admission) else {
            return Ok(false);
        };
        let (complete, replaying) = tokio::sync::oneshot::channel();
        self.replaying = Some(replaying);
        let apply = move |world: &Arc<World>, context: Option<&RegionContext>| {
            let mut guard = TurnCompletion(Some(complete));
            let result = work(world, context);
            if let Some(sender) = guard.0.take() {
                let _ = sender.send(result);
            }
        };
        match plan {
            TurnAdmission::Retry(deadline) => {
                let run = scope.clone().reserve(world, apply);
                if let Ok(result) = tokio::time::timeout_at(deadline.into(), run).await {
                    result?;
                } else {
                    // An admitted job keeps its regions after the caller times out.
                    if self.collect().await? {
                        return Ok(true);
                    }
                    let all;
                    let owners = match &scope {
                        TurnScope::World => {
                            all = world.regions().owners();
                            &all
                        }
                        TurnScope::Owners(owners) => owners,
                    };
                    for owner in owners {
                        self.remember(&scope, owner);
                    }
                    return Ok(false);
                }
            }
            TurnAdmission::Drain => scope.reserve(world, apply).await?,
            TurnAdmission::Try => scope.try_reserve(world, apply).await?,
        }
        self.collect().await
    }
}
