//! The blocks of a 1.21.1 mod, whose own classes answer what the engine asks of a block: its
//! use, placement, survival, neighbours, ticks and removal, and the block entities they make,
//! which compile with Minecraft's own `BlockEntity` (`remap::official`).
//!
//! Threads: each hook enters the module through its lock, and what is behind a mutex here is
//! never held across a call of the module.

use super::{MODULE, Object, add, argument, constant, deferred, living, position, reclaimable, state, state_id, together, values::helper, warn, world};
use crate::formations_processors::pairs;
use pumpkin_core::world::explosion::BlockInteraction;
use pumpkin_core::{
    block::{
        BlockBehaviour, BonemealArgs, BrokenArgs, CanPlaceAtArgs, ExplodeArgs, GetStateForNeighborUpdateArgs, NormalUseArgs, OnPlaceArgs,
        OnScheduledTickArgs, OnStateReplacedArgs, OnSyncedBlockEventArgs, PlacedArgs, PlayerPlacedArgs, RandomTickArgs, UseWithItemArgs,
        blocks::{dynamic::DynamicBlock, redstone::block_receives_redstone_power}, entities::{BlockEntity, create_block_entity_for_state}, registry::{BlockActionResult, BlockRegistry, default_registry},
    },
    entity::{EntityBase, player::Player},
    world::World,
};
use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, BlockStateId, RawBlockStateId,
    block_properties::has_random_ticks,
    block_registry::{ShapeDefinition, StateShapes},
    fluid::Fluid,
    item_stack::ItemStack,
};
use pumpkin_hybrid_compat::aot::general_runtime::retain_word;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::{Hand, math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3}};
use std::{
    cell::RefCell,
    collections::HashSet,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError, Weak},
};

const STATE: &str = "Lnet/minecraft/world/level/block/state/BlockState;";
const LEVEL: &str = "Lnet/minecraft/world/level/Level;";
const POS: &str = "Lnet/minecraft/core/BlockPos;";
const PLAYER: &str = "Lnet/minecraft/world/entity/player/Player;";
const STACK: &str = "Lnet/minecraft/world/item/ItemStack;";
const HIT: &str = "Lnet/minecraft/world/phys/BlockHitResult;";
const CONTEXT: &str = "Lnet/minecraft/world/item/context/BlockPlaceContext;";

/// Whether the module compiles Minecraft's `BlockEntity`, as a 1.21.1 mod's does.
pub(super) fn compiled() -> bool {
    MODULE.get().is_some_and(|module| module.compiles("net/minecraft/world/level/block/entity/BlockEntity"))
}

/// Vanilla's block classes whose engine behaviour serves any block of them: it reads the block it
/// is given and the tags.
const ENGINE: [&str; 14] = [
    "RotatedPillarBlock", "SlabBlock", "StairBlock", "DoorBlock", "TrapDoorBlock", "WallBlock", "FenceBlock",
    "FenceGateBlock", "ButtonBlock", "PressurePlateBlock", "LeavesBlock", "LadderBlock", "LanternBlock", "IronBarsBlock",
];

/// The engine's behaviour of a mod's block of a vanilla class, whose states are in the order the
/// engine reads them by.
fn engine_behaviour(registry: &BlockRegistry, class: &str, block: &Block) -> Option<Arc<dyn BlockBehaviour>> {
    ENGINE.contains(&class.strip_prefix("net/minecraft/world/level/block/")?).then_some(())?;
    let model = deferred::model_of(class)?;
    let same = block.states.len() == model.states.len()
        && block.states.iter().zip(model.states).all(|(own, model)| pairs(own) == pairs(model));
    if !same {
        warn(&format!("{}: sus estados no son los de {}, sin su comportamiento", block.name, model.name));
        return None;
    }
    registry.get_pumpkin_block(model.id).cloned()
}

/// The behaviours of the mods' own block classes, for the engine's registry.
pub(super) fn behaviours() -> Vec<(BlockId, Arc<dyn BlockBehaviour>)> {
    if !compiled() {
        return Vec::new();
    }
    let registry = default_registry();
    deferred::registered_blocks()
        .into_iter()
        .filter_map(|(index, class, block)| {
            if MODULE.get()?.is_hosted(&class) {
                return Some((block.id, Arc::new(CodeBlock { index, class }) as Arc<dyn BlockBehaviour>));
            }
            Some((block.id, engine_behaviour(&registry, &class, block)?))
        })
        .collect()
}

const FULL: [f64; 6] = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];

fn corners(one: BoundingBox) -> [f64; 6] {
    [one.min.x, one.min.y, one.min.z, one.max.x, one.max.y, one.max.z]
}

fn definition(boxes: &[[f64; 6]]) -> ShapeDefinition {
    if boxes.is_empty() { ShapeDefinition::Empty } else { ShapeDefinition::Boxes(boxes.to_vec()) }
}

/// The boxes of a block's state, as vanilla's block of the same class has them.
fn model_shapes(state: &BlockState) -> StateShapes {
    let boxes = |all: &mut dyn Iterator<Item = BoundingBox>| -> Vec<[f64; 6]> { all.map(corners).collect() };
    let mut selection = boxes(&mut state.get_block_outline_shapes());
    // The engine adds the water to the outline of any waterlogged state.
    if state.is_waterlogged() {
        selection.pop();
    }
    StateShapes { collision: definition(&boxes(&mut state.get_block_collision_shapes())), selection: definition(&selection) }
}

/// Gives the mods' blocks what their classes say of each state: its shapes, for the engine's
/// registry, and whether it ticks at random. Returns the states that do. Before the world.
pub(super) fn settle() -> HashSet<RawBlockStateId> {
    deferred::settle_chances();
    let mut ticking = HashSet::new();
    if !compiled() {
        return ticking;
    }
    for (index, class, block) in deferred::registered_blocks() {
        let Some((collides, ticks)) = deferred::block_traits(index) else { continue };
        let vanilla = ENGINE
            .iter()
            .map(|name| format!("net/minecraft/world/level/block/{name}"))
            .find(|of| *of == class || deferred::is_a(&class, of));
        let model = vanilla.and_then(|class| deferred::model_of(&class)).filter(|model| {
            block.states.len() == model.states.len() && block.states.iter().zip(model.states).all(|(own, model)| pairs(own) == pairs(model))
        });
        let code = CodeBlock { index, class };
        let shaped = |name: &str, id: BlockStateId| {
            // shortcut: the level is nobody's, so a shape that asks it for a neighbour or a block
            // entity is the block's default; ask again in play when a mod's `dynamicShape` matters.
            code.run(name, SHAPE, || {
                let nothing = constant(Object::Inert, |known| matches!(known, Object::Inert));
                Some(vec![state_word(id), nothing, pos_word(&BlockPos::new(0, 0, 0)), nothing])
            }, |word| match argument(word)? {
                Object::Shape(boxes) => Some(definition(&boxes)),
                Object::FullShape => Some(ShapeDefinition::FullCube),
                _ => None,
            })
        };
        let mut shapes = Vec::with_capacity(block.states.len());
        for (at, state) in block.states.iter().enumerate() {
            let model = model.map(|model| &model.states[at]);
            let ticks = code
                .run("isRandomlyTicking", &format!("({STATE})Z"), || Some(vec![state_word(state.id)]), |word| Some(word != 0))
                .unwrap_or(ticks && model.is_none_or(|model| has_random_ticks(model.id)));
            if ticks {
                ticking.insert(state.id.as_raw());
            }
            let model = model.map(model_shapes);
            let own = shaped("getShape", state.id);
            let selection = own.clone().or_else(|| Some(model.as_ref()?.selection.clone())).unwrap_or(ShapeDefinition::FullCube);
            let collision = if collides {
                shaped("getCollisionShape", state.id)
                    .or(own)
                    .or_else(|| Some(model?.collision))
                    .unwrap_or(ShapeDefinition::FullCube)
            } else {
                ShapeDefinition::Empty
            };
            shapes.push(StateShapes { collision, selection });
        }
        match Block::set_dynamic_shapes(block.name, &shapes) {
            Ok(block) => deferred::set_registered(index, block),
            Err(error) => warn(&format!("{}: sus formas: {error}", block.name)),
        }
    }
    println!("Estados de los mods con ticks aleatorios: {}", ticking.len());
    ticking
}

/// The world's own handle.
fn shared(world: &World) -> Option<Arc<World>> {
    let server = super::SERVER.get().and_then(Weak::upgrade)?;
    server.worlds.load().iter().find(|other| std::ptr::eq(Arc::as_ptr(other), world)).cloned()
}

fn pos_word(pos: &BlockPos) -> i64 {
    add(Object::Pos(pos.0.x, pos.0.y, pos.0.z))
}

fn level_word(world: &Arc<World>) -> i64 {
    add(Object::World(world.clone()))
}

fn state_word(id: BlockStateId) -> i64 {
    state(id.as_raw())
}

const RANDOM: &str = "Lnet/minecraft/util/RandomSource;";

fn bonemeal(args: &BonemealArgs<'_>) -> Option<Vec<i64>> {
    Some(vec![level_word(args.world), add(Object::LevelRandom), pos_word(args.position), state_word(args.state_id)])
}

const SHAPE: &str = "(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/BlockGetter;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/phys/shapes/CollisionContext;)Lnet/minecraft/world/phys/shapes/VoxelShape;";

/// A mod's block of a class of its own, by its index in `deferred`.
struct CodeBlock {
    index: usize,
    class: String,
}

impl CodeBlock {
    /// The nearest class up its chain that compiles the method.
    fn declaring(&self, name: &str, descriptor: &str) -> Option<&str> {
        let module = MODULE.get()?;
        std::iter::successors(Some(self.class.as_str()), |class| module.hosted_super(class))
            .find(|class| module.has(class, name, descriptor))
    }

    /// Runs one of its methods, when it has it, and reads its result before what it made goes.
    fn run<R>(
        &self,
        name: &str,
        descriptor: &str,
        words: impl FnOnce() -> Option<Vec<i64>>,
        read: impl FnOnce(i64) -> Option<R>,
    ) -> Option<R> {
        let class = self.declaring(name, descriptor)?;
        reclaimable(MODULE.get()?, || together(|| read(self.call(class, name, descriptor, words()?)?))).ok()?
    }

    fn call(&self, class: &str, name: &str, descriptor: &str, words: Vec<i64>) -> Option<i64> {
        let mut all = vec![add(Object::ModBlock(self.index))];
        all.extend(words);
        match MODULE.get()?.call(class, name, descriptor, &all) {
            Ok((0, result)) => {
                if super::trace_on() && matches!(name, "getStateForPlacement" | "canSurvive" | "useWithoutItem" | "useItemOn" | "getTicker" | "onExplosionHit") {
                    eprintln!("BLOQUE {class}.{name} -> {result:x}");
                }
                Some(result)
            }
            other => {
                warn(&format!("{class}.{name} falló: {:?}", other.map(|(status, _)| status)));
                super::trace_last_calls();
                None
            }
        }
    }

    /// The mod's `onExplosionHit`; `None` when its class leaves it to Minecraft's.
    fn exploded(&self, args: &ExplodeArgs<'_>) -> Option<i64> {
        const HIT: &str = "(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/Explosion;Ljava/util/function/BiConsumer;)V";
        let interaction = match args.explosion.block_interaction {
            BlockInteraction::Keep => "KEEP",
            BlockInteraction::Destroy => "DESTROY",
            BlockInteraction::DestroyWithDecay => "DESTROY_WITH_DECAY",
            BlockInteraction::TriggerBlock => "TRIGGER_BLOCK",
        };
        self.run(
            "onExplosionHit",
            HIT,
            || {
                let explosion = super::level::named(super::level::BLOCK_INTERACTION, interaction);
                let level = level_word(args.world);
                let drops = helper("drops", &format!("({LEVEL})Ljava/lang/Object;"), &[level])?;
                let state = state_word(args.world.get_block_state_id(args.position));
                Some(vec![state, level, pos_word(args.position), explosion, drops])
            },
            Some,
        )
    }

    /// `getStateForPlacement`: `Some(None)` when the block cannot go there, `None` when its
    /// class leaves it to Minecraft's.
    fn placement(&self, player: &Arc<Player>, item: &pumpkin_protocol::java::server::play::SUseItemOn) -> Option<Option<BlockStateId>> {
        self.run(
            "getStateForPlacement",
            &format!("({CONTEXT}){STATE}"),
            || {
                let hand = if item.hand.0 == 1 { Hand::Left } else { Hand::Right };
                let clicked = hit(&item.position, BlockDirection::try_from(item.face.0).ok()?, &item.cursor_pos)?;
                let stack = add(super::items::in_hand(player, hand));
                let words = [add(Object::Player(player.clone())), super::level::hand(hand), stack, clicked];
                Some(vec![helper(
                    "placement",
                    &format!("({PLAYER}Lnet/minecraft/world/InteractionHand;{STACK}Ljava/lang/Object;)Ljava/lang/Object;"),
                    &words,
                )?])
            },
            |word| Some(state_id(argument(word))),
        )
    }
}

/// A `BlockHitResult` of the module.
pub(super) fn hit(pos: &BlockPos, face: BlockDirection, cursor: &Vector3<f32>) -> Option<i64> {
    let at = |block: i32, part: f32| (f64::from(block) + f64::from(part)).to_bits() as i64;
    helper(
        "hit",
        &format!("(DDDI{POS})Ljava/lang/Object;"),
        &[at(pos.0.x, cursor.x), at(pos.0.y, cursor.y), at(pos.0.z, cursor.z), face as i64, pos_word(pos)],
    )
}

/// `Entities.outcome` as the engine's.
pub(super) fn outcome(word: i64) -> Option<BlockActionResult> {
    Some(match helper("outcome", "(Ljava/lang/Object;)I", &[word])? as i32 {
        2 => BlockActionResult::PassToDefaultBlockAction,
        1 => BlockActionResult::Success,
        _ => BlockActionResult::Pass,
    })
}

thread_local! {
    /// The block entity of the block being replaced, which `onRemove` still finds.
    static LEAVING: RefCell<Option<(BlockPos, Arc<dyn BlockEntity>)>> = const { RefCell::new(None) };
    /// Whether the mod's `onExplosionHit` that runs called Minecraft's.
    static BREAKS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl BlockBehaviour for CodeBlock {
    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        self.run(
            "useWithoutItem",
            &format!("({STATE}{LEVEL}{POS}{PLAYER}{HIT})Lnet/minecraft/world/InteractionResult;"),
            || {
                Some(vec![
                    state_word(args.world.get_block_state_id(args.position)),
                    level_word(args.world),
                    pos_word(args.position),
                    add(Object::Player(args.player.clone())),
                    hit(args.position, *args.hit.face, args.hit.cursor_pos)?,
                ])
            },
            outcome,
        )
        .unwrap_or(BlockActionResult::Pass)
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let hand = if *args.equipment_slot == pumpkin_data::data_component_impl::EquipmentSlot::OFF_HAND { Hand::Left } else { Hand::Right };
        let used = self.run(
            "useItemOn",
            &format!("({STACK}{STATE}{LEVEL}{POS}{PLAYER}Lnet/minecraft/world/InteractionHand;{HIT})Lnet/minecraft/world/ItemInteractionResult;"),
            || {
                Some(vec![
                    add(super::items::in_hand(args.player, hand)),
                    state_word(args.world.get_block_state_id(args.position)),
                    level_word(args.world),
                    pos_word(args.position),
                    add(Object::Player(args.player.clone())),
                    super::level::hand(hand),
                    hit(args.position, *args.hit.face, args.hit.cursor_pos)?,
                ])
            },
            outcome,
        );
        if used.is_some() {
            // The engine writes back the stack it lent.
            *args.item_stack = args.player.inventory().get_stack_in_hand(hand);
        }
        used.unwrap_or(BlockActionResult::PassToDefaultBlockAction)
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        args.world
            .get_player_by_uuid(args.player.gameprofile.id)
            .and_then(|player| self.placement(&player, args.use_item_on))
            .flatten()
            .unwrap_or_else(|| DynamicBlock.on_place(args))
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        // Worldgen asks with no level: the feature that places the block tests it itself.
        let Some(world) = args.world.and_then(shared) else { return true };
        let mut placed = args.state.id;
        if let (Some(player), Some(item)) = (args.player, args.use_item_on)
            && let Some(player) = world.get_player_by_uuid(player.gameprofile.id)
            && let Some(chosen) = self.placement(&player, item)
        {
            let Some(chosen) = chosen else { return false };
            placed = chosen;
        }
        self.run(
            "canSurvive",
            &format!("({STATE}Lnet/minecraft/world/level/LevelReader;{POS})Z"),
            || Some(vec![state_word(placed), level_word(&world), pos_word(args.position)]),
            |word| Some(word & 1 != 0),
        )
        .unwrap_or(true)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        self.run(
            "onPlace",
            &format!("({STATE}{LEVEL}{POS}{STATE}Z)V"),
            || Some(vec![state_word(args.state_id), level_word(args.world), pos_word(args.position), state_word(args.old_state_id), 0]),
            Some,
        );
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        self.run(
            "setPlacedBy",
            &format!("({LEVEL}{POS}{STATE}Lnet/minecraft/world/entity/LivingEntity;{STACK})V"),
            || {
                let stack = args.player.inventory().held_item();
                Some(vec![
                    level_word(args.world),
                    pos_word(args.position),
                    state_word(args.state_id),
                    living::word(args.player as &dyn EntityBase),
                    add(Object::Stack(Rc::new(RefCell::new(stack)))),
                ])
            },
            Some,
        );
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        self.tick("randomTick", args.world, args.position);
    }

    fn is_valid_bonemeal_target(&self, args: BonemealArgs<'_>) -> bool {
        let words = || Some(vec![level_word(args.world), pos_word(args.position), state_word(args.state_id)]);
        self.run("isValidBonemealTarget", &format!("(Lnet/minecraft/world/level/LevelReader;{POS}{STATE})Z"), words, |word| Some(word != 0))
            .unwrap_or(false)
    }

    fn is_bonemeal_success(&self, args: BonemealArgs<'_>) -> bool {
        self.run("isBonemealSuccess", &format!("({LEVEL}{RANDOM}{POS}{STATE})Z"), || bonemeal(&args), |word| Some(word != 0)).unwrap_or(false)
    }

    fn perform_bonemeal(&self, args: BonemealArgs<'_>) {
        self.run("performBonemeal", &format!("(Lnet/minecraft/server/level/ServerLevel;{RANDOM}{POS}{STATE})V"), || bonemeal(&args), Some);
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        self.tick("tick", args.world, args.position);
    }

    fn get_state_for_neighbor_update(&self, args: GetStateForNeighborUpdateArgs<'_>) -> BlockStateId {
        let Some(world) = shared(args.world) else { return args.state_id };
        self.run(
            "updateShape",
            &format!("({STATE}Lnet/minecraft/core/Direction;{STATE}Lnet/minecraft/world/level/LevelAccessor;{POS}{POS}){STATE}"),
            || {
                Some(vec![
                    state_word(args.state_id),
                    add(Object::Direction(args.direction)),
                    state_word(args.neighbor_state_id),
                    level_word(&world),
                    pos_word(args.position),
                    pos_word(args.neighbor_position),
                ])
            },
            |word| state_id(argument(word)),
        )
        .unwrap_or_else(|| DynamicBlock.get_state_for_neighbor_update(args))
    }

    // The engine tells it once the block is gone; Minecraft just before.
    fn broken(&self, args: BrokenArgs<'_>) {
        self.run(
            "playerWillDestroy",
            &format!("({LEVEL}{POS}{STATE}{PLAYER}){STATE}"),
            || Some(vec![level_word(args.world), pos_word(args.position), state_word(args.state.id), add(Object::Player(args.player.clone()))]),
            Some,
        );
    }

    fn survives_explosion(&self, args: ExplodeArgs<'_>) -> bool {
        // Only `Block.onExplosionHit`, which a mod's calls as its super, breaks the block.
        BREAKS.set(false);
        self.exploded(&args).is_some() && !BREAKS.get()
    }

    /// After the block went, which `survives_explosion` saw, or of one that breaks none.
    fn explode(&self, args: ExplodeArgs<'_>) {
        if args.explosion.block_interaction == BlockInteraction::TriggerBlock {
            self.exploded(&args);
        }
    }

    /// Whether the clients hear of it: a container's viewers, which its lid follows.
    // shortcut: vanilla asks the block entity's `triggerEvent`; ask it when a mod's does
    // something on the server.
    fn on_synced_block_event(&self, args: OnSyncedBlockEventArgs<'_>) -> bool {
        args.r#type == 1
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        self.run(
            "onRemove",
            &format!("({STATE}{LEVEL}{POS}{STATE}Z)V"),
            || {
                let new = args.world.get_block_state_id(args.position);
                Some(vec![state_word(args.old_state_id), level_word(args.world), pos_word(args.position), state_word(new), args.moved.into()])
            },
            Some,
        );
        if let Some((_, entity)) = LEAVING.take() {
            if let Some(entity) = entity.as_any().downcast_ref::<CodeBlockEntity>() {
                entity.run(args.world, |word| helper("blockRemoved", "(Ljava/lang/Object;)V", &[word]));
            }
        }
    }
}

impl CodeBlock {
    fn tick(&self, name: &str, world: &Arc<World>, pos: &BlockPos) {
        self.run(
            name,
            &format!("({STATE}Lnet/minecraft/server/level/ServerLevel;{POS}Lnet/minecraft/util/RandomSource;)V"),
            || Some(vec![state_word(world.get_block_state_id(pos)), level_word(world), pos_word(pos), add(Object::LevelRandom)]),
            Some,
        );
    }
}

/// The module's object of a block entity, once made.
#[derive(Clone, Copy)]
struct Made {
    word: i64,
    /// Its `BlockEntityTicker`, 0 for none, and the state it was asked with.
    ticker: Option<(BlockStateId, i64)>,
}

/// A block entity of a mod's class. The module makes its object when something first needs it,
/// in the level: until then it is the NBT it came with.
pub(super) struct CodeBlockEntity {
    pos: BlockPos,
    id: &'static str,
    kind: usize,
    saved: NbtCompound,
    world: Mutex<Option<Weak<World>>>,
    /// `Some(None)` when the block makes none in this state, as a PC's upper half.
    made: Mutex<Option<Option<Made>>>,
}

fn registries() -> i64 {
    constant(Object::RegistryAccess, |known| matches!(known, Object::RegistryAccess))
}

fn compound(tag: NbtCompound) -> i64 {
    add(Object::Compound(Rc::new(RefCell::new(tag))))
}

const PROVIDER: &str = "Lnet/minecraft/core/HolderLookup$Provider;";

impl CodeBlockEntity {
    pub(super) fn new(nbt: &NbtCompound, pos: BlockPos, id: &'static str, kind: usize) -> Self {
        let mut saved = nbt.clone();
        saved.child_tags.retain(|key, _| !matches!(&**key, "id" | "x" | "y" | "z"));
        Self { pos, id, kind, saved, world: Mutex::default(), made: Mutex::default() }
    }

    fn made(&self) -> Option<Option<Made>> {
        *self.made.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The module's object in `world`, whose level and state are the block's. Inside a call.
    fn word(&self, world: &Arc<World>) -> Option<i64> {
        let id = world.get_block_state_id(&self.pos);
        let made = match self.made() {
            Some(made) => made,
            None => {
                let made = MODULE.get()?.in_permanent_arena(|| self.make(id)).ok()?;
                if let Some(word) = made {
                    retain_word(word);
                }
                let made = made.map(|word| Made { word, ticker: None });
                *self.made.lock().unwrap_or_else(PoisonError::into_inner) = Some(made);
                made
            }
        };
        let word = made?.word;
        let owned = deferred::index_of(Block::from_state_id(id)).is_some();
        helper(
            "blockEntered",
            &format!("(Ljava/lang/Object;{LEVEL}{STATE})V"),
            &[word, level_word(world), if owned { state_word(id) } else { 0 }],
        )?;
        Some(word)
    }

    /// `EntityBlock.newBlockEntity`, and what it reads of its NBT.
    fn make(&self, id: BlockStateId) -> Option<i64> {
        let index = deferred::index_of(Block::from_state_id(id))?;
        let block = CodeBlock { index, class: deferred::block_class(index)? };
        let descriptor = format!("({POS}{STATE})Lnet/minecraft/world/level/block/entity/BlockEntity;");
        let class = block.declaring("newBlockEntity", &descriptor)?;
        let word = block.call(class, "newBlockEntity", &descriptor, vec![pos_word(&self.pos), state_word(id)])?;
        if word == 0 {
            return None;
        }
        // Before it has a level, as vanilla: with one, it would tell the world it changed, which
        // asks for the block entity being made.
        if !self.saved.child_tags.is_empty() {
            helper(
                "blockRead",
                &format!("(Ljava/lang/Object;Lnet/minecraft/nbt/CompoundTag;{PROVIDER})V"),
                &[word, compound(self.saved.clone()), registries()],
            )?;
        }
        Some(word)
    }

    fn run<R>(&self, world: &Arc<World>, call: impl FnOnce(i64) -> Option<R>) -> Option<R> {
        reclaimable(MODULE.get()?, || together(|| call(self.word(world)?))).ok()?
    }

    fn world(&self) -> Option<Arc<World>> {
        self.world.lock().unwrap_or_else(PoisonError::into_inner).as_ref()?.upgrade()
    }

    /// A tag one of its methods writes.
    fn tag(&self, helper_name: &str) -> Option<NbtCompound> {
        self.run(&self.world()?, |word| {
            let tag = helper(helper_name, &format!("(Ljava/lang/Object;{PROVIDER})Lnet/minecraft/nbt/CompoundTag;"), &[word, registries()])?;
            super::engine_hooks::compound(&argument(tag)?, |tag| tag.clone())
        })
    }

    /// `Block.getTicker` for its state, kept until the state changes.
    fn ticker(&self, world: &Arc<World>, id: BlockStateId) -> Option<i64> {
        if let Some(Some(Made { ticker: Some((of, ticker)), .. })) = self.made()
            && of == id
        {
            return Some(ticker);
        }
        let index = deferred::index_of(Block::from_state_id(id))?;
        let block = CodeBlock { index, class: deferred::block_class(index)? };
        let descriptor = format!(
            "({LEVEL}{STATE}Lnet/minecraft/world/level/block/entity/BlockEntityType;)Lnet/minecraft/world/level/block/entity/BlockEntityTicker;"
        );
        let ticker = match block.declaring("getTicker", &descriptor) {
            Some(class) => MODULE
                .get()?
                .in_permanent_arena(|| {
                    let words = vec![level_word(world), state_word(id), super::block_entities::type_word(self.kind)];
                    block.call(class, "getTicker", &descriptor, words)
                })
                .ok()?
                .unwrap_or(0),
            None => 0,
        };
        retain_word(ticker);
        if let Some(Some(made)) = &mut *self.made.lock().unwrap_or_else(PoisonError::into_inner) {
            made.ticker = Some((id, ticker));
        }
        Some(ticker)
    }
}

impl BlockEntity for CodeBlockEntity {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn resource_location(&self) -> &'static str {
        self.id
    }

    fn get_position(&self) -> BlockPos {
        self.pos
    }

    /// `super::block_entities` makes it, by its registered type.
    fn from_nbt(nbt: &NbtCompound, pos: BlockPos) -> Self {
        Self::new(nbt, pos, "minecraft:empty", 0)
    }

    fn set_world(&self, world: Weak<World>) {
        *self.world.lock().unwrap_or_else(PoisonError::into_inner) = Some(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        // One never needed, or whose class failed, keeps what it came with.
        let saved = match self.made() {
            Some(Some(_)) => {
                let saved = self.tag("blockSaved");
                if saved.is_none() {
                    warn(&format!("{} en {:?} no se pudo guardar: queda como estaba al cargarse", self.id, self.pos.0));
                }
                saved
            }
            _ => None,
        };
        for (key, value) in saved.unwrap_or_else(|| self.saved.clone()).child_tags {
            nbt.put(&key, value);
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        // The engine keeps what this gives as the block's save until the next one, and lists the
        // chunk's block entities by it: all it holds, as its own containers, and what it tells.
        let mut all = self.tag("blockSaved")?;
        all.child_tags.extend(self.tag("blockUpdate")?.child_tags);
        Some(all)
    }

    fn tick(&self, world: &Arc<World>) {
        let id = world.get_block_state_id(&self.pos);
        match self.made() {
            Some(None) => return,
            Some(Some(Made { ticker: Some((of, 0)), .. })) if of == id => return,
            _ => {}
        }
        self.run(world, |word| {
            let ticker = self.ticker(world, id)?;
            if ticker == 0 {
                return Some(0);
            }
            helper(
                "blockTick",
                &format!("(Ljava/lang/Object;{LEVEL}{POS}{STATE}Ljava/lang/Object;)V"),
                &[ticker, level_word(world), pos_word(&self.pos), state_word(id), word],
            )
        });
    }

    /// Its block's `onRemove`, which comes next, drops what it holds.
    fn on_block_replaced(self: Arc<Self>, _world: &Arc<World>, position: &BlockPos) {
        LEAVING.set(Some((*position, self)));
    }
}

fn fluid(of: &'static Fluid) -> i64 {
    constant(Object::Fluid(of), |known| matches!(known, Object::Fluid(other) if other.id == of.id))
}

/// `Level.getBlockEntity`: the module's object, made when the block should have one, as the
/// chunk's does. `None` when the block is not of a mod's own class.
pub(super) fn block_entity(world: &Arc<World>, pos: &BlockPos) -> Option<i64> {
    if !compiled() {
        return None;
    }
    let leaving = LEAVING.with_borrow(|leaving| leaving.as_ref().filter(|(at, _)| at == pos).map(|(_, entity)| entity.clone()));
    let entity = match leaving.or_else(|| world.get_block_entity(pos)) {
        Some(entity) => entity,
        None => {
            let id = world.get_block_state_id(pos);
            deferred::index_of(Block::from_state_id(id))?;
            let Some(made) = create_block_entity_for_state(id, *pos) else { return Some(0) };
            world.add_block_entity(made.clone());
            made
        }
    };
    let entity = entity.as_any().downcast_ref::<CodeBlockEntity>()?;
    Some(entity.word(world).unwrap_or(0))
}

/// What the advancements' `BlockPredicate` asks of a place: each part it was built with.
#[derive(Clone, Default)]
pub(super) struct Check {
    blocks: Option<Vec<BlockId>>,
    values: Vec<(String, String)>,
    nbt: Option<NbtCompound>,
}

impl Check {
    fn matches(&self, world: &Arc<World>, pos: &BlockPos) -> bool {
        if !world.is_loaded(pos) {
            return false;
        }
        let id = world.get_block_state_id(pos);
        self.blocks.as_ref().is_none_or(|blocks| blocks.contains(&id.to_block_id()))
            && self.values.iter().all(|(key, value)| super::state_property(id, key) == Some(value))
            && self.nbt.as_ref().is_none_or(|expected| {
                // Made if its block should have one, as `Level.getBlockEntity` does.
                block_entity(world, pos);
                world.get_block_entity(pos).is_some_and(|entity| {
                    let mut held = NbtCompound::new();
                    entity.write_nbt(&mut held);
                    holds(&held, expected)
                })
            })
    }
}

/// `NbtUtils.compareNbt`: whether `held` has all of `expected`, whatever else it has.
fn holds(held: &NbtCompound, expected: &NbtCompound) -> bool {
    fn tag(held: &NbtTag, expected: &NbtTag) -> bool {
        match (held, expected) {
            (NbtTag::Compound(held), NbtTag::Compound(expected)) => holds(held, expected),
            (NbtTag::List(held), NbtTag::List(expected)) => {
                expected.is_empty() == held.is_empty()
                    && expected.iter().all(|one| held.iter().any(|other| tag(other, one)))
            }
            _ => held == expected,
        }
    }
    expected.child_tags.iter().all(|(key, value)| held.get(key).is_some_and(|held| tag(held, value)))
}

fn check((class, name, descriptor): (&str, &str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<i64> {
    let new = |check| add(Object::BlockCheck(Rc::new(RefCell::new(check))));
    if matches!((class, name), ("BlockPredicate$Builder", "block") | ("StatePropertiesPredicate$Builder", "properties")) {
        return Some(new(Check::default()));
    }
    let Some(Object::BlockCheck(check)) = this else { return None };
    match name {
        "of" if descriptor.starts_with("([Lnet/minecraft/world/level/block/Block;)") => {
            let blocks = pumpkin_hybrid_compat::aot::general_runtime::read_array(arguments[0])?;
            let blocks = blocks.into_iter().map(|word| Some(deferred::block_of(&argument(word)?)?.id));
            check.borrow_mut().blocks = Some(blocks.collect::<Option<_>>()?);
        }
        "hasNbt" => {
            let Some(Object::Compound(nbt)) = argument(arguments[0]) else { return None };
            check.borrow_mut().nbt = Some(nbt.borrow().clone());
        }
        "hasProperty" => {
            let Some(Object::ModProperty(key, ..)) = argument(arguments[0]) else { return None };
            let value = deferred::state_value(arguments[1])?;
            check.borrow_mut().values.push((key, value));
        }
        "setProperties" => {
            let Some(Object::BlockCheck(properties)) = argument(arguments[0]) else { return None };
            let values = properties.borrow().values.clone();
            check.borrow_mut().values = values;
        }
        // The mods keep it in a static.
        "build" if class == "BlockPredicate$Builder" => {
            let built = Rc::new(RefCell::new(check.borrow().clone()));
            return Some(constant(Object::BlockCheck(built), |_| false));
        }
        "matches" if descriptor.starts_with("(Lnet/minecraft/server/level/ServerLevel;") => {
            let (world, pos) = (world(argument(arguments[0]))?, position(argument(arguments[1]))?);
            return Some(check.borrow().matches(&world, &pos).into());
        }
        _ => return None,
    }
    Some(add(Object::BlockCheck(check.clone())))
}

/// What Minecraft's own block classes answer when a mod's calls `super`, and the statics and
/// level calls of its blocks.
pub(super) fn serve((class, name, descriptor): (&str, &str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<Option<i64>> {
    if let (Some(Object::ModBlock(index)), Some(method)) = (this, name.strip_prefix("super."))
        // `deferred` keeps the state definition.
        && method != "createBlockStateDefinition"
        && compiled()
    {
        return Some(Some(match method {
            "updateShape" => arguments[0],
            "playerWillDestroy" => arguments[2],
            "canSurvive" => 1,
            "getStateForPlacement" => state_word(deferred::registered_block(*index)?.default_state.id),
            "getFluidState" => add(Object::FluidState(&pumpkin_data::fluid::Fluid::EMPTY)),
            "useWithoutItem" | "useItemOn" => {
                helper("pass", "(Z)Ljava/lang/Object;", &[(method == "useItemOn").into()])?
            }
            "getShape" => super::values::shape(&[FULL])?,
            // `hasCollision ? state.getShape(level, pos) : Shapes.empty()`.
            "getCollisionShape" => {
                let code = CodeBlock { index: *index, class: deferred::class_of(*index)? };
                match deferred::block_traits(*index)?.0 {
                    false => super::values::shape(&[])?,
                    true => match code.declaring("getShape", SHAPE) {
                        Some(class) => code.call(class, "getShape", SHAPE, arguments.to_vec())?,
                        None => super::values::shape(&[FULL])?,
                    },
                }
            }
            // The engine breaks the block and drops its loot: see `survives_explosion`.
            "onExplosionHit" => {
                BREAKS.set(true);
                0
            }
            // shortcut: what a vanilla subclass does here (leaves decaying, a crop growing) is
            // not run; compile those classes with the module when a mod's block needs it.
            _ if descriptor.ends_with(")V") => 0,
            _ => return None,
        }));
    }
    Some(match (class, name) {
        ("BlockPredicate" | "BlockPredicate$Builder" | "StatePropertiesPredicate$Builder", _)
            if name != "instanceof" && (class != "BlockPredicate" || matches!(this, Some(Object::BlockCheck(_)))) =>
        {
            return Some(check((class, name, descriptor), this, arguments));
        }
        (_, "createTickerHelper") => {
            let kind = |word| match argument(word) {
                Some(Object::ModBlockEntityType(index)) => Some(index),
                _ => None,
            };
            Some(if kind(arguments[0]).is_some() && kind(arguments[0]) == kind(arguments[1]) { arguments[2] } else { 0 })
        }
        ("LecternBlock", field) if field.starts_with("static.SHAPE_") => {
            let facing = field["static.SHAPE_".len()..].to_ascii_lowercase();
            let state = match facing.as_str() {
                "north" | "south" | "west" | "east" => super::with_property(Block::LECTERN.default_state.id, "facing", &facing)?.to_state(),
                _ => Block::LECTERN.default_state,
            };
            let boxes = |all: &mut dyn Iterator<Item = BoundingBox>| -> Vec<[f64; 6]> { all.map(corners).collect() };
            Some(super::values::shape(&match facing.as_str() {
                "collision" => boxes(&mut state.get_block_collision_shapes()),
                _ => boxes(&mut state.get_block_outline_shapes()),
            })?)
        }
        ("BlockEntityType", "isValid") => Some(1),
        ("BlockEntityType", "getKey") => {
            let Some(Object::ModBlockEntityType(index)) = argument(arguments[0]) else { return None };
            Some(super::block_entities::type_key(index).map_or(0, |key| add(Object::Identifier(key.to_owned()))))
        }
        ("Fluids", field) => Some(fluid(Fluid::from_registry_key(&field.strip_prefix("static.")?.to_ascii_lowercase())?)),
        ("Fluid", "instanceof") => Some(matches!(this, Some(Object::Fluid(_))).into()),
        // shortcut: lava's in the overworld (the nether's is 10); read the level's dimension when a
        // mod's block holds lava.
        ("FlowingFluid" | "Fluid", "getTickDelay") => match this? {
            Object::Fluid(of) => Some(if of.name.ends_with("lava") { 30 } else { 5 }),
            _ => return None,
        },
        ("FlowingFluid" | "Fluid", "getSource" | "defaultFluidState") if arguments.len() < 2 => match this? {
            Object::Fluid(of) => Some(add(Object::FluidState(of))),
            _ => return None,
        },
        ("FluidState", "is") if descriptor == "(Lnet/minecraft/world/level/material/Fluid;)Z" => match (this?, argument(arguments[0])?) {
            (Object::FluidState(state), Object::Fluid(of)) => Some((state.id == of.id).into()),
            _ => return None,
        },
        ("BlockState" | "StateHolder", "cycle") => {
            let Object::ModProperty(key, values, _) = argument(arguments[0])? else { return None };
            let id = state_id(this.cloned())?;
            let current = super::state_property(id, &key)?;
            let at = values.iter().position(|value| value == current)?;
            Some(state_word(super::with_property(id, &key, &values[(at + 1) % values.len()])?))
        }
        ("ServerLevel" | "Level", "hasNeighborSignal") => {
            let at = position(argument(arguments[0]))?;
            Some(block_receives_redstone_power(&*world(this.cloned())?, &at).into())
        }
        ("ServerLevel" | "Level", "updateNeighbourForOutputSignal") => {
            let (world, at) = (world(this.cloned())?, position(argument(arguments[0]))?);
            world.update_neighbour_for_output_signal(&at, world.get_block_state_id(&at).to_block());
            Some(0)
        }
        // A table is its key, which `HostLevel.loot` rolls.
        ("ReloadableServerRegistries$Holder", "getLootTable") => Some(arguments[0]),
        ("Containers", "dropItemStack") => {
            let Object::Stack(stack) = argument(arguments[4])? else { return None };
            // Vanilla splits it until nothing is left.
            let dropped = std::mem::replace(&mut *stack.borrow_mut(), ItemStack::EMPTY.clone());
            let at = |word: i64| f64::from_bits(word as u64);
            world(argument(arguments[0]))?.scatter_stack(at(arguments[1]), at(arguments[2]), at(arguments[3]), dropped);
            Some(0)
        }
        (_, "popResource") if descriptor == "(Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/item/ItemStack;)V" => {
            let Object::Stack(stack) = argument(arguments[2])? else { return None };
            let dropped = stack.borrow().clone();
            world(argument(arguments[0]))?.drop_stack(&position(argument(arguments[1]))?, dropped);
            Some(0)
        }
        ("BlockState" | "BlockBehaviour$BlockStateBase", "canBeReplaced") if descriptor.starts_with("(Lnet/minecraft/world/item/context/") => {
            Some(state_id(this.cloned())?.to_state().replaceable().into())
        }
        ("PiglinAi", "angerNearbyPiglins") => {
            // shortcut: also the piglins that do not see the player; give the engine's the flag
            // when it matters.
            if let Some(Object::Player(player)) = argument(arguments[0]) {
                pumpkin_core::entity::mob::piglin_ai::PiglinAi::anger_nearby_piglins(&player);
            }
            Some(0)
        }
        ("ServerLevel" | "Level", "blockEvent") => {
            world(this.cloned())?.add_synced_block_event(position(argument(arguments[0]))?, arguments[2] as u8, arguments[3] as u8);
            Some(0)
        }
        ("ServerLevel" | "Level", "updateNeighborsAt") if descriptor.starts_with("(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;)") => {
            world(this.cloned())?.update_neighbors(&position(argument(arguments[0]))?, None);
            Some(0)
        }
        ("ServerLevel" | "Level", "getChunkAt") => {
            let at = position(argument(arguments[0]))?.chunk_position();
            Some(add(Object::Chunk(world(this.cloned())?, at.x, at.y)))
        }
        ("LevelChunk" | "ChunkAccess", "setUnsaved") => {
            if arguments[0] != 0
                && let Some(Object::Chunk(world, x, z)) = this
            {
                super::level::unsaved(world, pumpkin_util::math::vector2::Vector2::new(*x, *z));
            }
            Some(0)
        }
        // The engine tells the neighbours when it sets the block.
        ("ServerLevel" | "Level", "blockUpdated") if compiled() => Some(0),
        ("ServerLevel" | "Level", "removeBlockEntity") if compiled() => {
            world(this.cloned())?.remove_block_entity(&position(argument(arguments[0]))?);
            Some(0)
        }
        ("ServerLevel" | "Level", "getBlockEntity") if descriptor.starts_with("(Lnet/minecraft/core/BlockPos;)") => {
            return block_entity(&world(this.cloned())?, &position(argument(arguments[0]))?).map(Some);
        }
        ("ServerLevel" | "Level", "sendBlockUpdated") if compiled() => {
            let (world, pos) = (world(this.cloned())?, position(argument(arguments[0]))?);
            if let Some(entity) = world.get_block_entity(&pos)
                && entity.as_any().is::<CodeBlockEntity>()
            {
                world.update_block_entity(&entity);
            }
            Some(0)
        }
        _ => return None,
    })
}
