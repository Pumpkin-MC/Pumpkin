//! Runs scheduled block and fluid updates before random ticks in each chunk batch.

use super::World;
use crate::block::{OnScheduledTickArgs, RandomTickArgs};
use pumpkin_data::Block;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::level::{RandomTickSample, TickData};
use rustc_hash::FxHashSet;
use std::sync::Arc;

/// A plugin can start another batch while handling a scheduled update.
/// Each scope removes only its own pending entries, even on the same route.
#[derive(Default)]
pub(super) struct ChunkTickBatch {
    depth: usize,
    next_id: usize,
    pending: Vec<(usize, PendingBlocks)>,
}

type PendingBlocks = FxHashSet<(BlockPos, pumpkin_data::BlockId)>;

pub(super) struct ChunkTickScope<'a> {
    world: &'a World,
    route: Option<pumpkin_scheduler::RegionRoute>,
    id: usize,
}

impl<'a> ChunkTickScope<'a> {
    fn route() -> Option<pumpkin_scheduler::RegionRoute> {
        pumpkin_scheduler::RegionContext::current().map(|context| context.route())
    }

    pub(super) fn enter(
        world: &'a World,
        pending: FxHashSet<(BlockPos, pumpkin_data::BlockId)>,
    ) -> Self {
        let route = Self::route();
        let mut batch = world.chunk_tick_batches.entry(route).or_default();
        let id = batch.next_id;
        batch.next_id += 1;
        batch.depth += 1;
        if !pending.is_empty() {
            batch.pending.push((id, pending));
        }
        Self { world, route, id }
    }

    pub(super) fn is_active(world: &World) -> bool {
        let route = Self::route();
        world.chunk_tick_batches.contains_key(&route)
            || (route.is_some() && world.chunk_tick_batches.contains_key(&None))
    }

    pub(super) fn is_pending(world: &World, pos: BlockPos, block: &Block) -> bool {
        let pending = |route| {
            world.chunk_tick_batches.get(&route).is_some_and(|batch| {
                batch
                    .pending
                    .iter()
                    .rev()
                    .any(|(_, ticks)| ticks.contains(&(pos, block.id)))
            })
        };
        let Some(context) = pumpkin_scheduler::RegionContext::current() else {
            return pending(None);
        };
        // A nested run_at can switch routes or enter a region from a world tick.
        pending(Some(context.route()))
            || pending(None)
            || world
                .regions()
                .region_at(pos.chunk_position())
                .is_some_and(|route| {
                    route != context.route()
                        && context.contains_route(route)
                        && pending(Some(route))
                })
    }

    fn start_block_tick(&self, pos: BlockPos, block: &Block) {
        if let Some(mut batch) = self.world.chunk_tick_batches.get_mut(&self.route)
            && let Some((_, ticks)) = batch
                .pending
                .iter_mut()
                .rev()
                .find(|(id, _)| *id == self.id)
        {
            ticks.remove(&(pos, block.id));
        }
    }
}

impl Drop for ChunkTickScope<'_> {
    fn drop(&mut self) {
        self.world
            .chunk_tick_batches
            .remove_if_mut(&self.route, |_, batch| {
                batch.depth -= 1;
                if batch.depth == 0 {
                    return true;
                }
                batch.pending.retain(|(id, _)| *id != self.id);
                false
            });
    }
}

/// A block, fluid, or random tick selected for a chunk.
///
/// The position determines which region runs the callback. The callback
/// reads the block or fluid at that position when it runs, since an earlier
/// tick may have changed it.
#[derive(Clone)]
pub(super) enum ChunkTick {
    Block(
        BlockPos,
        &'static Block,
        Option<pumpkin_world::tick::TickClaim>,
    ),
    Fluid(
        BlockPos,
        &'static pumpkin_data::fluid::Fluid,
        Option<pumpkin_world::tick::TickClaim>,
    ),
    Random(RandomTickSample),
}

impl ChunkTick {
    pub(super) fn run(world: &Arc<World>, active: &FxHashSet<Vector2<i32>>, speed: i64) {
        let mut data = std::mem::take(
            &mut *world
                .tick_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let unloads = world.level.hold_unloads();
        world.level.get_tick_data(&mut data, active, speed);
        Self::apply_batch(world, Self::iter(&data).take(data.block_ticks.len()));
        // A block callback can schedule a fluid tick for this turn.
        world.level.collect_fluid_ticks(&mut data, active);
        for &pos in &data.chunks_waiting_for_entities {
            world.request_entity_chunk(pos);
        }
        Self::apply_batch(
            world,
            data.fluid_ticks
                .iter()
                .map(|tick| Self::Fluid(tick.position, tick.value, None)),
        );
        drop(unloads);
        Self::apply_batch(world, data.random_ticks.iter().copied().map(Self::Random));
        *world
            .tick_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = data;
    }

    pub(super) fn apply_batch(world: &Arc<World>, ticks: impl Iterator<Item = Self> + Clone) {
        // Block ticks precede fluid and random ticks. A repeater can ask
        // whether another block is still due while its own callback runs.
        let pending = ticks
            .clone()
            .map_while(|tick| match tick {
                Self::Block(pos, block, _) => Some((pos, block.id)),
                _ => None,
            })
            .collect();
        let scope = ChunkTickScope::enter(world, pending);
        for tick in ticks {
            Self::apply(world, &scope, tick);
        }
    }

    fn apply(world: &Arc<World>, scope: &ChunkTickScope<'_>, tick: Self) {
        match tick {
            Self::Block(pos, scheduled, claim) => {
                scope.start_block_tick(pos, scheduled);
                if claim.as_ref().is_some_and(|claim| !claim.start()) {
                    return;
                }
                let (block, state_id) = world.get_block_and_state_id(&pos);
                if block.id != scheduled.id {
                    return;
                }
                if let Some(pumpkin_block) = world.block_registry.get_pumpkin_block(block.id) {
                    pumpkin_block.on_scheduled_tick(OnScheduledTickArgs {
                        world,
                        block,
                        state_id,
                        position: &pos,
                    });
                }
            }
            Self::Fluid(pos, scheduled, claim) => {
                if claim.as_ref().is_some_and(|claim| !claim.start()) {
                    return;
                }
                let fluid = world.get_fluid(&pos);
                if fluid.id != scheduled.id {
                    return;
                }
                if let Some(pumpkin_fluid) = world.block_registry.get_pumpkin_fluid(fluid.id) {
                    pumpkin_fluid.on_scheduled_tick(world, fluid, &pos);
                }
            }
            Self::Random(tick) => {
                let pos = tick.position;
                let (block, fluid) = match (tick.tick_block, tick.tick_fluid) {
                    (true, true) => {
                        let (block, state_id) = world.get_block_and_state_id(&pos);
                        (
                            Some((block, state_id)),
                            Some(pumpkin_data::fluid::Fluid::of_block_state(state_id)),
                        )
                    }
                    (true, false) => (Some(world.get_block_and_state_id(&pos)), None),
                    (false, true) => (None, Some(world.get_fluid(&pos))),
                    (false, false) => (None, None),
                };
                if let Some((block, state_id)) = block
                    && let Some(pumpkin_block) = world.block_registry.get_pumpkin_block(block.id)
                {
                    pumpkin_block.random_tick(RandomTickArgs {
                        world,
                        block,
                        state_id,
                        position: &pos,
                    });
                }
                if let Some(fluid) = fluid
                    && let Some(pumpkin_fluid) = world.block_registry.get_pumpkin_fluid(fluid.id)
                {
                    pumpkin_fluid.random_tick(fluid, world, &pos);
                }
            }
        }
    }
}
impl ChunkTick {
    pub(super) fn iter(data: &TickData) -> impl Iterator<Item = Self> + Clone {
        let blocks =
            data.block_ticks.iter().enumerate().map(|(index, tick)| {
                Self::Block(tick.position, tick.value, data.block_claim(index))
            });
        let fluids =
            data.fluid_ticks.iter().enumerate().map(|(index, tick)| {
                Self::Fluid(tick.position, tick.value, data.fluid_claim(index))
            });
        let random = data.random_ticks.iter().copied().map(Self::Random);
        blocks.chain(fluids).chain(random)
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    #[tokio::test]
    async fn will_tick_this_tick_sees_only_ticks_not_run_yet()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = |x| BlockPos::new(x, 0, 0);
        let pending = (1..=3).map(|x| (pos(x), Block::REPEATER.id)).collect();
        let scope = ChunkTickScope::enter(&world, pending);
        assert!(world.will_block_tick_this_tick(&pos(1), &Block::REPEATER));
        scope.start_block_tick(pos(1), &Block::REPEATER);
        assert!(!world.will_block_tick_this_tick(&pos(1), &Block::REPEATER));
        assert!(world.will_block_tick_this_tick(&pos(2), &Block::REPEATER));
        assert!(!world.will_block_tick_this_tick(&pos(2), &Block::OBSERVER));
        scope.start_block_tick(pos(2), &Block::REPEATER);
        assert!(!world.will_block_tick_this_tick(&pos(2), &Block::REPEATER));
        assert!(world.will_block_tick_this_tick(&pos(3), &Block::REPEATER));
        drop(scope);
        assert!(!world.will_block_tick_this_tick(&pos(3), &Block::REPEATER));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn pending_ticks_survive_nested_batches_and_region_callbacks()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let first = BlockPos::new(8, 64, 8);
        let second = BlockPos::new(9, 64, 8);
        let chunk = first.chunk_position();
        world.level.loaded_chunks.insert(
            chunk,
            pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
        );
        world.level.maintain_regions_for([chunk]).await?;
        let route = world.regions().region_at(chunk).ok_or("missing region")?;
        let pending = |pos| std::iter::once((pos, Block::REPEATER.id)).collect();
        let outer = ChunkTickScope::enter(&world, pending(first));
        let inner = ChunkTickScope::enter(&world, pending(second));
        assert!(world.will_block_tick_this_tick(&first, &Block::REPEATER));
        assert!(world.will_block_tick_this_tick(&second, &Block::REPEATER));
        inner.start_block_tick(second, &Block::REPEATER);
        assert!(!world.will_block_tick_this_tick(&second, &Block::REPEATER));
        drop(inner);
        world
            .regions()
            .owner(route)?
            .try_run(|_| {
                assert!(world.will_block_tick_this_tick(&first, &Block::REPEATER));
            })?
            .ok_or("region busy")?;
        outer.start_block_tick(first, &Block::REPEATER);
        assert!(!world.will_block_tick_this_tick(&first, &Block::REPEATER));
        drop(outer);
        assert!(!ChunkTickScope::is_active(&world));
        world.level.shutdown().await;
        Ok(())
    }
}
