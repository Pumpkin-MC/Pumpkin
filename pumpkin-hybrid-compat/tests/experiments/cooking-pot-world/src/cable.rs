use pumpkin_core::{
    block::entities::{BlockEntity, DynamicBlockEntityRegistration},
    world::{BlockFlags, World},
};
use pumpkin_data::{
    Block, BlockDirection, BlockStateId,
    block_registry::{
        BlockDrops, BlockRegistration, PropertyDefinition, PropertyKind, ShapeDefinition,
    },
    item::Item,
    item_registry::ItemRegistration,
};
use pumpkin_hybrid_compat::{
    Result,
    aot::{PreparedCableTick, prepare_cable_tick},
};
use pumpkin_nbt::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use rand::seq::SliceRandom;
use std::{
    num::NonZeroU32,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicI64, AtomicU8, Ordering},
    },
};

use super::energy::{FACING, Flow, TRANSFER, machine_port, register_tick};

pub(super) const TIN: &str = "techreborn:tin_cable";
const ID: &str = "techreborn:cable";
const RATE: i64 = 32;
const CAPACITY: i64 = RATE * 4;
const PROPERTIES: [&str; 8] = [
    "covered",
    "down",
    "east",
    "north",
    "south",
    "up",
    "waterlogged",
    "west",
];
static MODULE: OnceLock<PreparedCableTick> = OnceLock::new();
static STATES: OnceLock<TinStates> = OnceLock::new();

struct TinStates {
    base: pumpkin_data::RawBlockStateId,
    bare: [bool; 1 << PROPERTIES.len()],
    connected: [BlockStateId; 1 << FACING.len()],
}

impl TinStates {
    fn new(block: &Block) -> Self {
        let info = block.dynamic_info().unwrap();
        let mut bare = [false; 1 << PROPERTIES.len()];
        let connected = std::array::from_fn(|mask| {
            let properties = BlockDirection::all().map(|direction| {
                let name = FACING[usize::from(direction.to_index())];
                let value = if mask & usize::from(bit(direction)) != 0 {
                    "true"
                } else {
                    "false"
                };
                (name, value)
            });
            let index = usize::from(info.strict_index_from_props(&properties).unwrap());
            bare[index] = true;
            block.states[index].id
        });
        Self {
            base: info.base_state_id(),
            bare,
            connected,
        }
    }

    fn is_bare(&self, state: BlockStateId) -> bool {
        state
            .as_raw()
            .checked_sub(self.base)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| self.bare.get(index))
            .copied()
            .unwrap_or(false)
    }
}

pub(super) fn register(jar: &Path) -> Result<DynamicBlockEntityRegistration> {
    let module = prepare_cable_tick(jar, Path::new(".aot-cache"))?;
    println!(
        "Tech Reborn Cable ELF: {} (cache hit: {})",
        module.module.display(),
        module.cache_hit
    );
    MODULE
        .set(module)
        .map_err(|_| "Tech Reborn Cable module already installed")?;
    let core = ShapeDefinition::Boxes(vec![[0.375, 0.375, 0.375, 0.625, 0.625, 0.625]]);
    let block = Block::register_dynamic(BlockRegistration {
        key: TIN.into(),
        properties: PROPERTIES
            .map(|name| PropertyDefinition {
                name: name.into(),
                kind: PropertyKind::Bool,
            })
            .to_vec(),
        default_state: PROPERTIES
            .map(|name| (name.into(), "false".into()))
            .to_vec(),
        hardness: 0.25,
        blast_resistance: 0.25,
        requires_correct_tool: false,
        sound_type: "metal".into(),
        luminance: 0,
        can_occlude: false,
        replaceable: false,
        map_color: 0,
        // shortcut: only the central cable has collision until dynamic states can own shapes.
        collision_shape: core.clone(),
        selection_shape: core,
        connect_rules: Vec::new(),
        drops: BlockDrops::SelfItem,
        tags: Vec::new(),
    })?;
    STATES
        .set(TinStates::new(block))
        .map_err(|_| "Tech Reborn tin cable states already installed")?;
    let item = Item::register_dynamic(ItemRegistration {
        key: TIN.into(),
        components: Vec::new(),
        max_stack_size: Some(64),
    })?;
    Ok(DynamicBlockEntityRegistration {
        block: Block::link_dynamic_item(TIN, item.id)?,
        id: ID,
        create: |nbt, pos| Arc::new(Cable::from_nbt(nbt, pos)),
    })
}

pub(super) struct Cable {
    pos: BlockPos,
    nbt: Mutex<NbtCompound>,
    order: u64,
    last_tick: AtomicI64,
    blocked: AtomicU8,
}

impl BlockEntity for Cable {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn resource_location(&self) -> &'static str {
        ID
    }

    fn get_position(&self) -> BlockPos {
        self.pos
    }

    fn from_nbt(nbt: &NbtCompound, pos: BlockPos) -> Self {
        Self {
            pos,
            nbt: Mutex::new(nbt.clone()),
            order: register_tick(),
            last_tick: AtomicI64::new(i64::MIN),
            blocked: AtomicU8::new(0),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.child_tags
            .extend(self.nbt.lock().unwrap().child_tags.clone());
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        Some(NbtCompound::new())
    }

    fn ordered_tick(&self) -> Option<u64> {
        Some(self.order)
    }

    fn tick(&self, world: &Arc<World>) {
        let tick = world.get_world_age();
        if self.last_tick.load(Ordering::Relaxed) == tick
            || !world
                .get_block_state_id_if_loaded(&self.pos)
                .is_some_and(|state| STATES.get().unwrap().is_bare(state))
        {
            return;
        }
        let Some(root) = world.get_block_entity(&self.pos) else {
            return;
        };
        if !root
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|live| std::ptr::eq(live, self))
        {
            return;
        }
        self.last_tick.store(tick, Ordering::Relaxed);
        let mut cables = vec![root];
        let mut endpoints = Vec::new();
        let mut index = 0;
        while let Some(entity) = cables.get(index).cloned() {
            let cable = from_entity(&entity);
            cable.gather(world, &entity, tick, &mut cables, &mut endpoints);
            index += 1;
        }
        distribute(world, &cables, &endpoints);
    }
}

impl Cable {
    pub(super) fn accept(&self, state: BlockStateId, side: BlockDirection, limit: i64) -> i64 {
        if !STATES.get().unwrap().is_bare(state)
            || self.blocked.load(Ordering::Relaxed) & bit(side) != 0
        {
            return 0;
        }
        let mut nbt = self.nbt.lock().unwrap();
        let current = nbt.get_long("energy").unwrap_or(0);
        if !(0..CAPACITY).contains(&current) {
            return 0;
        }
        let moved = TRANSFER
            .get()
            .unwrap()
            .amount(limit, RATE, CAPACITY - current, RATE, limit);
        nbt.put_long("energy", current + moved);
        moved
    }

    fn gather(
        &self,
        world: &Arc<World>,
        source: &Arc<dyn BlockEntity>,
        tick: i64,
        cables: &mut Vec<Arc<dyn BlockEntity>>,
        endpoints: &mut Vec<Endpoint>,
    ) {
        self.blocked.store(0, Ordering::Relaxed);
        let states = STATES.get().unwrap();
        let Some(state) = world
            .get_block_state_id_if_loaded(&self.pos)
            .filter(|&state| states.is_bare(state))
        else {
            return;
        };
        let mut mask = 0;
        for direction in BlockDirection::all() {
            let pos = self.pos.offset(direction.to_offset());
            let Some(neighbor) = world.get_block_state_id_if_loaded(&pos) else {
                continue;
            };
            let is_cable = states.is_bare(neighbor);
            if !is_cable
                && !matches!(
                    Block::from_state_id(neighbor).name,
                    super::generator::ID | super::energy::STORAGE
                )
            {
                continue;
            }
            let Some(entity) = world.get_block_entity(&pos) else {
                continue;
            };
            if is_cable {
                let Some(cable) = entity.as_any().downcast_ref::<Self>() else {
                    continue;
                };
                if cable.last_tick.load(Ordering::Relaxed) != tick {
                    // Cable ticks run in the serial block-entity phase.
                    cable.last_tick.store(tick, Ordering::Relaxed);
                    cables.push(entity);
                }
            } else if machine_port(entity.as_ref(), neighbor, direction.opposite()).is_some() {
                endpoints.push(Endpoint {
                    cable: source.clone(),
                    machine: entity,
                    direction,
                });
            } else {
                continue;
            }
            mask |= bit(direction);
        }
        let next = states.connected[usize::from(mask)];
        if state != next {
            world.set_block_state_if(&self.pos, next, BlockFlags::NOTIFY_LISTENERS, |id| {
                id == state
            });
        }
    }
}

fn from_entity(entity: &Arc<dyn BlockEntity>) -> &Cable {
    entity.as_any().downcast_ref::<Cable>().unwrap()
}

fn bit(direction: BlockDirection) -> u8 {
    1 << direction.to_index()
}

struct Endpoint {
    cable: Arc<dyn BlockEntity>,
    machine: Arc<dyn BlockEntity>,
    direction: BlockDirection,
}

impl Endpoint {
    fn transfer(&self, world: &World, flow: Flow, limit: i64, commit: bool) -> i64 {
        let pos = self.machine.get_position();
        if !world
            .get_block_entity(&pos)
            .is_some_and(|entity| Arc::ptr_eq(&entity, &self.machine))
        {
            return 0;
        }
        let Some(state) = world.get_block_state_id_if_loaded(&pos) else {
            return 0;
        };
        machine_port(self.machine.as_ref(), state, self.direction.opposite())
            .map_or(0, |port| port.transfer(world, &pos, flow, limit, commit))
    }
}

fn target_count(pending: usize) -> NonZeroU32 {
    NonZeroU32::new(u32::try_from(pending).expect("network fits in a u32")).unwrap()
}

fn dispatch(world: &World, endpoints: &[Endpoint], flow: Flow, requested: i64) -> i64 {
    if requested <= 0 || endpoints.is_empty() {
        return 0;
    }
    // The Java scheduler sorts by simulated throughput, shuffling ties first.
    let mut available: Vec<_> = endpoints
        .iter()
        .filter_map(|endpoint| {
            let amount = endpoint.transfer(world, flow, i64::MAX, false);
            (amount != 0).then_some((endpoint, amount))
        })
        .collect();
    if available.len() > 1 {
        available.shuffle(&mut rand::rng());
        available.sort_by_key(|&(_, amount)| amount);
    }
    let mut dispatched = 0;
    let module = MODULE.get().unwrap();
    let count = available.len();
    for (index, (endpoint, _)) in available.into_iter().enumerate() {
        let limit = module.dispatch_limit(requested, dispatched, target_count(count - index), RATE);
        let moved = endpoint.transfer(world, flow, limit, true);
        if moved != 0 {
            dispatched += moved;
            from_entity(&endpoint.cable)
                .blocked
                .fetch_or(bit(endpoint.direction), Ordering::Relaxed);
        }
    }
    dispatched
}

fn distribute(world: &World, cables: &[Arc<dyn BlockEntity>], endpoints: &[Endpoint]) {
    let capacity = i64::from(target_count(cables.len()).get()) * CAPACITY;
    let mut energy = cables
        .iter()
        .map(|entity| {
            from_entity(entity)
                .nbt
                .lock()
                .unwrap()
                .get_long("energy")
                .unwrap_or(0)
                .max(0)
        })
        .fold(0_i64, i64::saturating_add)
        .min(capacity);
    energy += dispatch(world, endpoints, Flow::Extract, capacity - energy);
    energy -= dispatch(world, endpoints, Flow::Insert, energy);
    let module = MODULE.get().unwrap();
    for (index, entity) in cables.iter().enumerate() {
        let cable = from_entity(entity);
        let share = module.buffer_share(energy, target_count(cables.len() - index));
        cable.nbt.lock().unwrap().put_long("energy", share);
        energy -= share;
    }
}

const LINE_Z: [i32; 2] = [2, 4];
const BRANCH: [BlockPos; 3] = [
    BlockPos::new(12, 150, 12),
    BlockPos::new(13, 150, 12),
    BlockPos::new(12, 150, 13),
];
const TWO_HOPS: [BlockPos; 3] = [
    BlockPos::new(2, 150, 14),
    BlockPos::new(3, 150, 14),
    BlockPos::new(4, 150, 14),
];
const BLOCKED: [BlockPos; 2] = [BlockPos::new(6, 150, 6), BlockPos::new(7, 150, 6)];

fn place(world: &Arc<World>, pos: BlockPos, energy: i64) {
    let block = Block::from_registry_key(TIN).unwrap();
    world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
    let entity = world.get_block_entity(&pos).unwrap();
    from_entity(&entity)
        .nbt
        .lock()
        .unwrap()
        .put_long("energy", energy);
}

pub(super) fn seed_lines(world: &Arc<World>, generator: &Block) {
    use super::{energy::place_storage, generator::place_seed};

    for (index, z) in LINE_Z.into_iter().enumerate() {
        let link = BlockPos::new(14, 150, z);
        if index == 1 {
            place(world, link, 0);
        }
        place_seed(
            world,
            generator,
            BlockPos::new(13, 150, z),
            400,
            400,
            0,
            None,
        );
        place_storage(world, BlockPos::new(15, 150, z), BlockDirection::East, 0);
        if index == 0 {
            place(world, link, 0);
        }
    }
}

pub(super) fn seed_buffers(world: &Arc<World>) {
    for (z, amount) in [(7, 33), (9, 257)] {
        place(world, BlockPos::new(10, 150, z), amount);
        place(world, BlockPos::new(11, 150, z), 0);
    }
    place(world, BRANCH[0], 65);
    super::energy::place_storage(world, BRANCH[1], BlockDirection::East, 39_997);
    super::energy::place_storage(world, BRANCH[2], BlockDirection::South, 0);
    place(world, TWO_HOPS[0], 41);
    place(world, TWO_HOPS[1], 0);
    super::energy::place_storage(world, TWO_HOPS[2], BlockDirection::East, 0);
    place(world, BLOCKED[0], 41);
    super::energy::place_storage(world, BLOCKED[1], BlockDirection::West, 0);
}

fn read(world: &World, pos: BlockPos) -> i64 {
    let entity = world.get_block_entity(&pos).unwrap();
    let mut nbt = NbtCompound::new();
    entity.write_internal(&mut nbt);
    if entity.resource_location() == ID {
        nbt.get_long("energy").unwrap()
    } else {
        nbt.get_compound("PowerAcceptor")
            .unwrap()
            .get_long("energy")
            .unwrap()
    }
}

pub(super) fn assert_tick(world: &World, tick: i32, freshly_placed: bool) {
    for (index, z) in LINE_Z.into_iter().enumerate() {
        let [source, link, target] = [13, 14, 15].map(|x| BlockPos::new(x, 150, z));
        let order = |pos| {
            world
                .get_block_entity(&pos)
                .unwrap()
                .ordered_tick()
                .unwrap()
        };
        let cable_first = order(link) < order(source);
        if freshly_placed {
            assert_eq!(cable_first, index == 1);
        }
        let delayed = i64::from(if tick == 1 { index == 1 } else { cable_first }) * 10;
        assert_eq!(
            [read(world, source), read(world, link), read(world, target)],
            [delayed, 0, i64::from(tick) * 10 - delayed],
            "cable line at z={z} after tick {tick}"
        );
    }
    for (z, expected) in [(7, [16, 17]), (9, [128, 128])] {
        let mut buffers = [10, 11].map(|x| read(world, BlockPos::new(x, 150, z)));
        if !freshly_placed {
            buffers.sort_unstable();
        }
        assert_eq!(buffers, expected, "cable buffers at z={z}");
    }
    let branch = if tick == 1 {
        [30, 40_000, 32]
    } else {
        [0, 40_000, 62]
    };
    assert_eq!(BRANCH.map(|pos| read(world, pos)), branch);
    let mut two_hops = TWO_HOPS.map(|pos| read(world, pos));
    if !freshly_placed {
        two_hops[..2].sort_unstable();
    }
    assert_eq!(two_hops, if tick == 1 { [4, 5, 32] } else { [0, 0, 41] });
    assert_eq!(BLOCKED.map(|pos| read(world, pos)), [41, 0]);
    println!("TECH_REBORN_CABLE_TICK_OK {tick}");
}

pub(super) fn break_line(world: &Arc<World>) -> (BlockPos, i64) {
    let link = BlockPos::new(14, 150, LINE_Z[0]);
    let target = BlockPos::new(15, 150, LINE_Z[0]);
    world.set_block_state(&link, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
    for (z, property) in [(7, "waterlogged"), (9, "covered")] {
        let pos = BlockPos::new(10, 150, z);
        let (block, state) = world.get_block_and_state(&pos);
        let info = block.dynamic_info().unwrap();
        let index = info.state_index(state.id).unwrap();
        let next = info.with_value(index, property, "true").unwrap();
        world.set_block_state(
            &pos,
            block.states[usize::from(next)].id,
            BlockFlags::NOTIFY_ALL,
        );
    }
    (target, read(world, target))
}

pub(super) fn assert_disconnected(world: &World, (target, expected): (BlockPos, i64)) {
    assert_eq!(read(world, target), expected);
    for z in [7, 9] {
        let (block, state) = world.get_block_and_state(&BlockPos::new(11, 150, z));
        let info = block.dynamic_info().unwrap();
        let index = info.state_index(state.id).unwrap();
        assert_eq!(info.value(index, "west"), Some("false"));
    }
    println!("TECH_REBORN_CABLE_BREAK_OK");
}
