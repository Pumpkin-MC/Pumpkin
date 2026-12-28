//! The update queue, vanilla `CollectingNeighborUpdater`.
//!
//! Updates queued while one runs go before its older siblings (depth first). The stacks live
//! per thread and keep their capacity, so a cascade doesn't allocate once warm. Entries name
//! their world by slot instead of holding an `Arc` each.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Weak};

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

// Only an actual removal needs a fresh notification if lookup rebuilds the entity.
pub(in crate::world) enum ComparatorOwner {
    Present(Arc<dyn BlockEntity>),
    Vacant(std::sync::OnceLock<Arc<dyn BlockEntity>>),
    Removed,
}

impl ComparatorOwner {
    fn observed(owner: Option<&Arc<dyn BlockEntity>>) -> Self {
        owner
            .cloned()
            .map_or_else(|| Self::Vacant(std::sync::OnceLock::new()), Self::Present)
    }

    fn entity(&self) -> Option<&Arc<dyn BlockEntity>> {
        match self {
            Self::Present(entity) => Some(entity),
            Self::Vacant(rebuilt) => rebuilt.get(),
            Self::Removed => None,
        }
    }
}

/// Readers share one notification. A second removal can leave the same input
/// vacant again while the first removal's physics event is still running.
pub(in crate::world) struct ComparatorUpdate {
    world: Arc<World>,
    input: BlockPos,
    read_from: BlockPos,
    block: BlockId,
    owner: ComparatorOwner,
}

impl ComparatorUpdate {
    /// A default lookup fills a passive vacancy without invalidating the
    /// allowed event. An actual removal needs its own rebuild notification.
    pub(in crate::world) fn record_rebuild(&self, entity: &Arc<dyn BlockEntity>) -> bool {
        match &self.owner {
            ComparatorOwner::Removed => true,
            ComparatorOwner::Vacant(rebuilt) => {
                let _ = rebuilt.set(entity.clone());
                false
            }
            ComparatorOwner::Present(_) => false,
        }
    }

    fn matches_owner(
        world: &World,
        input: &BlockPos,
        owner: Option<&Arc<dyn BlockEntity>>,
    ) -> bool {
        match (world.get_live_block_entity(input), owner) {
            (Some(current), Some(expected)) => Arc::ptr_eq(&current, expected),
            (None, None) => true,
            _ => false,
        }
    }

    pub(in crate::world) fn begin(
        world: &Arc<World>,
        input: BlockPos,
        read_from: BlockPos,
        block: BlockId,
        owner: ComparatorOwner,
    ) -> Option<Arc<Self>> {
        let entry = world.comparator_updates.entry(read_from);
        if !Self::matches_owner(world, &input, owner.entity()) {
            return None;
        }
        let update = Arc::new(Self {
            world: world.clone(),
            input,
            read_from,
            block,
            owner,
        });
        entry.insert(Arc::downgrade(&update));
        Some(update)
    }

    /// Share the input's current identity without superseding other readers.
    /// A neighbor update may be the first reader, with no pending notification.
    fn observe(
        world: &Arc<World>,
        input: BlockPos,
        owner: Option<&Arc<dyn BlockEntity>>,
        block: BlockId,
    ) -> Arc<Self> {
        let mut current = world.comparator_updates.entry(input).or_default();
        if let Some(update) = current.upgrade() {
            return update;
        }
        let update = Arc::new(Self {
            world: world.clone(),
            input,
            read_from: input,
            block,
            owner: ComparatorOwner::observed(owner),
        });
        *current = Arc::downgrade(&update);
        update
    }

    fn is_latest(&self) -> bool {
        self.world
            .comparator_updates
            .get(&self.read_from)
            .is_some_and(|current| std::ptr::eq(current.as_ptr(), self))
    }

    pub(in crate::world) fn dispatch_removal(notifications: &[Arc<Self>]) {
        let Some(first) = notifications.first() else {
            return;
        };
        let mut updates = Vec::new();
        for update in notifications {
            first
                .world
                .for_each_comparator(&update.read_from, |target| {
                    if let Some(reader) = ComparatorReader::capture(*target, update.clone()) {
                        updates.push(UpdateKind::Comparator(reader));
                    }
                });
        }
        if !updates.is_empty() {
            submit(&first.world, updates.into_iter());
        }
    }

    fn owner_is_current(&self) -> bool {
        // Reconstruction binds the vacancy before publishing the live entity.
        // Read in the opposite order so a newly visible owner always has a binding.
        let current = self.world.get_live_block_entity(&self.input);
        #[cfg(test)]
        crate::world::tests::rebuild_at(
            &self.world,
            self.input,
            crate::world::tests::RebuildPoint::Validation,
        );
        let Some(entity) = current else {
            return !matches!(self.owner, ComparatorOwner::Present(_));
        };
        self.owner
            .entity()
            .is_some_and(|expected| Arc::ptr_eq(&entity, expected))
    }

    pub(super) fn is_current(&self, target: &BlockPos) -> bool {
        self.world
            .get_block_state_id_if_loaded(&self.input)
            .is_some_and(|state| state.to_block().id == self.block)
            && self.owner_is_current()
            && self
                .world
                .get_block_state_id_if_loaded(target)
                .is_some_and(|state| state.to_block() == &Block::COMPARATOR)
            && self.is_latest()
    }
}

impl Drop for ComparatorUpdate {
    fn drop(&mut self) {
        self.world
            .comparator_updates
            .remove_if(&self.read_from, |_, current| {
                std::ptr::eq(current.as_ptr(), self)
            });
    }
}

/// Positions derived from a direction aren't stored, to keep the queue small.
#[derive(Clone)]
enum UpdateKind {
    Comparator(Arc<ComparatorReader>),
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
            Self::Comparator(ref reader) => reader.target,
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

struct ChestRead {
    reader: Option<Arc<dyn BlockEntity>>,
    identity: Arc<ComparatorUpdate>,
    first: Arc<dyn BlockEntity>,
    other_pos: Option<BlockPos>,
    second: Option<Arc<dyn BlockEntity>>,
}

impl ChestRead {
    fn is_current(&self, world: &World) -> bool {
        let pos = self.first.get_position();
        if self
            .reader
            .as_ref()
            .is_some_and(|reader| !world.is_registered_block_entity(reader))
            || !self.identity.is_latest()
            || !world.is_registered_block_entity(&self.first)
            || world
                .get_block_state_id_if_loaded(&pos)
                .and_then(|state| world.connected_chest(&pos, state))
                != self.other_pos
        {
            return false;
        }
        // A connected half without an entity can be filled during the first roll.
        self.other_pos.is_none_or(|other| {
            ComparatorUpdate::matches_owner(world, &other, self.second.as_ref())
        })
    }
}

struct ActiveComparator {
    target: BlockPos,
    state: BlockStateId,
    world: Arc<World>,
    update: Option<Arc<ComparatorUpdate>>,
    input: Option<BlockPos>,
    chest: Option<ChestRead>,
    ticket: Option<Arc<ChestTicket>>,
    supplemental: bool,
    superseded: bool,
}

impl ActiveComparator {
    fn current_state(&self) -> Option<BlockStateId> {
        use crate::block::blocks::redstone::comparator::ComparatorBlock;
        use pumpkin_data::block_properties::ComparatorLikeProperties;
        if self.superseded
            || self
                .update
                .as_ref()
                .is_some_and(|update| !update.is_current(&self.target))
            || self.chest.as_ref().is_some_and(|chest| {
                !chest.is_current(&self.world)
                    || ComparatorBlock::analog_input(&self.world, self.target, self.state)
                        != Some(chest.first.get_position())
            })
        {
            return None;
        }
        let current = self.world.get_block_state_id_if_loaded(&self.target)?;
        if current == self.state {
            return Some(current);
        }
        // Facing selects the input. Mode and powered state can change during the read.
        if current.to_block() != &Block::COMPARATOR {
            return None;
        }
        let facing = ComparatorLikeProperties::from_state_id(self.state).facing;
        (ComparatorLikeProperties::from_state_id(current).facing == facing).then_some(current)
    }
}

struct UpdateStack<W> {
    worlds: Vec<W>,
    remaining: Vec<QueuedUpdate>,
    staged: Vec<QueuedUpdate>,
    active_comparator: Option<ActiveComparator>,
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
            active_comparator: None,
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
            // A side neighbor can trigger a read of a different inventory. Only
            // a new notification for that input and reader supersedes the read.
            if let UpdateKind::Comparator(reader) = &kind
                && let Some(active) = &mut self.active_comparator
                && active.target == reader.target
                && active.input == Some(reader.update.read_from)
                && Arc::ptr_eq(&active.world, &reader.update.world)
            {
                active.superseded = true;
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

// A direct comparator tick can start a neighbor cascade inside its loot callback.
// Restore the outer calculation even if that cascade unwinds.
struct ReaderGuard(Option<ActiveComparator>);

impl Drop for ReaderGuard {
    fn drop(&mut self) {
        PENDING_UPDATES.with_borrow_mut(|stack| stack.active_comparator = self.0.take());
    }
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

fn with_observed_owner(
    world: &Arc<World>,
    input: BlockPos,
    owner: Option<&Arc<dyn BlockEntity>>,
    register: impl FnOnce(Option<&Arc<dyn BlockEntity>>) -> Option<Arc<ComparatorUpdate>>,
) -> Option<Arc<ComparatorUpdate>> {
    if owner.is_some() {
        return register(owner);
    }
    #[cfg(test)]
    crate::world::tests::rebuild_at(
        world,
        input,
        crate::world::tests::RebuildPoint::Registration,
    );

    // Default reconstruction takes the pending-record lock before looking for
    // readers. Recheck a vacancy and register under that same lock so either
    // we see the rebuilt entity or reconstruction sees our notification.
    world
        .level
        .read_chunk_sync(&input.chunk_position(), |chunk| {
            let _pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            register(world.get_live_block_entity(&input).as_ref())
        })
        .flatten()
}

/// Register both halves before dispatch. A callback on either half can
/// supersede the entire pair, including readers that have not run yet.
pub(in crate::world) fn collect_comparator_readers<'a>(
    world: &Arc<World>,
    input: BlockPos,
    other: Option<BlockPos>,
    block: BlockId,
    owner: impl Fn() -> Option<&'a Arc<dyn BlockEntity>>,
    readers: &mut Vec<(BlockPos, Arc<ComparatorUpdate>)>,
) {
    for read_from in std::iter::once(input).chain(other) {
        let batch = std::cell::OnceCell::new();
        world.for_each_comparator(&read_from, |target| {
            if let Some(update) = batch.get_or_init(|| {
                with_observed_owner(world, input, owner(), |current| {
                    ComparatorUpdate::begin(
                        world,
                        input,
                        read_from,
                        block,
                        ComparatorOwner::observed(current),
                    )
                })
            }) {
                readers.push((*target, update.clone()));
            }
        });
    }
}

/// A side block can trigger a read of a different inventory. Capture it
/// before physics or a sibling's loot callback can replace it.
pub(super) struct AnalogInput {
    position: Option<BlockPos>,
    identity: Option<Arc<ComparatorUpdate>>,
}

impl AnalogInput {
    pub(super) fn capture(world: &Arc<World>, target: BlockPos, state: BlockStateId) -> Self {
        use crate::block::blocks::redstone::comparator::ComparatorBlock;
        let position = ComparatorBlock::analog_input(world, target, state);
        let identity = position.and_then(|pos| {
            let block = world.get_block_state_id_if_loaded(&pos)?.to_block().id;
            // Loading a saved inventory during physics must not look like a replacement.
            let owner = world.get_existing_block_entity(&pos);
            with_observed_owner(world, pos, owner.as_ref(), |current| {
                Some(ComparatorUpdate::observe(world, pos, current, block))
            })
        });
        Self { position, identity }
    }

    pub(super) fn is_current(&self, world: &World, target: BlockPos, state: BlockStateId) -> bool {
        use crate::block::blocks::redstone::comparator::ComparatorBlock;
        self.identity
            .as_ref()
            .is_none_or(|current| current.is_current(&target))
            && ComparatorBlock::analog_input(world, target, state) == self.position
    }
}

pub(super) struct ComparatorReader {
    target: BlockPos,
    pub(super) update: Arc<ComparatorUpdate>,
    pub(super) input: AnalogInput,
}

impl ComparatorReader {
    fn capture(target: BlockPos, update: Arc<ComparatorUpdate>) -> Option<Arc<Self>> {
        let world = &update.world;
        let state = world.get_block_state_id_if_loaded(&target)?;
        if state.to_block() != &Block::COMPARATOR {
            return None;
        }
        let input = AnalogInput::capture(world, target, state);
        Some(Arc::new(Self {
            target,
            update,
            input,
        }))
    }

    fn current_state(&self) -> Option<BlockStateId> {
        let world = &self.update.world;
        let state = world.get_block_state_id_if_loaded(&self.target)?;
        (self.update.is_current(&self.target) && self.input.is_current(world, self.target, state))
            .then_some(state)
    }
}

pub(in crate::world) struct TemplateInput {
    pub(in crate::world) entity: Arc<dyn BlockEntity>,
    pub(in crate::world) block: BlockId,
    pub(in crate::world) readers: Vec<(BlockPos, bool)>,
}

pub(in crate::world) fn refresh_template_readers(world: &Arc<World>, inputs: Vec<TemplateInput>) {
    // Track the whole batch before accepting any source or capturing any
    // reader. Discover positions without holding the registry mutex.
    let tickets = inputs
        .iter()
        .flat_map(|input| {
            let pos = input.entity.get_position();
            input.readers.iter().map(move |&(target, supplemental)| {
                supplemental
                    .then(|| ChestTicket::prepare(world, target, pos))
                    .flatten()
            })
        })
        .collect::<Vec<_>>();
    world.deferred_chests().begin(tickets.iter().flatten());
    let mut tickets = tickets.into_iter();
    let mut accepted = Vec::new();
    for input in inputs {
        let pos = input.entity.get_position();
        let update = ComparatorUpdate::begin(
            world,
            pos,
            pos,
            input.block,
            ComparatorOwner::Present(input.entity.clone()),
        );
        for ((target, supplemental), ticket) in input.readers.into_iter().zip(&mut tickets) {
            if let Some(update) = &update {
                accepted.push((target, update.clone(), supplemental, ticket));
            } else if let Some(ticket) = ticket {
                // A clean unload may have interrupted source registration.
                let retry = {
                    let mut work = world.deferred_chests();
                    work.was_unloaded(&ticket, &input.entity, pos) && work.recover(&ticket)
                };
                if retry {
                    world.restore_chest_reader(target);
                }
            }
        }
    }
    #[cfg(test)]
    crate::world::tests::interrupt_chest_read(crate::world::tests::ChestReadPoint::Source);
    let pending = accepted
        .into_iter()
        .map(|(target, update, supplemental, ticket)| {
            let reader = ComparatorReader::capture(target, update.clone());
            (reader, update, supplemental, ticket)
        })
        .collect::<Vec<_>>();
    #[cfg(test)]
    crate::world::tests::interrupt_chest_read(crate::world::tests::ChestReadPoint::Batch);
    for (reader, update, supplemental, ticket) in pending {
        if let Some(reader) = reader {
            reader.refresh(supplemental, ticket);
        } else if let Some(ticket) = ticket {
            ticket.retry_interrupted_read(&update, None);
        }
    }
}

impl ComparatorReader {
    fn refresh(&self, supplemental: bool, ticket: Option<Arc<ChestTicket>>) -> bool {
        #[cfg(test)]
        if ticket.is_some() {
            crate::world::tests::interrupt_chest_read(crate::world::tests::ChestReadPoint::Initial);
        }
        let completed = self.refresh_current(supplemental, ticket.clone());
        if !completed && let Some(ticket) = ticket {
            ticket.retry_interrupted_read(&self.update, self.input.identity.as_deref());
        }
        completed
    }

    fn refresh_current(&self, supplemental: bool, ticket: Option<Arc<ChestTicket>>) -> bool {
        let world = &self.update.world;
        let Some(state) = self.current_state() else {
            return false;
        };
        world.with_comparator_reader(self.target, state, Some(&self.update), || {
            PENDING_UPDATES.with_borrow_mut(|stack| {
                if let Some(active) = &mut stack.active_comparator {
                    active.supplemental = supplemental;
                    active.ticket = ticket;
                }
            });
            world.refresh_comparator(&self.target);
            world.comparator_reader_state(&self.target, state).is_some()
        })
    }
}

// Saved block entities lose their Arc identities across unload. Keep the
// outstanding work separately from the weak callbacks on each loot table.
struct ChestTicket {
    target: BlockPos,
    pair: [BlockPos; 2],
}

impl ChestTicket {
    fn prepare(world: &World, target: BlockPos, source: BlockPos) -> Option<Arc<Self>> {
        use crate::block::blocks::redstone::comparator::ComparatorBlock;
        let state = world.get_block_state_id_if_loaded(&target)?;
        if state.to_block() != &Block::COMPARATOR {
            return None;
        }
        let pos = ComparatorBlock::analog_input(world, target, state)?;
        let other = world.connected_chest(&pos, world.get_block_state_id_if_loaded(&pos)?)?;
        [pos, other].contains(&source).then(|| {
            Arc::new(Self {
                target,
                pair: [pos, other],
            })
        })
    }

    fn retry_interrupted_read(
        self: &Arc<Self>,
        source: &ComparatorUpdate,
        input: Option<&ComparatorUpdate>,
    ) {
        let world = &source.world;
        for update in std::iter::once(source).chain(input) {
            let Some(owner) = update.owner.entity() else {
                return;
            };
            if !world.is_registered_block_entity(owner)
                && !world
                    .deferred_chests()
                    .was_unloaded(self, owner, update.input)
            {
                return;
            }
        }
        // A clean unload may finish during capture or before validation.
        // Retry only this unfinished template read, never a saved mismatch.
        let retry = world.deferred_chests().recover(self);
        if retry {
            world.restore_chest_reader(self.target);
        }
    }

    fn touches(&self, chunk: pumpkin_util::math::vector2::Vector2<i32>) -> bool {
        self.target.chunk_position() == chunk
            || self.pair.iter().any(|pos| pos.chunk_position() == chunk)
    }
}

struct RegisteringChest {
    ticket: Weak<ChestTicket>,
    // Source and input may be captured on opposite sides of a reload.
    detached: Vec<(BlockPos, Weak<dyn BlockEntity>)>,
}

#[derive(Default)]
pub(in crate::world) struct DeferredChests {
    pending: rustc_hash::FxHashMap<BlockPos, Arc<ChestTicket>>,
    // Track replacements during owner validation without holding the live
    // map across loot locks. Only an overlapping unload needs a second look.
    registering: Vec<RegisteringChest>,
}

impl DeferredChests {
    fn begin<'a>(&mut self, tickets: impl Iterator<Item = &'a Arc<ChestTicket>>) {
        self.registering
            .retain(|old| old.ticket.strong_count() != 0);
        self.registering
            .extend(tickets.map(|ticket| RegisteringChest {
                ticket: Arc::downgrade(ticket),
                detached: Vec::new(),
            }));
    }

    fn recover(&mut self, ticket: &Arc<ChestTicket>) -> bool {
        if !self.registering.iter().any(|entry| {
            std::ptr::eq(entry.ticket.as_ptr(), Arc::as_ptr(ticket)) && !entry.detached.is_empty()
        }) {
            return false;
        }
        self.pending.contains_key(&ticket.target) || self.publish(ticket) == Some(true)
    }

    fn publish(&mut self, ticket: &Arc<ChestTicket>) -> Option<bool> {
        let index = self
            .registering
            .iter()
            .position(|entry| std::ptr::eq(entry.ticket.as_ptr(), Arc::as_ptr(ticket)))?;
        let unloaded = !self.registering.swap_remove(index).detached.is_empty();
        self.pending.insert(ticket.target, ticket.clone());
        Some(unloaded)
    }

    // Called under the chunk's live-map write guard. Only the exact owner
    // detached by a clean unload may finish validation after it disappears.
    pub(in crate::world) fn unloading(
        &mut self,
        live: &rustc_hash::FxHashMap<BlockPos, Arc<dyn BlockEntity>>,
    ) {
        for entry in &mut self.registering {
            if let Some(ticket) = entry.ticket.upgrade() {
                for pos in [ticket.target, ticket.pair[0], ticket.pair[1]] {
                    if let Some(owner) = live.get(&pos) {
                        entry.detached.push((pos, Arc::downgrade(owner)));
                    }
                }
            }
        }
    }

    fn was_unloaded(
        &self,
        ticket: &Arc<ChestTicket>,
        owner: &Arc<dyn BlockEntity>,
        pos: BlockPos,
    ) -> bool {
        self.registering
            .iter()
            .find(|entry| std::ptr::eq(entry.ticket.as_ptr(), Arc::as_ptr(ticket)))
            .is_some_and(|entry| {
                entry
                    .detached
                    .iter()
                    .any(|(at, old)| *at == pos && std::ptr::eq(old.as_ptr(), Arc::as_ptr(owner)))
            })
    }

    pub(in crate::world) fn invalidate(&mut self, pos: BlockPos) {
        let keep = |ticket: &ChestTicket| ticket.target != pos && !ticket.pair.contains(&pos);
        self.registering
            .retain(|entry| entry.ticket.upgrade().as_deref().is_some_and(keep));
        self.pending.retain(|_, ticket| keep(ticket));
    }

    pub(in crate::world) fn in_chunk(
        &self,
        chunk: pumpkin_util::math::vector2::Vector2<i32>,
    ) -> Vec<BlockPos> {
        self.pending
            .values()
            .filter(|ticket| ticket.touches(chunk))
            .map(|ticket| ticket.target)
            .collect()
    }
}

impl World {
    pub(in crate::world) fn deferred_chests(&self) -> std::sync::MutexGuard<'_, DeferredChests> {
        self.deferred_chests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A supplemental template read must not roll loot. Keep only the identities
/// needed to retry it once the ordinary consumer has populated the inventory.
pub(in crate::world) struct DeferredReader {
    ticket: Option<Arc<ChestTicket>>,
    world: Weak<World>,
    source: Weak<dyn BlockEntity>,
    target: Weak<dyn BlockEntity>,
    first: Weak<dyn BlockEntity>,
    second: Option<Weak<dyn BlockEntity>>,
    other: Option<BlockPos>,
}

impl DeferredReader {
    fn capture(
        world: &Arc<World>,
        source: &Arc<dyn BlockEntity>,
        target: &Arc<dyn BlockEntity>,
        first: &Arc<dyn BlockEntity>,
        other: Option<BlockPos>,
        second: Option<&Arc<dyn BlockEntity>>,
    ) -> Self {
        Self {
            ticket: None,
            world: Arc::downgrade(world),
            source: Arc::downgrade(source),
            target: Arc::downgrade(target),
            first: Arc::downgrade(first),
            second: second.map(Arc::downgrade),
            other,
        }
    }

    pub(in crate::world) fn same_target(&self, other: &Self) -> bool {
        self.target.ptr_eq(&other.target)
    }

    pub(in crate::world) fn live(&self) -> bool {
        self.world.strong_count() != 0
            && self.source.strong_count() != 0
            && self.target.strong_count() != 0
            && self.first.strong_count() != 0
            && self
                .second
                .as_ref()
                .is_none_or(|owner| owner.strong_count() != 0)
    }

    pub(in crate::world) fn resume(self) {
        use crate::block::blocks::redstone::comparator::ComparatorBlock;
        let (Some(world), Some(source), Some(target), Some(first)) = (
            self.world.upgrade(),
            self.source.upgrade(),
            self.target.upgrade(),
            self.first.upgrade(),
        ) else {
            return;
        };
        let pos = first.get_position();
        let reader = target.get_position();
        if !world.is_registered_block_entity(&source)
            || !world.is_registered_block_entity(&target)
            || !world.is_registered_block_entity(&first)
            || world
                .get_block_state_id_if_loaded(&reader)
                .and_then(|state| ComparatorBlock::analog_input(&world, reader, state))
                != Some(pos)
            || world
                .get_block_state_id_if_loaded(&pos)
                .and_then(|state| world.connected_chest(&pos, state))
                != self.other
        {
            return;
        }
        if let Some(other) = self.other {
            let second = self.second.as_ref().and_then(Weak::upgrade);
            if self.second.is_some() != second.is_some()
                || !ComparatorUpdate::matches_owner(&world, &other, second.as_ref())
            {
                return;
            }
        }
        let input = source.get_position();
        let Some(state) = world.get_block_state_id_if_loaded(&input) else {
            return;
        };
        let update = ComparatorUpdate::observe(&world, input, Some(&source), state.to_block().id);
        if let Some(ticket) = &self.ticket
            && !world
                .deferred_chests()
                .pending
                .get(&reader)
                .is_some_and(|p| Arc::ptr_eq(ticket, p))
        {
            return;
        }
        let Some(captured) = ComparatorReader::capture(reader, update) else {
            return;
        };
        #[cfg(test)]
        crate::world::tests::interrupt_chest_read(crate::world::tests::ChestReadPoint::Resume);
        let next = ChestTicket::prepare(&world, reader, captured.update.input);
        world.deferred_chests().begin(next.iter());
        if captured.refresh(true, next)
            && let Some(ticket) = &self.ticket
        {
            // A new pending roll can rearm the same reader during refresh.
            let mut work = world.deferred_chests();
            if work
                .pending
                .get(&reader)
                .is_some_and(|p| Arc::ptr_eq(p, ticket))
            {
                work.pending.remove(&reader);
            }
        }
    }
}

impl World {
    /// Returns true for an additional template read, which may only inspect
    /// existing slots. A pending roll also invalidates this power calculation.
    pub(crate) fn template_chest_read(
        &self,
        first: &Arc<dyn BlockEntity>,
        other: Option<BlockPos>,
        second: Option<&Arc<dyn BlockEntity>>,
    ) -> bool {
        let mut missed_activation = None;
        let supplemental = PENDING_UPDATES.with_borrow_mut(|stack| {
            let Some(active) = stack.active_comparator.as_mut().filter(|a| {
                a.supplemental
                    && a.input == Some(first.get_position())
                    && std::ptr::eq(self, a.world.as_ref())
            }) else {
                return false;
            };
            let Some(source) = active
                .update
                .as_ref()
                .and_then(|update| update.owner.entity())
            else {
                return true;
            };
            // The neighboring chunk can be loaded before its saved comparator
            // has been activated. Promote that record without filling a vacancy.
            let target = if source.get_position() == first.get_position()
                || Some(source.get_position()) == other
            {
                self.get_existing_block_entity(&active.target)
            } else {
                None
            };
            #[cfg(test)]
            crate::world::tests::interrupt_chest_read(crate::world::tests::ChestReadPoint::Capture);
            let ticket = active.ticket.as_ref().filter(|ticket| {
                second.is_some()
                    && ticket.pair[0] == first.get_position()
                    && Some(ticket.pair[1]) == other
            });
            let valid = |owner: &Arc<dyn BlockEntity>| {
                self.is_registered_block_entity(owner)
                    || ticket.is_some_and(|ticket| {
                        let pos = owner.get_position();
                        self.deferred_chests().was_unloaded(ticket, owner, pos)
                    })
            };
            let target = target.filter(|target| {
                let current = valid(target);
                #[cfg(test)]
                crate::world::tests::interrupt_chest_read(
                    crate::world::tests::ChestReadPoint::Validation,
                );
                current && valid(source) && valid(first) && second.is_none_or(valid)
            });
            for chest in std::iter::once(first).chain(second) {
                let reader = target.as_ref().map(|target| {
                    DeferredReader::capture(&active.world, source, target, first, other, second)
                });
                #[cfg(test)]
                if reader.is_some() && chest.has_loot_table() {
                    crate::world::tests::interrupt_chest_read(
                        crate::world::tests::ChestReadPoint::Publication,
                    );
                }
                let pending = crate::world::loot::defer_chest_reader(chest, reader, |reader| {
                    if let Some(ticket) = ticket {
                        let Some(unloaded) = self.deferred_chests().publish(ticket) else {
                            return false;
                        };
                        reader.ticket = Some(ticket.clone());
                        if unloaded {
                            missed_activation = Some((active.world.clone(), active.target));
                        }
                    }
                    true
                });
                if pending {
                    active.superseded = true;
                    break;
                }
            }
            true
        });
        if let Some((world, target)) = missed_activation {
            world.restore_chest_reader(target);
        }
        supplemental
    }

    /// Unloading invalidates weak readers. Recheck the saved circuit without
    /// rolling either inventory or sending physics events during activation.
    pub(in crate::world) fn restore_chest_reader(self: &Arc<Self>, target: BlockPos) {
        use crate::block::blocks::redstone::comparator::ComparatorBlock;
        let Some(ticket) = self.deferred_chests().pending.get(&target).cloned() else {
            return;
        };
        let Some(pos) = self
            .get_block_state_id_if_loaded(&target)
            .filter(|state| state.to_block() == &Block::COMPARATOR)
            .and_then(|state| ComparatorBlock::analog_input(self, target, state))
        else {
            return;
        };
        let Some(other) = self
            .get_block_state_id_if_loaded(&pos)
            .and_then(|state| self.connected_chest(&pos, state))
        else {
            return;
        };
        if ticket.pair != [pos, other] {
            return;
        }
        if let (Some(reader), Some(first), Some(second)) = (
            self.get_existing_block_entity(&target),
            self.get_existing_block_entity(&pos),
            self.get_existing_block_entity(&other),
        ) {
            // An in-flight read can still hold the pre-unload notification.
            // Reuse a current notification, never the detached inventory's.
            // Either half can notify readers of this position.
            if let Some(old) = self.comparator_notification_at(&pos)
                && !old.owner_is_current()
                && self.is_registered_block_entity(&first)
                && self.is_registered_block_entity(&second)
            {
                self.comparator_updates.remove_if(&pos, |_, entry| {
                    std::ptr::eq(entry.as_ptr(), Arc::as_ptr(&old))
                });
            }
            // The roll may have finished while the reader was absent. The
            // supplemental read defers again only if loot is still pending.
            let mut restored =
                DeferredReader::capture(self, &first, &reader, &first, Some(other), Some(&second));
            restored.ticket = Some(ticket);
            restored.resume();
        }
    }
}

pub(in crate::world) fn update_comparators<'a>(
    world: &Arc<World>,
    input: BlockPos,
    other: Option<BlockPos>,
    block: BlockId,
    owner: impl Fn() -> Option<&'a Arc<dyn BlockEntity>>,
) {
    let mut readers = Vec::new();
    collect_comparator_readers(world, input, other, block, owner, &mut readers);
    let updates = readers
        .into_iter()
        .filter_map(|(target, update)| {
            ComparatorReader::capture(target, update).map(UpdateKind::Comparator)
        })
        .collect::<Vec<_>>();
    if !updates.is_empty() {
        submit(world, updates.into_iter());
    }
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

impl World {
    fn comparator_notification_at(&self, position: &BlockPos) -> Option<Arc<ComparatorUpdate>> {
        self.comparator_updates
            .get(position)
            .and_then(|pending| pending.upgrade())
    }

    pub(in crate::world) fn pending_comparator_update(
        &self,
        position: &BlockPos,
    ) -> Option<Arc<ComparatorUpdate>> {
        self.comparator_notification_at(position)
            .filter(|update| update.input == *position)
    }

    pub(crate) fn read_comparator_power(
        self: &Arc<Self>,
        target: BlockPos,
        state: BlockStateId,
        read: impl FnOnce() -> u8,
    ) -> Option<(u8, BlockStateId)> {
        self.with_comparator_reader(target, state, None, || {
            let power = read();
            Some((power, self.comparator_reader_state(&target, state)?))
        })
    }

    pub(super) fn with_comparator_reader<R>(
        self: &Arc<Self>,
        target: BlockPos,
        state: BlockStateId,
        update: Option<&Arc<ComparatorUpdate>>,
        read: impl FnOnce() -> R,
    ) -> R {
        let _guard = ReaderGuard(PENDING_UPDATES.with_borrow_mut(|stack| {
            stack.active_comparator.replace(ActiveComparator {
                target,
                state,
                world: self.clone(),
                update: update.cloned(),
                input: None,
                chest: None,
                ticket: None,
                supplemental: false,
                superseded: false,
            })
        }));
        read()
    }

    /// A loot callback may replace either half on another thread, outside this cascade.
    pub(crate) fn track_chest_read(
        &self,
        block: BlockId,
        first: &Arc<dyn BlockEntity>,
        other_pos: Option<BlockPos>,
        second: Option<&Arc<dyn BlockEntity>>,
    ) {
        PENDING_UPDATES.with_borrow_mut(|stack| {
            if let Some(active) = &mut stack.active_comparator
                && active.input == Some(first.get_position())
                && std::ptr::eq(self, active.world.as_ref())
                && active.chest.is_none()
            {
                active.chest = Some(ChestRead {
                    reader: self.get_live_block_entity(&active.target),
                    identity: ComparatorUpdate::observe(
                        &active.world,
                        first.get_position(),
                        Some(first),
                        block,
                    ),
                    first: first.clone(),
                    other_pos,
                    second: second.cloned(),
                });
            }
        });
    }

    pub(crate) fn track_comparator_input(&self, target: &BlockPos, input: BlockPos) {
        PENDING_UPDATES.with_borrow_mut(|stack| {
            if let Some(active) = &mut stack.active_comparator
                && active.target == *target
                && std::ptr::eq(self, active.world.as_ref())
            {
                active.input.get_or_insert(input);
            }
        });
    }

    /// Return the surviving reader's state after a loot callback. Reads outside
    /// neighbor dispatch keep the state supplied by their caller.
    pub(crate) fn comparator_reader_state(
        &self,
        target: &BlockPos,
        state: BlockStateId,
    ) -> Option<BlockStateId> {
        PENDING_UPDATES.with_borrow(|stack| {
            stack
                .active_comparator
                .as_ref()
                .filter(|active| {
                    active.target == *target && std::ptr::eq(self, active.world.as_ref())
                })
                .map_or(Some(state), ActiveComparator::current_state)
        })
    }

    pub(crate) fn comparator_input_is_current(&self, input: &BlockPos) -> bool {
        PENDING_UPDATES.with_borrow(|stack| {
            stack.active_comparator.as_ref().is_none_or(|active| {
                active.input != Some(*input)
                    || !std::ptr::eq(self, active.world.as_ref())
                    || active.current_state().is_some()
            })
        })
    }
}

fn execute(world: &Arc<World>, kind: UpdateKind) {
    match kind {
        UpdateKind::Comparator(reader) => {
            if reader.current_state().is_some() {
                world.execute_neighbor_update(
                    &reader.target,
                    &reader.target,
                    reader.update.block.to_block(),
                    false,
                    Some(&reader),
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
