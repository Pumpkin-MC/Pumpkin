//! Minecraft's world types for the general modules of Fabric block classes: each slot the
//! module calls runs on Pumpkin's objects with vanilla's semantics. Objects are handles into
//! the scope of the one call the server makes, which ends with it.

use pumpkin_core::{
    block::{BlockBehaviour, NormalUseArgs, OnLandedUponArgs, registry::BlockActionResult},
    entity::{EntityBase, player::Player},
    server::Server,
    world::{BlockFlags, World},
};
use pumpkin_data::Block;
use pumpkin_hybrid_compat::{
    Result,
    aot::general_runtime::{GeneralModule, HostSlot, read_string, wrap},
};
use pumpkin_util::math::vector3::Vector3;
use std::{cell::RefCell, sync::Arc};

const USE_WITHOUT_ITEM: &str = "(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/world/phys/BlockHitResult;)Lnet/minecraft/world/InteractionResult;";
const FALL_ON: &str = "(Lnet/minecraft/world/level/Level;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/entity/Entity;D)V";

/// A server object of the current call.
#[derive(Clone)]
enum Object {
    World(Arc<World>),
    /// Valid while the call that made the scope runs.
    Entity(*const (dyn EntityBase + 'static)),
    Block(&'static Block),
    BlockState(pumpkin_data::RawBlockStateId),
    BlockPos(i32, i32, i32),
    Vec3(Vector3<f64>),
    DamageSources,
    FallDamage,
    ChunkSource,
    /// `ClientboundSetEntityMotionPacket`: the entity's motion when made.
    Motion(Vector3<f64>),
    Connection(*const (dyn EntityBase + 'static)),
    Player(Arc<Player>),
    Server(Arc<Server>),
    /// A `ResourceKey` of a dimension, interned so `==` is Java's identity.
    Key(String),
    /// `Registries.DIMENSION`.
    DimensionRegistry,
    Identifier(String),
    Explosion,
    EmptySet,
    Interaction,
    /// `BlockPos.betweenClosed` and its iterator, which walks x, then y, then z.
    Between([i32; 3], [i32; 3]),
    Walk([i32; 3], [i32; 3], u64),
}

thread_local! {
    static SCOPE: RefCell<Vec<Object>> = const { RefCell::new(Vec::new()) };
}

fn add(object: Object) -> i64 {
    SCOPE.with(|scope| {
        let mut scope = scope.borrow_mut();
        scope.push(object);
        wrap(scope.len() as u64)
    })
}

/// A dimension key, the same object each time in the call.
fn key(id: &str) -> i64 {
    let found = SCOPE.with(|scope| {
        scope
            .borrow()
            .iter()
            .position(|object| matches!(object, Object::Key(other) if other == id))
    });
    found.map_or_else(
        || add(Object::Key(id.to_owned())),
        |index| wrap(index as u64 + 1),
    )
}

fn replace(handle: Option<u64>, object: Object) {
    if let Some(index) = handle.and_then(|handle| usize::try_from(handle).ok()?.checked_sub(1)) {
        SCOPE.with(|scope| {
            if let Some(slot) = scope.borrow_mut().get_mut(index) {
                *slot = object;
            }
        });
    }
}

fn block_pos(x: i32, y: i32, z: i32) -> pumpkin_util::math::position::BlockPos {
    pumpkin_util::math::position::BlockPos(Vector3::new(x, y, z))
}

thread_local! {
    static OFF_TICK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the call runs in the tick, which must not wait for chunks.
fn in_tick() -> bool {
    !OFF_TICK.with(std::cell::Cell::get)
}

/// A block's state. Off the tick the chunk loads first, as vanilla's `getBlockState` does.
fn block_state(world: &Arc<World>, x: i32, y: i32, z: i32) -> pumpkin_data::RawBlockStateId {
    let position = block_pos(x, y, z);
    let state = if in_tick() {
        world.get_block_state_id(&position)
    } else {
        tokio::runtime::Handle::current().block_on(world.get_block_state_id_async(&position))
    };
    state.as_raw()
}

fn get(handle: Option<u64>) -> Option<Object> {
    let index = usize::try_from(handle?).ok()?.checked_sub(1)?;
    SCOPE.with(|scope| scope.borrow().get(index).cloned())
}

fn argument(word: i64) -> Option<Object> {
    get(pumpkin_hybrid_compat::aot::general_runtime::handle_of(word))
}

/// The entity of an object, during the call.
fn entity(object: &Object) -> Option<&dyn EntityBase> {
    match object {
        // SAFETY: the scope holds entities only while the call that lent them runs.
        Object::Entity(entity) | Object::Connection(entity) => Some(unsafe { &**entity }),
        Object::Player(player) => Some(player.as_ref()),
        _ => None,
    }
}

fn double(word: i64) -> f64 {
    f64::from_bits(word as u64)
}

fn bits(value: f64) -> i64 {
    value.to_bits() as i64
}

/// The slot a module calls, served on Pumpkin's objects; `None` for one Pumpkin does not
/// model yet, which the module reports as `UNSUPPORTED`.
fn serve(slot: &HostSlot, receiver: Option<u64>, arguments: &[i64]) -> Option<i64> {
    let this = get(receiver);
    let name = slot.name.as_str();
    Some(
        match (slot.class.rsplit('/').next().unwrap_or_default(), name) {
            (_, "isShiftKeyDown") => this
                .as_ref()
                .and_then(entity)
                .is_some_and(|entity| entity.get_entity().is_sneaking())
                .into(),
            (_, "getDeltaMovement") => this.as_ref().and_then(entity).map_or(0, |entity| {
                add(Object::Vec3(entity.get_entity().velocity.load()))
            }),
            (_, "setDeltaMovement") => {
                if let Some(entity) = this.as_ref().and_then(entity) {
                    entity.get_entity().velocity.store(Vector3::new(
                        double(arguments[0]),
                        double(arguments[1]),
                        double(arguments[2]),
                    ));
                }
                0
            }
            ("Vec3", "get.x" | "get.y" | "get.z") => match this {
                Some(Object::Vec3(vector)) => bits(match name {
                    "get.x" => vector.x,
                    "get.y" => vector.y,
                    _ => vector.z,
                }),
                _ => 0,
            },
            (_, "level") => this.as_ref().and_then(entity).map_or(0, |entity| {
                add(Object::World(entity.get_entity().world.load_full()))
            }),
            (_, "damageSources") => add(Object::DamageSources),
            ("DamageSources", "fall") => add(Object::FallDamage),
            // Vanilla `Entity.causeFallDamage(fallDistance, multiplier, source)`; the source is
            // the fall's, which is all a block's `fallOn` passes.
            (_, "causeFallDamage") => {
                let distance = double(arguments[0]);
                let multiplier = f32::from_bits(arguments[1] as u32);
                this.as_ref()
                    .and_then(entity)
                    .and_then(|entity| {
                        entity
                            .get_living_entity()
                            .map(|living| living.handle_fall_damage(entity, distance, multiplier))
                    })
                    .unwrap_or(false)
                    .into()
            }
            // Vanilla `Block.fallOn`: the fall damage with multiplier 1.
            ("Block", "super.fallOn") => {
                let distance = double(arguments[4]);
                if let Some(entity) = argument(arguments[3]).as_ref().and_then(entity)
                    && let Some(living) = entity.get_living_entity()
                {
                    living.handle_fall_damage(entity, distance, 1.0);
                }
                0
            }
            ("ServerLevel", "instanceof") => matches!(this, Some(Object::World(_))).into(),
            ("ServerPlayer" | "Player", "instanceof") => this
                .as_ref()
                .and_then(entity)
                .is_some_and(|entity| entity.get_player().is_some())
                .into(),
            ("ServerLevel", "getChunkSource") => match this {
                Some(Object::World(_)) => add(Object::ChunkSource),
                _ => 0,
            },
            ("ServerLevel", "getBlockState") => match (this, argument(arguments[0])) {
                (Some(Object::World(world)), Some(Object::BlockPos(x, y, z))) => {
                    add(Object::BlockState(block_state(&world, x, y, z)))
                }
                _ => return None,
            },
            // Vanilla `BlockStateBase.canBeReplaced()`: the state's own flag.
            ("BlockState", "canBeReplaced") => match this {
                Some(Object::BlockState(id)) => pumpkin_data::BlockState::from_id(
                    pumpkin_data::BlockStateId::from_raw_or_air(id),
                )
                .replaceable()
                .into(),
                _ => return None,
            },
            ("Level" | "ServerLevel", "dimension") => match this {
                Some(Object::World(world)) => key(world.dimension.minecraft_name),
                _ => return None,
            },
            ("Level", "static.OVERWORLD") => key("minecraft:overworld"),
            ("Level", "static.NETHER") => key("minecraft:the_nether"),
            ("Level", "static.END") => key("minecraft:the_end"),
            ("Registries", "static.DIMENSION") => add(Object::DimensionRegistry),
            ("Identifier", "fromNamespaceAndPath") => {
                let namespace = read_string(arguments[0])?;
                let path = read_string(arguments[1])?;
                add(Object::Identifier(format!("{namespace}:{path}")))
            }
            ("ResourceKey", "create") => match (argument(arguments[0]), argument(arguments[1])) {
                (Some(Object::DimensionRegistry), Some(Object::Identifier(id))) => key(&id),
                _ => return None,
            },
            ("Level" | "ServerLevel", "getServer") => match this {
                Some(Object::World(world)) => add(Object::Server(world.server.upgrade()?)),
                _ => return None,
            },
            ("MinecraftServer", "getLevel") => match (this, argument(arguments[0])) {
                (Some(Object::Server(server)), Some(Object::Key(id))) => server
                    .worlds
                    .load()
                    .iter()
                    .find(|world| world.dimension.minecraft_name == id)
                    .map_or(0, |world| add(Object::World(world.clone()))),
                _ => return None,
            },
            ("ServerLevel", "getMinY") => match this {
                Some(Object::World(world)) => i64::from(world.dimension.min_y),
                _ => return None,
            },
            ("ServerLevel", "getHeight") => match this {
                Some(Object::World(world)) => i64::from(world.dimension.height),
                _ => return None,
            },
            // `removeBlock(pos, false)`: the fluid's block, air for the dimensional anchor.
            // shortcut: a waterlogged block leaves air, not water.
            ("Level", "removeBlock") => match (this, argument(arguments[0])) {
                (Some(Object::World(world)), Some(Object::BlockPos(x, y, z))) => {
                    world.set_block_state(
                        &block_pos(x, y, z),
                        Block::AIR.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                    1
                }
                _ => return None,
            },
            ("Level$ExplosionInteraction", "static.BLOCK") => add(Object::Explosion),
            // shortcut: Pumpkin's explosion places no fire, which this one asks for.
            ("Level", "explode") => match (this, argument(arguments[7])) {
                (Some(Object::World(world)), Some(Object::Explosion)) => {
                    world.explode(
                        Vector3::new(
                            double(arguments[1]),
                            double(arguments[2]),
                            double(arguments[3]),
                        ),
                        f32::from_bits(arguments[4] as u32),
                        pumpkin_core::world::explosion::ExplosionInteraction::Block,
                    );
                    0
                }
                _ => return None,
            },
            ("BlockPos", "betweenClosed") => match (argument(arguments[0]), argument(arguments[1]))
            {
                (Some(Object::BlockPos(ax, ay, az)), Some(Object::BlockPos(bx, by, bz))) => {
                    add(Object::Between(
                        [ax.min(bx), ay.min(by), az.min(bz)],
                        [ax.max(bx), ay.max(by), az.max(bz)],
                    ))
                }
                _ => return None,
            },
            ("Iterable", "iterator") => match this {
                Some(Object::Between(low, high)) => add(Object::Walk(low, high, 0)),
                _ => return None,
            },
            ("Iterator", "hasNext") => match this {
                Some(Object::Walk(low, high, index)) => (index < volume(low, high)).into(),
                _ => return None,
            },
            ("Iterator", "next") => match this {
                Some(Object::Walk(low, high, index)) if index < volume(low, high) => {
                    let width = (high[0] - low[0] + 1) as u64;
                    let height = (high[1] - low[1] + 1) as u64;
                    let x = low[0] + (index % width) as i32;
                    let y = low[1] + (index / width % height) as i32;
                    let z = low[2] + (index / width / height) as i32;
                    replace(receiver, Object::Walk(low, high, index + 1));
                    add(Object::BlockPos(x, y, z))
                }
                _ => return None,
            },
            ("BlockPos", "instanceof") => matches!(this, Some(Object::BlockPos(..))).into(),
            ("BlockState", "is") => match (this, argument(arguments[0])) {
                (Some(Object::BlockState(id)), Some(Object::Block(block))) => {
                    (Block::from_state_id(pumpkin_data::BlockStateId::from_raw_or_air(id)) == block)
                        .into()
                }
                _ => return None,
            },
            // Vanilla's default `isRedstoneConductor`, which Pumpkin's data keeps per state.
            ("BlockState", "isRedstoneConductor") => match this {
                Some(Object::BlockState(id)) => pumpkin_data::BlockState::from_id(
                    pumpkin_data::BlockStateId::from_raw_or_air(id),
                )
                .is_solid_block()
                .into(),
                _ => return None,
            },
            ("ServerLevel", "setBlockAndUpdate") => {
                match (this, argument(arguments[0]), argument(arguments[1])) {
                    (
                        Some(Object::World(world)),
                        Some(Object::BlockPos(x, y, z)),
                        Some(Object::BlockState(id)),
                    ) => {
                        world.set_block_state(
                            &block_pos(x, y, z),
                            pumpkin_data::BlockStateId::from_raw_or_air(id),
                            BlockFlags::NOTIFY_ALL,
                        );
                        1
                    }
                    _ => return None,
                }
            }
            ("Blocks", "static.AIR") => add(Object::Block(&Block::AIR)),
            ("ServerPlayer", "getYRot") => i64::from(
                this.as_ref()
                    .and_then(entity)?
                    .get_entity()
                    .yaw
                    .load()
                    .to_bits(),
            ),
            ("ServerPlayer", "getXRot") => i64::from(
                this.as_ref()
                    .and_then(entity)?
                    .get_entity()
                    .pitch
                    .load()
                    .to_bits(),
            ),
            ("Set", "of") => add(Object::EmptySet),
            // `teleportTo(level, x, y, z, relative, yaw, pitch, setCamera)`, nothing relative.
            ("ServerPlayer", "teleportTo") => {
                match (this, argument(arguments[0]), argument(arguments[4])) {
                    (
                        Some(Object::Player(player)),
                        Some(Object::World(world)),
                        Some(Object::EmptySet),
                    ) if !in_tick() => {
                        let position = Vector3::new(
                            double(arguments[1]),
                            double(arguments[2]),
                            double(arguments[3]),
                        );
                        let yaw = f32::from_bits(arguments[5] as u32);
                        let pitch = f32::from_bits(arguments[6] as u32);
                        tokio::runtime::Handle::current().block_on(player.teleport_world(
                            world,
                            position,
                            Some(yaw),
                            Some(pitch),
                        ));
                        1
                    }
                    _ => return None,
                }
            }
            ("InteractionResult", "static.SUCCESS") => add(Object::Interaction),
            ("InteractionResult", "static.CONSUME") => add(Object::Interaction),
            // A server's level is never the client's.
            ("Level" | "ServerLevel", "isClientSide") => 0,
            (_, "defaultBlockState") => match this {
                Some(Object::Block(block)) => {
                    add(Object::BlockState(block.default_state.id.as_raw()))
                }
                _ => return None,
            },
            ("BlockPos", "<init>") => add(Object::BlockPos(
                arguments[0] as i32,
                arguments[1] as i32,
                arguments[2] as i32,
            )),
            ("BlockPos", "getX" | "getY" | "getZ") => match this {
                Some(Object::BlockPos(x, y, z)) => i64::from(match name {
                    "getX" => x,
                    "getY" => y,
                    _ => z,
                }),
                _ => return None,
            },
            ("BlockPos", "above" | "below" | "offset" | "immutable") => match this {
                Some(Object::BlockPos(x, y, z)) => {
                    let (dx, dy, dz) = match (name, slot.descriptor.as_str()) {
                        ("above", "()Lnet/minecraft/core/BlockPos;") => (0, 1, 0),
                        ("above", _) => (0, arguments[0] as i32, 0),
                        ("below", "()Lnet/minecraft/core/BlockPos;") => (0, -1, 0),
                        ("offset", _) => (
                            arguments[0] as i32,
                            arguments[1] as i32,
                            arguments[2] as i32,
                        ),
                        ("immutable", _) => (0, 0, 0),
                        _ => return None,
                    };
                    add(Object::BlockPos(
                        x.wrapping_add(dx),
                        y.wrapping_add(dy),
                        z.wrapping_add(dz),
                    ))
                }
                _ => return None,
            },
            ("ClientboundSetEntityMotionPacket", "<init>") => argument(arguments[0])
                .as_ref()
                .and_then(entity)
                .map_or(0, |entity| {
                    let entity = entity.get_entity();
                    add(Object::Motion(entity.velocity.load()))
                }),
            ("ServerChunkCache", "sendToTrackingPlayersAndSelf") => {
                if let Some(entity) = argument(arguments[0]).as_ref().and_then(entity) {
                    entity.get_entity().send_velocity_to_watchers();
                    if let Some(player) = entity.get_player() {
                        player.send_own_velocity(entity.get_entity().velocity.load());
                    }
                }
                0
            }
            ("ServerPlayer", "get.connection") => match this {
                Some(Object::Entity(entity)) => add(Object::Connection(entity)),
                _ => 0,
            },
            ("ServerGamePacketListenerImpl", "send") => {
                if let (Some(connection), Some(Object::Motion(velocity))) =
                    (this.as_ref().and_then(entity), argument(arguments[0]))
                    && let Some(player) = connection.get_player()
                {
                    player.send_own_velocity(velocity);
                }
                0
            }
            (_, "set.fallDistance") => {
                if let Some(living) = this
                    .as_ref()
                    .and_then(entity)
                    .and_then(EntityBase::get_living_entity)
                {
                    living.entity.fall_distance.store(double(arguments[0]));
                }
                0
            }
            _ => return None,
        },
    )
}

/// A Fabric block class whose `fallOn` the general module compiled.
pub(super) struct CompiledBlock {
    pub module: Arc<GeneralModule>,
    pub class: String,
    pub block: &'static Block,
}

fn volume(low: [i32; 3], high: [i32; 3]) -> u64 {
    (0..3)
        .map(|axis| (high[axis] - low[axis] + 1) as u64)
        .product()
}

impl BlockBehaviour for CompiledBlock {
    /// The compiled `useWithoutItem`, off the tick: vanilla loads the chunks it reads, which
    /// Pumpkin does asynchronously, so the call waits for them on a blocking thread.
    // shortcut: its world changes land after this tick, not inside it as in vanilla.
    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if !self
            .module
            .has(&self.class, "useWithoutItem", USE_WITHOUT_ITEM)
        {
            return BlockActionResult::Pass;
        }
        let module = self.module.clone();
        let class = self.class.clone();
        let block = self.block;
        let world = args.world.clone();
        let player = args.player.clone();
        let position = args.position.0;
        let state = args.world.get_block_state_id(args.position).as_raw();
        // The simulation thread has no Tokio context; the player's task runs on the runtime.
        let runner = args.player.clone();
        let call = move || {
            OFF_TICK.with(|off| off.set(true));
            let words = [
                add(Object::Block(block)),
                add(Object::BlockState(state)),
                add(Object::World(world)),
                add(Object::BlockPos(position.x, position.y, position.z)),
                add(Object::Player(player)),
                0,
            ];
            let outcome = module.call(&class, "useWithoutItem", USE_WITHOUT_ITEM, &words);
            SCOPE.with(|scope| scope.borrow_mut().clear());
            match outcome {
                Ok((0, _)) => {}
                Ok((status, _)) => {
                    tracing::warn!("{class}.useWithoutItem terminó con el estado {status}");
                }
                Err(error) => tracing::warn!("{class}.useWithoutItem: {error}"),
            }
        };
        runner.spawn_task(async move {
            let _ = tokio::task::spawn_blocking(call).await;
        });
        BlockActionResult::Success
    }
    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        if !self.module.has(&self.class, "fallOn", FALL_ON) {
            if let Some(living) = args.entity.get_living_entity() {
                living.handle_fall_damage(args.entity, args.fall_distance, 1.0);
            }
            return;
        }
        // SAFETY: the scope lends the entity only for this call and is cleared before it ends.
        let entity: &'static dyn EntityBase =
            unsafe { std::mem::transmute::<&dyn EntityBase, &'static dyn EntityBase>(args.entity) };
        let position = args
            .entity
            .get_entity()
            .get_block_pos_below_that_affects_my_movement();
        let words = [
            add(Object::Block(self.block)),
            add(Object::World(args.world.clone())),
            add(Object::BlockState(self.block.default_state.id.as_raw())),
            add(Object::BlockPos(position.0.x, position.0.y, position.0.z)),
            add(Object::Entity(entity)),
            bits(f64::from(args.fall_distance)),
        ];
        let outcome = self.module.call(&self.class, "fallOn", FALL_ON, &words);
        SCOPE.with(|scope| scope.borrow_mut().clear());
        match outcome {
            Ok((0, _)) => {}
            Ok((status, _)) => {
                tracing::warn!("{}.fallOn terminó con el estado {status}", self.class)
            }
            Err(error) => tracing::warn!("{}.fallOn: {error}", self.class),
        }
    }
}

/// Loads the general module of a JAR with block classes and serves its host slots.
pub(super) fn load(jar: &std::path::Path) -> Result<Arc<GeneralModule>> {
    let (directory, _) = pumpkin_hybrid_compat::aot::general_cached(
        jar,
        std::path::Path::new(".aot-cache/general"),
        &[],
    )?;
    Ok(Arc::new(GeneralModule::load(&directory, Box::new(serve))?))
}
