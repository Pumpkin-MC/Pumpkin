use std::cell::RefCell;
use std::sync::Arc;

use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;
use tracing::error;

use super::World;
use crate::block::entities::BlockEntity;

/// Default limit for Vanilla for updating neighbors
const MAX_CHAINED_UPDATES: usize = 1_000_000;

enum UpdateKind {
    RestoredComparator {
        position: BlockPos,
        source_block: BlockId,
        owner: Arc<dyn BlockEntity>,
    },
    Neighbor {
        position: BlockPos,
        source_position: BlockPos,
        source_block: BlockId,
        include_fluid: bool,
    },
    Shape {
        position: BlockPos,
        direction: BlockDirection,
        neighbor_position: BlockPos,
        neighbor_state_id: BlockStateId,
        flags: BlockFlags,
    },
}

impl UpdateKind {
    const fn position(&self) -> &BlockPos {
        match self {
            Self::RestoredComparator { position, .. }
            | Self::Neighbor { position, .. }
            | Self::Shape { position, .. } => position,
        }
    }
}

struct QueuedUpdate<W> {
    world: W,
    kind: UpdateKind,
}

struct UpdateStack<W> {
    remaining: Vec<QueuedUpdate<W>>,
    staged: Vec<QueuedUpdate<W>>,
    submitted: usize,
    limit: usize,
    gave_up: bool,
}

impl<W: Clone> UpdateStack<W> {
    const fn new(limit: usize) -> Self {
        Self {
            remaining: Vec::new(),
            staged: Vec::new(),
            submitted: 0,
            limit,
            gave_up: false,
        }
    }

    fn stage(&mut self, world: &W, kinds: impl Iterator<Item = UpdateKind>) {
        for kind in kinds {
            if self.submitted >= self.limit {
                if !self.gave_up {
                    self.gave_up = true;
                    error!(
                        "block updates chained beyond {}, updates starting at {} have been skipped",
                        self.limit,
                        kind.position()
                    );
                }
                return;
            }
            self.submitted += 1;
            self.staged.push(QueuedUpdate {
                world: world.clone(),
                kind,
            });
        }
    }

    fn promote_staged(&mut self) {
        // pass in newly submitted updates to be run before older siblings
        self.remaining.extend(self.staged.drain(..).rev());
    }
}

// allow each Rayon worker to drain its cascade
thread_local! {
    static PENDING_UPDATES: RefCell<Option<UpdateStack<Arc<World>>>> =
        const { RefCell::new(None) };
}

struct CascadeGuard;

impl Drop for CascadeGuard {
    fn drop(&mut self) {
        drop(PENDING_UPDATES.try_with(|pending| pending.borrow_mut().take()));
    }
}

pub(super) fn update_neighbors_at(
    world: &Arc<World>,
    position: &BlockPos,
    source_block: &Block,
    except: Option<BlockDirection>,
) {
    let source_block = source_block.id;
    let source_position = *position;
    submit(
        world,
        BlockDirection::update_order()
            .into_iter()
            .filter(|direction| except != Some(*direction))
            .map(|direction| UpdateKind::Neighbor {
                position: position.offset(direction.to_offset()),
                source_position,
                source_block,
                include_fluid: true,
            }),
    );
}

pub(super) fn update_neighbor(world: &Arc<World>, position: &BlockPos, source_block: &Block) {
    submit(
        world,
        std::iter::once(UpdateKind::Neighbor {
            position: *position,
            source_position: *position,
            source_block: source_block.id,
            include_fluid: false,
        }),
    );
}

pub(super) fn update_restored_comparator(
    world: &Arc<World>,
    position: &BlockPos,
    source_block: &Block,
    owner: &Arc<dyn BlockEntity>,
) {
    submit(
        world,
        std::iter::once(UpdateKind::RestoredComparator {
            position: *position,
            source_block: source_block.id,
            owner: owner.clone(),
        }),
    );
}

pub(super) fn update_shape(
    world: &Arc<World>,
    position: &BlockPos,
    direction: BlockDirection,
    flags: BlockFlags,
) {
    let neighbor_position = position.offset(direction.to_offset());
    // captures the source state when an update is submitted
    let neighbor_state_id = world.get_block_state_id(&neighbor_position);
    submit(
        world,
        std::iter::once(UpdateKind::Shape {
            position: *position,
            direction,
            neighbor_position,
            neighbor_state_id,
            flags,
        }),
    );
}

fn cascade_in_progress() -> bool {
    PENDING_UPDATES.with(|pending| pending.borrow().is_some())
}

fn submit(world: &Arc<World>, updates: impl Iterator<Item = UpdateKind>) {
    if cascade_in_progress() {
        PENDING_UPDATES.with(|pending| {
            if let Some(stack) = pending.borrow_mut().as_mut() {
                stack.stage(world, updates);
            }
        });
        return;
    }

    let mut stack = UpdateStack::new(MAX_CHAINED_UPDATES);
    stack.stage(world, updates);
    stack.promote_staged();

    PENDING_UPDATES.with(|pending| {
        *pending.borrow_mut() = Some(stack);
    });

    let _guard = CascadeGuard;
    run_cascade();
}

fn run_cascade() {
    while let Some(update) = pop_update() {
        execute(update);
        PENDING_UPDATES.with(|pending| {
            if let Some(stack) = pending.borrow_mut().as_mut() {
                stack.promote_staged();
            }
        });
    }
}

fn pop_update() -> Option<QueuedUpdate<Arc<World>>> {
    PENDING_UPDATES.with(|pending| {
        pending
            .borrow_mut()
            .as_mut()
            .and_then(|stack| stack.remaining.pop())
    })
}

fn execute(update: QueuedUpdate<Arc<World>>) {
    let QueuedUpdate { world, kind } = update;
    match kind {
        UpdateKind::RestoredComparator {
            position,
            source_block,
            owner,
        } => {
            // A restore inside a cascade queues all directions before the first callback.
            if world.is_registered_block_entity(&owner) {
                world.execute_neighbor_update(
                    &position,
                    &position,
                    source_block.to_block(),
                    false,
                    Some(&owner),
                );
            }
        }
        UpdateKind::Neighbor {
            position,
            source_position,
            source_block,
            include_fluid,
        } => {
            world.execute_neighbor_update(
                &position,
                &source_position,
                source_block.to_block(),
                include_fluid,
                None,
            );
        }
        UpdateKind::Shape {
            position,
            direction,
            neighbor_position,
            neighbor_state_id,
            flags,
        } => {
            world.execute_shape_update(
                &position,
                direction,
                &neighbor_position,
                neighbor_state_id,
                flags,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CascadeGuard, MAX_CHAINED_UPDATES, PENDING_UPDATES, UpdateKind, UpdateStack,
        cascade_in_progress,
    };
    use pumpkin_data::{BlockDirection, BlockId};
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::world::BlockFlags;

    const OVERWORLD: &str = "overworld";
    const NETHER: &str = "nether";

    fn neighbor_at(x: i32) -> UpdateKind {
        UpdateKind::Neighbor {
            position: BlockPos(Vector3::new(x, 0, 0)),
            source_position: BlockPos(Vector3::new(x, 0, 0)),
            source_block: BlockId::AIR,
            include_fluid: true,
        }
    }

    fn remaining_positions(stack: &UpdateStack<&'static str>) -> Vec<i32> {
        stack
            .remaining
            .iter()
            .map(|update| update.kind.position().0.x)
            .collect()
    }

    fn remaining_worlds(stack: &UpdateStack<&'static str>) -> Vec<&'static str> {
        stack.remaining.iter().map(|update| update.world).collect()
    }

    #[test]
    fn staged_updates_are_popped_in_submission_order() {
        let mut stack = UpdateStack::new(MAX_CHAINED_UPDATES);
        stack.stage(
            &OVERWORLD,
            [neighbor_at(1), neighbor_at(2), neighbor_at(3)].into_iter(),
        );
        stack.promote_staged();

        assert_eq!(remaining_positions(&stack), vec![3, 2, 1]);
        assert_eq!(
            stack
                .remaining
                .pop()
                .map(|update| update.kind.position().0.x),
            Some(1)
        );
    }

    #[test]
    fn updates_staged_while_running_are_handled_before_the_rest() {
        let mut stack = UpdateStack::new(MAX_CHAINED_UPDATES);
        stack.stage(&OVERWORLD, [neighbor_at(1), neighbor_at(2)].into_iter());
        stack.promote_staged();
        stack.remaining.pop();

        stack.stage(&OVERWORLD, [neighbor_at(10), neighbor_at(11)].into_iter());
        stack.promote_staged();

        assert_eq!(remaining_positions(&stack), vec![2, 11, 10]);
    }

    #[test]
    fn updates_stay_bound_to_the_world_that_staged_them() {
        let mut stack = UpdateStack::new(MAX_CHAINED_UPDATES);
        stack.stage(&OVERWORLD, [neighbor_at(1), neighbor_at(2)].into_iter());
        stack.promote_staged();

        assert_eq!(
            stack
                .remaining
                .pop()
                .map(|update| (update.world, update.kind.position().0.x)),
            Some((OVERWORLD, 1)),
        );

        stack.stage(&NETHER, std::iter::once(neighbor_at(10)));
        stack.promote_staged();

        assert_eq!(remaining_positions(&stack), vec![2, 10]);
        assert_eq!(remaining_worlds(&stack), vec![OVERWORLD, NETHER]);
    }

    #[test]
    fn updates_chained_past_the_budget_are_skipped() {
        let mut stack = UpdateStack::new(2);
        stack.stage(
            &OVERWORLD,
            [neighbor_at(1), neighbor_at(2), neighbor_at(3)].into_iter(),
        );
        stack.stage(
            &OVERWORLD,
            std::iter::once(UpdateKind::Shape {
                position: BlockPos(Vector3::new(4, 0, 0)),
                direction: BlockDirection::Up,
                neighbor_position: BlockPos(Vector3::new(4, 1, 0)),
                neighbor_state_id: pumpkin_data::BlockStateId::AIR,
                flags: BlockFlags::NOTIFY_ALL,
            }),
        );
        stack.promote_staged();

        assert!(stack.gave_up);
        assert_eq!(remaining_positions(&stack), vec![2, 1]);
    }

    #[test]
    #[expect(clippy::panic, reason = "Checks that unwinding resets the cascade")]
    fn panic_does_not_leave_a_cascade_running() {
        let result = std::panic::catch_unwind(|| {
            PENDING_UPDATES.with(|pending| {
                *pending.borrow_mut() = Some(UpdateStack::new(MAX_CHAINED_UPDATES));
            });
            let _guard = CascadeGuard;
            panic!("block callback panicked");
        });
        assert!(result.is_err());
        assert!(!cascade_in_progress());
    }
}
