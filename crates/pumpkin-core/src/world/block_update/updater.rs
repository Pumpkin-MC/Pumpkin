//! The update queue, vanilla `CollectingNeighborUpdater`.
//!
//! Updates queued while one runs go before its older siblings (depth first). The stacks live
//! per thread and keep their capacity, so a cascade doesn't allocate once warm. Entries name
//! their world by slot instead of holding an `Arc` each.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use arc_swap::ArcSwap;

use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;
use tracing::error;

use crate::block::entities::BlockEntity;
use crate::plugin::{
    HandlerMap,
    api::events::{Payload, block::block_physics::BlockPhysicsEvent},
};
use crate::world::World;

/// Default limit for Vanilla for updating neighbors
const MAX_CHAINED_UPDATES: usize = 1_000_000;

/// Vanilla `Block.UPDATE_LIMIT`: how deep shape updates may cause further shape updates.
pub const UPDATE_LIMIT: u16 = 512;

/// Positions derived from a direction aren't stored, to keep the queue small.
#[derive(Clone)]
enum UpdateKind {
    RestoredComparator(Box<(BlockPos, BlockId, Arc<dyn BlockEntity>)>),
    Neighbor {
        source_position: BlockPos,
        /// Direction from the source to the updated block; `None` updates the source itself.
        direction: Option<BlockDirection>,
        source_block: BlockId,
        include_fluid: bool,
    },
    Shape {
        position: BlockPos,
        /// Direction to the neighbor whose shape changed.
        direction: BlockDirection,
        neighbor_state_id: BlockStateId,
        flags: BlockFlags,
        update_limit: u16,
    },
}

impl UpdateKind {
    fn position(&self) -> BlockPos {
        match *self {
            Self::RestoredComparator(ref update) => update.0,
            Self::Neighbor {
                source_position,
                direction,
                ..
            } => direction.map_or(source_position, |direction| {
                source_position.offset(direction.to_offset())
            }),
            Self::Shape { position, .. } => position,
        }
    }
}

/// Identity of the world an update belongs to.
trait SameWorld {
    fn same_world(&self, other: &Self) -> bool;
}

impl SameWorld for Arc<World> {
    fn same_world(&self, other: &Self) -> bool {
        Self::ptr_eq(self, other)
    }
}

#[derive(Clone)]
struct QueuedUpdate {
    /// Index into `UpdateStack::worlds`; 0 is the world that started the cascade.
    world: u8,
    kind: UpdateKind,
}

// Two entries per cache line.
const _: () = assert!(size_of::<QueuedUpdate>() <= 32);

struct UpdateStack<W> {
    worlds: Vec<W>,
    remaining: Vec<QueuedUpdate>,
    staged: Vec<QueuedUpdate>,
    submitted: usize,
    limit: usize,
    gave_up: bool,
    running: bool,
}

impl<W: Clone + SameWorld> UpdateStack<W> {
    const fn new(limit: usize) -> Self {
        Self {
            worlds: Vec::new(),
            remaining: Vec::new(),
            staged: Vec::new(),
            submitted: 0,
            limit,
            gave_up: false,
            running: false,
        }
    }

    /// `None` once a cascade touches more worlds than a slot can name.
    fn world_slot(&mut self, world: &W) -> Option<u8> {
        if let Some(slot) = self.worlds.iter().position(|known| known.same_world(world)) {
            return u8::try_from(slot).ok();
        }
        let slot = u8::try_from(self.worlds.len()).ok()?;
        self.worlds.push(world.clone());
        Some(slot)
    }

    fn stage(&mut self, world: &W, mut kinds: impl Iterator<Item = UpdateKind>) {
        let Some(world) = self.world_slot(world) else {
            if let Some(kind) = kinds.next() {
                error!(
                    "block updates reached more than {} worlds in one cascade, updates at {} have been skipped",
                    u8::MAX as usize + 1,
                    kind.position()
                );
            }
            return;
        };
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
            self.staged.push(QueuedUpdate { world, kind });
        }
    }

    fn promote_staged(&mut self) {
        // pass in newly submitted updates to be run before older siblings
        self.remaining.extend(self.staged.drain(..).rev());
    }

    /// Ends the cascade but keeps the buffers.
    fn reset(&mut self) {
        self.worlds.clear();
        self.remaining.clear();
        self.staged.clear();
        self.submitted = 0;
        self.gave_up = false;
        self.running = false;
    }
}

// allow each Rayon worker to drain its cascade
thread_local! {
    static PENDING_UPDATES: RefCell<UpdateStack<Arc<World>>> =
        const { RefCell::new(UpdateStack::new(MAX_CHAINED_UPDATES)) };
    /// Shape update limit of the update running on this thread.
    static SHAPE_LIMIT: Cell<u16> = const { Cell::new(UPDATE_LIMIT) };
    /// The cascade's view of the plugin handlers, for `physics_listeners`.
    static PHYSICS_LISTENERS: RefCell<Option<PhysicsListeners>> = const { RefCell::new(None) };
}

/// Caches whether `BlockPhysicsEvent` has listeners until the handler map changes, so each
/// update costs one atomic load instead of a map lookup.
struct PhysicsListeners {
    handlers: Arc<ArcSwap<HandlerMap>>,
    /// The map `listening` was read from; held so its address can't be reused.
    seen: Option<Arc<HandlerMap>>,
    listening: bool,
}

struct CascadeGuard;

impl Drop for CascadeGuard {
    fn drop(&mut self) {
        // Thread locals may already be gone while the thread exits.
        if PENDING_UPDATES
            .try_with(|pending| pending.borrow_mut().reset())
            .is_ok()
        {
            SHAPE_LIMIT.set(UPDATE_LIMIT);
            PHYSICS_LISTENERS.set(None);
        }
    }
}

/// Whether a plugin listens for `BlockPhysicsEvent` right now. A listener registered during
/// the cascade counts from the next update on. Vanilla has no such event.
pub(super) fn physics_listeners() -> bool {
    PHYSICS_LISTENERS.with_borrow_mut(|cache| {
        let Some(cache) = cache else {
            return false;
        };
        let current = cache.handlers.load();
        if !cache
            .seen
            .as_ref()
            .is_some_and(|seen| Arc::ptr_eq(seen, &current))
        {
            cache.listening = current
                .get(BlockPhysicsEvent::get_name_static())
                .is_some_and(|handlers| !handlers.is_empty());
            cache.seen = Some(Arc::clone(&current));
        }
        cache.listening
    })
}

/// Shape update limit of the block set running now; 0 means no further shape updates.
pub(super) fn shape_limit() -> u16 {
    SHAPE_LIMIT.get()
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
                source_position,
                direction: Some(direction),
                source_block,
                include_fluid: true,
            }),
    );
}

pub(in crate::world) fn update_restored_comparator(
    world: &Arc<World>,
    position: &BlockPos,
    source_block: &Block,
    owner: &Arc<dyn BlockEntity>,
) {
    submit(
        world,
        std::iter::once(UpdateKind::RestoredComparator(Box::new((
            *position,
            source_block.id,
            owner.clone(),
        )))),
    );
}

pub(super) fn update_neighbor(world: &Arc<World>, position: &BlockPos, source_block: &Block) {
    submit(
        world,
        std::iter::once(UpdateKind::Neighbor {
            source_position: *position,
            direction: None,
            source_block: source_block.id,
            include_fluid: false,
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
            neighbor_state_id,
            flags,
            update_limit: shape_limit().saturating_sub(1),
        }),
    );
}

fn submit(world: &Arc<World>, updates: impl Iterator<Item = UpdateKind>) {
    let start = PENDING_UPDATES.with(|pending| {
        let mut stack = pending.borrow_mut();
        stack.stage(world, updates);
        if stack.running {
            return false;
        }
        stack.running = true;
        stack.promote_staged();
        true
    });
    if start {
        let _guard = CascadeGuard;
        PHYSICS_LISTENERS.set(world.server.upgrade().map(|server| PhysicsListeners {
            handlers: server.plugin_manager.handlers.clone(),
            seen: None,
            listening: false,
        }));
        run_cascade(world);
    }
}

fn run_cascade(root: &Arc<World>) {
    while let Some(update) = PENDING_UPDATES.with(|pending| pending.borrow_mut().remaining.pop()) {
        if update.world == 0 {
            execute(root, update.kind);
        } else {
            // Another dimension; rare, so clone its handle for the call.
            let world = PENDING_UPDATES.with(|pending| {
                pending
                    .borrow()
                    .worlds
                    .get(usize::from(update.world))
                    .cloned()
            });
            if let Some(world) = world {
                execute(&world, update.kind);
            }
        }
        PENDING_UPDATES.with(|pending| pending.borrow_mut().promote_staged());
    }
}

fn execute(world: &Arc<World>, kind: UpdateKind) {
    match kind {
        UpdateKind::RestoredComparator(update) => {
            let (position, source_block, owner) = *update;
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
            source_position,
            source_block,
            include_fluid,
            ..
        } => {
            world.execute_neighbor_update(
                &kind.position(),
                &source_position,
                source_block.to_block(),
                include_fluid,
                None,
            );
        }
        UpdateKind::Shape {
            position,
            direction,
            neighbor_state_id,
            flags,
            update_limit,
        } => {
            let outer = SHAPE_LIMIT.replace(update_limit);
            world.execute_shape_update(
                &position,
                direction,
                &position.offset(direction.to_offset()),
                neighbor_state_id,
                flags,
            );
            SHAPE_LIMIT.set(outer);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        BlockPhysicsEvent, CascadeGuard, MAX_CHAINED_UPDATES, PENDING_UPDATES, PHYSICS_LISTENERS,
        PhysicsListeners, SHAPE_LIMIT, SameWorld, UPDATE_LIMIT, UpdateKind, UpdateStack,
        physics_listeners,
    };
    use crate::plugin::{BoxFuture, EventPriority, EventRwHandler, PluginManager};
    use crate::server::Server;
    use pumpkin_data::{BlockDirection, BlockId, BlockStateId};
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::world::BlockFlags;

    const OVERWORLD: &str = "overworld";
    const NETHER: &str = "nether";

    impl SameWorld for &'static str {
        fn same_world(&self, other: &Self) -> bool {
            self == other
        }
    }

    fn neighbor_at(x: i32) -> UpdateKind {
        UpdateKind::Neighbor {
            source_position: BlockPos(Vector3::new(x, 0, 0)),
            direction: None,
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
        stack
            .remaining
            .iter()
            .map(|update| stack.worlds[usize::from(update.world)])
            .collect()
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

        let first = stack.remaining.pop().map(|update| {
            (
                stack.worlds[usize::from(update.world)],
                update.kind.position().0.x,
            )
        });
        assert_eq!(first, Some((OVERWORLD, 1)));

        stack.stage(&NETHER, std::iter::once(neighbor_at(10)));
        stack.stage(&OVERWORLD, std::iter::once(neighbor_at(11)));
        stack.promote_staged();

        assert_eq!(remaining_positions(&stack), vec![2, 11, 10]);
        assert_eq!(remaining_worlds(&stack), vec![OVERWORLD, OVERWORLD, NETHER]);
        // One handle per world, not per update.
        assert_eq!(stack.worlds, vec![OVERWORLD, NETHER]);
    }

    #[test]
    fn a_physics_listener_registered_mid_cascade_counts_at_once() {
        struct Veto;
        impl EventRwHandler<BlockPhysicsEvent> for Veto {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<Server>,
                event: &'a mut BlockPhysicsEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move { event.cancelled = true })
            }
        }

        let manager = PluginManager::new(Vec::new());
        PHYSICS_LISTENERS.set(Some(PhysicsListeners {
            handlers: manager.handlers.clone(),
            seen: None,
            listening: false,
        }));
        assert!(!physics_listeners());
        manager.register_blocking::<BlockPhysicsEvent, _>(
            Arc::new(Veto),
            EventPriority::Normal,
            None,
        );
        assert!(physics_listeners());
        PHYSICS_LISTENERS.set(None);
        assert!(!physics_listeners());
    }

    #[test]
    fn updates_past_the_last_world_slot_are_skipped() {
        let names: Vec<&'static str> = (0..=256)
            .map(|i| &*Box::leak(format!("world{i}").into_boxed_str()))
            .collect();
        let mut stack = UpdateStack::new(MAX_CHAINED_UPDATES);
        for (x, name) in (0..).zip(&names) {
            stack.stage(name, std::iter::once(neighbor_at(x)));
        }
        stack.promote_staged();

        // The 257th world gets no slot, so its update can't land in another world.
        assert_eq!(stack.remaining.len(), 256);
        assert!(stack.remaining.iter().all(|update| {
            stack.worlds[usize::from(update.world)] == names[update.kind.position().0.x as usize]
        }));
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
                neighbor_state_id: BlockStateId::AIR,
                flags: BlockFlags::NOTIFY_ALL,
                update_limit: UPDATE_LIMIT,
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
            PENDING_UPDATES.with(|pending| pending.borrow_mut().running = true);
            SHAPE_LIMIT.set(3);
            let _guard = CascadeGuard;
            panic!("block callback panicked");
        });
        assert!(result.is_err());
        assert!(!PENDING_UPDATES.with(|pending| pending.borrow().running));
        assert_eq!(SHAPE_LIMIT.get(), UPDATE_LIMIT);
    }
}
