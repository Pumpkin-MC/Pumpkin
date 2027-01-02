//! Raids, lightning and special spawners stay queued until all required regions are available.

use super::{ChunkPos, TickResult, World};
use crate::world::shared_gameplay::{SharedTurn, TurnAdmission};
use std::{
    sync::{Arc, Weak},
    time::Instant,
};

pub(super) type PendingLightning = crossbeam::queue::SegQueue<ChunkPos>;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum GameplayStep {
    Drain,
    CatchUp(Instant),
    Raid,
    Spawner,
}

#[derive(Default)]
pub(super) struct PendingGameplay {
    pub(super) raids: usize,
    pub(super) spawners: std::collections::VecDeque<(crate::world::SpecialSpawners, usize)>,
}

impl PendingGameplay {
    pub(super) fn enqueue(&mut self, spawners: crate::world::SpecialSpawners) {
        if let Some((last, count)) = self.spawners.back_mut()
            && *last == spawners
        {
            *count += 1;
        } else {
            self.spawners.push_back((spawners, 1));
        }
    }

    fn take(&mut self, step: GameplayStep) -> Self {
        let (raids, spawners) = match step {
            GameplayStep::Drain => (usize::MAX, usize::MAX),
            GameplayStep::CatchUp(_) => (1, 1),
            GameplayStep::Raid => (1, 0),
            GameplayStep::Spawner => (0, 1),
        };
        let mut batch = Self {
            raids: self.raids.min(raids),
            ..Self::default()
        };
        self.raids -= batch.raids;
        let mut remaining = spawners;
        while remaining > 0
            && let Some((step, count)) = self.spawners.front_mut()
        {
            let n = remaining.min(*count);
            batch.spawners.push_back((*step, n));
            remaining -= n;
            *count -= n;
            if *count == 0 {
                self.spawners.pop_front();
            }
        }
        batch
    }
}

#[derive(Default)]
pub(super) struct RegionalGameplay {
    pub(super) world: Weak<World>,
    pub(super) lightning: Arc<PendingLightning>,
    pub(super) pending: Arc<std::sync::Mutex<PendingGameplay>>,
    admission: SharedTurn,
}

impl RegionalGameplay {
    #[cfg(test)]
    pub(super) fn new(world: &Arc<World>) -> Self {
        Self {
            world: Arc::downgrade(world),
            ..Self::default()
        }
    }

    pub(super) fn pending(&self) -> std::sync::MutexGuard<'_, PendingGameplay> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn has_pending_gameplay(&self) -> bool {
        let pending = self.pending();
        pending.raids != 0 || !pending.spawners.is_empty() || !self.lightning.is_empty()
    }

    pub(super) fn is_idle(&self) -> bool {
        self.admission.idle() && !self.has_pending_gameplay()
    }

    pub(super) async fn reap(&mut self, deadline: Option<Instant>) -> TickResult {
        self.admission.collect().await?;
        if !self.has_pending_gameplay() {
            self.admission.clear();
            return Ok(());
        }
        let Some(world) = self.world.upgrade() else {
            return Ok(());
        };
        // A deferred strike belongs to the storm that produced it.
        if !self.lightning.is_empty() && !world.is_thunderstorm() {
            while self.lightning.pop().is_some() {}
        }
        if !self.has_pending_gameplay() {
            self.admission.clear();
            return Ok(());
        }
        self.replay(
            &world,
            deadline.map_or(GameplayStep::Drain, GameplayStep::CatchUp),
        )
        .await
    }

    pub(super) async fn replay(&mut self, world: &Arc<World>, step: GameplayStep) -> TickResult {
        let admission = match step {
            GameplayStep::Drain => TurnAdmission::Drain,
            GameplayStep::CatchUp(deadline) => TurnAdmission::Retry(deadline),
            GameplayStep::Raid | GameplayStep::Spawner => TurnAdmission::Try,
        };
        let pending = self.pending.clone();
        let strikes = self.lightning.clone();
        self.admission
            .run(world, admission, move |world| {
                // Taking the batch before admission would lose it if the unload were canceled.
                let batch = pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take(step);
                let _scope =
                    super::super::ChunkTickScope::enter(world, rustc_hash::FxHashSet::default());
                for _ in 0..batch.raids {
                    world.tick_raids();
                }
                if matches!(step, GameplayStep::Drain | GameplayStep::CatchUp(_)) {
                    while let Some(chunk) = strikes.pop() {
                        if world.level.is_chunk_loaded(&chunk) && world.is_thunderstorm() {
                            world.tick_thunder(chunk);
                        }
                    }
                }
                for (spawners, count) in batch.spawners {
                    for _ in 0..count {
                        world.tick_special_spawners(spawners);
                    }
                }
            })
            .await?;
        Ok(())
    }
}
