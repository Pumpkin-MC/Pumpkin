//! NeoForge's and Forge's `DeferredRegister`: a mod lists what it adds to a registry with the
//! supplier that makes each entry, and FML makes them all at its `RegisterEvent`, after the
//! `@Mod` constructors and before the server starts. The host keeps each register and its
//! entries, and `register_all` makes them in vanilla's registry order: the blocks first, then the
//! items. A block is a `Block` built from `BlockBehaviour.Properties`, which the host models as
//! the values Pumpkin's dynamic registry takes; an item of a block is its block's. The holder a
//! mod keeps answers `get` with the registered object.
// shortcut: registers of other registries (creative tabs, block entities, entities) are kept but
// not made; upgrade them as a mod needs one on the server.

use super::{Object, add, argument, constant, warn};
use pumpkin_data::Block;
use pumpkin_hybrid_compat::aot::{
    fabric_content::{ContentBlock, ContentItem, FabricContent, MAP_COLORS},
    general_runtime::{GeneralModule, read_string, retain},
};
use std::{
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

/// A register: its mod, its registry and its entries in registration order.
struct Register {
    modid: String,
    registry: &'static str,
    entries: Vec<Entry>,
    /// Whether the mod handed it its bus (`register(IEventBus)`), which makes FML fill it.
    active: bool,
}

/// What makes an entry.
enum Factory {
    /// `registerBlock(name, function, properties)`: the function of the properties.
    Block { function: i64, properties: Option<i64> },
    /// `registerSimpleBlockItem`: the item of a block entry, by its register and index.
    BlockItem { block: (usize, usize) },
    /// `register(name, supplier)`, made only for the registries the host models.
    Supplier(i64),
}

struct Entry {
    name: String,
    factory: Factory,
    /// The registered object, once made.
    made: Option<Made>,
}

#[derive(Clone, Copy)]
enum Made {
    Block(&'static Block),
    /// A `BlockEntityType`, by its `block_entities` index.
    BlockEntityType(usize),
}

/// Vanilla's `DyeColor`s, in ordinal order.
pub(super) const DYE_COLORS: [&str; 16] = [
    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan",
    "purple", "blue", "brown", "green", "red", "black",
];

pub(super) fn dye(ordinal: u8) -> i64 {
    constant(Object::DyeColor(ordinal), |known| matches!(known, Object::DyeColor(other) if *other == ordinal))
}

/// Vanilla block classes a mod's block is of or extends, and a vanilla block of that class whose state
/// properties its `createBlockStateDefinition` adds; `None` for a class that adds none.
// shortcut: the states only for those `blocks::ENGINE` does not name, whose behaviour is a plain
// block's.
const SUPER_STATES: [(&str, Option<&str>); 50] = [
    ("Block", None),
    ("BaseEntityBlock", None),
    ("BushBlock", None),
    ("FlowerBlock", None),
    ("DirectionalBlock", None),
    ("HorizontalDirectionalBlock", None),
    ("GrowingPlantBodyBlock", None),
    ("CarpetBlock", None),
    ("FlowerPotBlock", None),
    ("DropExperienceBlock", None),
    ("TorchBlock", None),
    ("LeavesBlock", Some("minecraft:oak_leaves")),
    ("RotatedPillarBlock", Some("minecraft:oak_log")),
    ("SlabBlock", Some("minecraft:oak_slab")),
    ("StairBlock", Some("minecraft:oak_stairs")),
    ("SaplingBlock", Some("minecraft:oak_sapling")),
    ("CropBlock", Some("minecraft:wheat")),
    ("StemBlock", Some("minecraft:pumpkin_stem")),
    ("DoorBlock", Some("minecraft:oak_door")),
    ("TrapDoorBlock", Some("minecraft:oak_trapdoor")),
    ("SweetBerryBushBlock", Some("minecraft:sweet_berry_bush")),
    ("GrowingPlantHeadBlock", Some("minecraft:kelp")),
    ("VineBlock", Some("minecraft:vine")),
    ("MultifaceBlock", Some("minecraft:glow_lichen")),
    ("DoublePlantBlock", Some("minecraft:sunflower")),
    ("TallFlowerBlock", Some("minecraft:sunflower")),
    ("WallBlock", Some("minecraft:cobblestone_wall")),
    ("FenceBlock", Some("minecraft:oak_fence")),
    ("FenceGateBlock", Some("minecraft:oak_fence_gate")),
    ("ButtonBlock", Some("minecraft:oak_button")),
    ("PressurePlateBlock", Some("minecraft:oak_pressure_plate")),
    ("LanternBlock", Some("minecraft:lantern")),
    ("CampfireBlock", Some("minecraft:campfire")),
    ("ChestBlock", Some("minecraft:chest")),
    ("BarrelBlock", Some("minecraft:barrel")),
    ("StandingSignBlock", Some("minecraft:oak_sign")),
    ("WallSignBlock", Some("minecraft:oak_wall_sign")),
    ("CeilingHangingSignBlock", Some("minecraft:oak_hanging_sign")),
    ("WallHangingSignBlock", Some("minecraft:oak_wall_hanging_sign")),
    ("BedBlock", Some("minecraft:red_bed")),
    ("CakeBlock", Some("minecraft:cake")),
    ("AmethystClusterBlock", Some("minecraft:amethyst_cluster")),
    ("HugeMushroomBlock", Some("minecraft:red_mushroom_block")),
    ("WallTorchBlock", Some("minecraft:wall_torch")),
    ("LadderBlock", Some("minecraft:ladder")),
    ("LeverBlock", Some("minecraft:lever")),
    ("SnowLayerBlock", Some("minecraft:snow")),
    ("CandleBlock", Some("minecraft:candle")),
    ("FaceAttachedHorizontalDirectionalBlock", None),
    ("IronBarsBlock", Some("minecraft:iron_bars")),
];

/// A block a mod makes of `class`, with that class's states when it is vanilla's; a class of the
/// mod gives its own when its constructor runs (`construct_block`).
fn made_block(class: String, properties: Properties) -> ModBlock {
    let (state, default_state) = class_states(&class);
    ModBlock { properties, class, state, default_state, ..ModBlock::default() }
}

/// The state properties of a vanilla block class and their defaults.
fn class_states(class: &str) -> (Vec<(String, Vec<String>)>, Vec<(String, String)>) {
    model_of(class).map(vanilla_states).unwrap_or_default()
}

/// A vanilla block of a vanilla block class that has state properties.
pub(super) fn model_of(class: &str) -> Option<&'static Block> {
    let class = class.strip_prefix("net/minecraft/world/level/block/")?;
    Block::from_name(SUPER_STATES.iter().find(|(known, _)| *known == class)?.1?)
}

/// Vanilla block classes' own state properties: a block of the class, and the key.
fn class_property(owner: &str, field: &str) -> Option<(&'static str, &'static str)> {
    Some(match (owner, field) {
        ("CropBlock", "static.AGE") => ("minecraft:wheat", "age"),
        ("BeetrootBlock", "static.AGE") => ("minecraft:beetroots", "age"),
        ("SweetBerryBushBlock", "static.AGE") => ("minecraft:sweet_berry_bush", "age"),
        ("StemBlock", "static.AGE") => ("minecraft:pumpkin_stem", "age"),
        ("NetherWartBlock", "static.AGE") => ("minecraft:nether_wart", "age"),
        ("CocoaBlock", "static.AGE") => ("minecraft:cocoa", "age"),
        ("SaplingBlock", "static.STAGE") => ("minecraft:oak_sapling", "stage"),
        _ => return None,
    })
}

/// Vanilla's enum state properties by field name: a block that has one, and its key.
fn vanilla_enum_property(field: &str) -> Option<(&'static str, &'static str)> {
    Some(match field {
        "FACE" | "ATTACH_FACE" => ("minecraft:lever", "face"),
        "HALF" => ("minecraft:oak_stairs", "half"),
        "STAIRS_SHAPE" => ("minecraft:oak_stairs", "shape"),
        "DOUBLE_BLOCK_HALF" => ("minecraft:tall_grass", "half"),
        "SLAB_TYPE" => ("minecraft:oak_slab", "type"),
        "CHEST_TYPE" => ("minecraft:chest", "type"),
        "BED_PART" => ("minecraft:red_bed", "part"),
        "DOOR_HINGE" => ("minecraft:oak_door", "hinge"),
        "BELL_ATTACHMENT" => ("minecraft:bell", "attachment"),
        "HORIZONTAL_AXIS" => ("minecraft:nether_portal", "axis"),
        _ => return None,
    })
}

pub(super) fn is_a(class: &str, of: &str) -> bool {
    pumpkin_hybrid_compat::aot::general_runtime::server_is_a(class, of)
}

/// A vanilla block's property `key`, with its values in vanilla's order.
fn vanilla_property(block: &str, key: &str) -> Option<i64> {
    let (state, _) = vanilla_states(Block::from_name(block)?);
    let (_, values) = state.into_iter().find(|(name, _)| name == key)?;
    // The enums a 1.21.1 module compiles, whose constants its states give back.
    let class = match (block, key) {
        ("minecraft:tall_grass", "half") => Some("net/minecraft/world/level/block/state/properties/DoubleBlockHalf"),
        ("minecraft:lever", "face") => Some("net/minecraft/world/level/block/state/properties/AttachFace"),
        _ => None,
    }
    .filter(|class| super::MODULE.get().is_some_and(|module| module.compiles(class)));
    Some(property_of(key, &values.iter().map(String::as_str).collect::<Vec<_>>(), class))
}

/// A vanilla block's state properties, each with its values in vanilla's order, and the values
/// of its default state.
fn vanilla_states(block: &Block) -> (Vec<(String, Vec<String>)>, Vec<(String, String)>) {
    let props = |id| {
        block
            .properties(id)
            .map(|properties| {
                properties
                    .to_props()
                    .into_iter()
                    .map(|property| (property.key_str().to_owned(), property.value_str().to_owned()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let default_state = props(block.default_state.id);
    let mut state: Vec<(String, Vec<String>)> = default_state.iter().map(|(key, _)| (key.clone(), Vec::new())).collect();
    for each in block.states {
        for (key, value) in props(each.id) {
            if let Some((_, values)) = state.iter_mut().find(|(other, _)| *other == key)
                && !values.contains(&value)
            {
                values.push(value);
            }
        }
    }
    (state, default_state)
}

static REGISTERS: Mutex<Vec<Register>> = Mutex::new(Vec::new());

/// `BlockBehaviour.Properties`, as Pumpkin's registration takes them.
#[derive(Clone)]
pub(super) struct Properties {
    hardness: f32,
    blast_resistance: f32,
    requires_correct_tool: bool,
    sound_type: String,
    map_color: u8,
    instrument: String,
    luminance: Option<i64>,
    can_occlude: bool,
    has_collision: bool,
    replaceable: bool,
    random_ticks: bool,
    speed_factor: f32,
    jump_factor: f32,
    /// `friction`, vanilla's slipperiness (0.6 unless set).
    // shortcut: kept, not registered; Pumpkin's dynamic blocks have no friction. Pass it
    // through `BlockExtras` when a mod's slippery block must slide in play.
    #[allow(dead_code)]
    friction: f32,
}

impl Default for Properties {
    /// `Properties.of()`.
    fn default() -> Self {
        Self {
            hardness: 0.0,
            blast_resistance: 0.0,
            requires_correct_tool: false,
            sound_type: "stone".into(),
            map_color: 0,
            instrument: "HARP".into(),
            luminance: None,
            can_occlude: true,
            has_collision: true,
            replaceable: false,
            random_ticks: false,
            speed_factor: 1.0,
            jump_factor: 1.0,
            friction: 0.6,
        }
    }
}

impl Properties {
    /// `Properties.ofFullCopy(block)`: what vanilla's block was made with.
    fn of_block(block: &Block) -> Self {
        let state = block.default_state;
        Self {
            hardness: block.hardness,
            blast_resistance: block.blast_resistance,
            requires_correct_tool: state.tool_required(),
            sound_type: pumpkin_data::block_properties::SOUND_TYPES
                .get(usize::from(state.sound_type))
                .map_or_else(|| "stone".into(), |sound| sound.name.to_ascii_lowercase()),
            map_color: block.map_color,
            instrument: format!("{:?}", state.instrument).to_ascii_uppercase(),
            luminance: None,
            can_occlude: state.opacity > 0 || state.is_full_cube(),
            has_collision: block.states.iter().any(|state| state.get_block_collision_shapes().next().is_some()),
            replaceable: state.replaceable(),
            random_ticks: block.states.iter().any(|state| pumpkin_data::block_properties::has_random_ticks(state.id)),
            speed_factor: block.velocity_multiplier,
            jump_factor: block.jump_velocity_multiplier,
            friction: block.slipperiness,
        }
    }
}

static PROPERTIES: Mutex<Vec<Properties>> = Mutex::new(Vec::new());

/// A `Block` a mod made, before FML registers it: its properties and class, its state
/// properties and default state, and the fields of its class, which the server keeps.
#[derive(Clone, Default)]
pub(super) struct ModBlock {
    properties: Properties,
    class: String,
    state: Vec<(String, Vec<String>)>,
    default_state: Vec<(String, String)>,
    fields: std::collections::HashMap<String, i64>,
    /// What Pumpkin registered for it (`Registry.register(BLOCK, key, block)`).
    registered: Option<&'static Block>,
}

const BUILDER_DESCRIPTOR: &str = "(Lnet/minecraft/world/level/block/state/StateDefinition$Builder;)V";

/// A `BooleanProperty` or `EnumProperty` as the module holds it.
fn property(name: &str, values: &[&str]) -> i64 {
    property_of(name, values, None)
}

/// One of the module's enum `class`, whose constants are its values.
fn property_of(name: &str, values: &[&str], class: Option<&str>) -> i64 {
    let class = class.map(str::to_owned);
    let values: Vec<String> = values.iter().map(|value| (*value).to_owned()).collect();
    let key = name.to_owned();
    constant(Object::ModProperty(key.clone(), values.clone(), class.clone()), move |known| {
        matches!(known, Object::ModProperty(other, same, of) if *other == key && *same == values && *of == class)
    })
}

/// A state value as the module gives it to `setValue`: a boolean, a boxed integer, a direction
/// or a server enum constant (`Direction$Axis.X`).
pub(super) fn state_value(word: i64) -> Option<String> {
    use pumpkin_hybrid_compat::aot::general_runtime::{boolean, read_integer};
    if let Some(value) = read_integer(word) {
        return Some(value.to_string());
    }
    if Some(word) == boolean(true) {
        return Some("true".into());
    }
    if Some(word) == boolean(false) {
        return Some("false".into());
    }
    match argument(word) {
        Some(Object::Direction(side)) => Some(format!("{side:?}").to_ascii_lowercase()),
        Some(Object::ServerConstant(_, name)) => Some(name.to_ascii_lowercase()),
        _ => None,
    }
    .or_else(|| serialized_name(word))
}

/// `getSerializedName()` of a module's `StringRepresentable` enum constant.
fn serialized_name(word: i64) -> Option<String> {
    const DESCRIPTOR: &str = "()Ljava/lang/String;";
    let module = super::MODULE.get()?;
    let (class, _) = module.class_of(word)?;
    // A constant with a body is `Foo$1`, whose method may be its enum's.
    let base = class.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('$');
    let owner = [class, base].into_iter().find(|owner| module.has(owner, "getSerializedName", DESCRIPTOR))?.to_owned();
    match module.call(&owner, "getSerializedName", DESCRIPTOR, &[word]) {
        Ok((0, name)) => read_string(name),
        _ => None,
    }
}

/// `EnumProperty.create(name, Foo.class)` of a module's enum: its constants' serialized names.
fn enum_property(name: &str, class_word: i64) -> Option<i64> {
    let module = super::MODULE.get()?;
    let Some(class) = module.class_of(class_word).and_then(|(_, of)| of).map(str::to_owned) else {
        warn(&format!("EnumProperty {name}: sin clase {:?}", module.class_of(class_word)));
        return None;
    };
    let values = format!("()[L{class};");
    if !module.has(&class, "values", &values) {
        warn(&format!("EnumProperty {name}: {class}.values() no exportado"));
        return None;
    }
    let (status, array) = module.call(&class, "values", &values, &[]).ok()?;
    if status != 0 {
        warn(&format!("{class}.values() terminó con el estado {status}"));
        return None;
    }
    let values: Vec<String> = pumpkin_hybrid_compat::aot::general_runtime::read_array(array)?
        .into_iter()
        .map(serialized_name)
        .collect::<Option<_>>()?;
    Some(property_of(name, &values.iter().map(String::as_str).collect::<Vec<_>>(), Some(&class)))
}

/// The constant of the module's enum `class` whose serialized name is `value`.
pub(super) fn enum_constant(class: &str, value: &str) -> Option<i64> {
    static CONSTANTS: Mutex<Vec<(String, Vec<(String, i64)>)>> = Mutex::new(Vec::new());
    let find = || {
        let known = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, constants) = known.iter().find(|(of, _)| of == class)?;
        Some(constants.iter().find(|(name, _)| name == value).map(|(_, word)| *word))
    };
    if let Some(found) = find() {
        return found;
    }
    let (_, array) = super::MODULE.get()?.call(class, "values", &format!("()[L{class};"), &[]).ok().filter(|(status, _)| *status == 0)?;
    let constants = pumpkin_hybrid_compat::aot::general_runtime::read_array(array)?
        .into_iter()
        .map(|word| Some((serialized_name(word)?, word)))
        .collect::<Option<_>>()?;
    CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner).push((class.to_owned(), constants));
    find()?
}

/// `pumpkin$super(properties)` of a mod's block: vanilla's `Block` constructor, which keeps the
/// properties and asks the class for its state properties (`createBlockStateDefinition`).
fn construct_block(index: usize, properties: Properties) -> Option<i64> {
    let class = {
        let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
        let block = blocks.get_mut(index)?;
        block.properties = properties;
        block.class.clone()
    };
    let module = super::MODULE.get()?;
    let exporters = module.exporters("createBlockStateDefinition", BUILDER_DESCRIPTOR);
    // The nearest class up its superclass chain that declares it, as a virtual call finds.
    let declaring = std::iter::successors(Some(class.as_str()), |at| module.hosted_super(at))
        .find(|at| exporters.iter().any(|other| other == at));
    if let Some(declaring) = declaring {
        let words = [add(Object::ModBlock(index)), add(Object::StateBuilder(index))];
        match module.call(declaring, "createBlockStateDefinition", BUILDER_DESCRIPTOR, &words) {
            Ok((0, _)) => {}
            other => {
                warn(&format!("{class}.createBlockStateDefinition falló: {:?}", other.map(|(status, _)| status)));
                return None;
            }
        }
    } else if let Some(vanilla) = std::iter::successors(Some(class.as_str()), |at| module.hosted_super(at)).last() {
        let (state, default_state) = class_states(vanilla);
        let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
        let block = blocks.get_mut(index)?;
        (block.state, block.default_state) = (state, default_state);
    }
    Some(0)
}

static BLOCKS: Mutex<Vec<ModBlock>> = Mutex::new(Vec::new());
/// A block a table names: vanilla's, or a mod's by index.
#[derive(Clone, Copy, Debug)]
pub(super) enum BlockRef {
    Vanilla(&'static Block),
    Mod(usize),
}

impl BlockRef {
    pub(super) fn of(word: i64) -> Option<Self> {
        match argument(word)? {
            Object::Block(block) => Some(Self::Vanilla(block)),
            Object::ModBlock(index) => Some(Self::Mod(index)),
            _ => None,
        }
    }
}

static STRIPPABLE: Mutex<Vec<(BlockRef, BlockRef)>> = Mutex::new(Vec::new());

/// A numeric or boolean constant of vanilla's `BlockStateProperties`, by field name.
fn block_state_property(field: &str) -> Option<(String, Vec<String>)> {
    let range = |name: &str, min: i32, max: i32| Some((name.to_owned(), (min..=max).map(|value| value.to_string()).collect()));
    if let Some(max) = field.strip_prefix("AGE_") {
        return range("age", 0, max.parse().ok()?);
    }
    match field {
        "DISTANCE" => range("distance", 1, 7),
        "STABILITY_DISTANCE" => range("distance", 0, 7),
        "LEVEL" | "POWER" => range(&field.to_ascii_lowercase(), 0, 15),
        "LEVEL_CAULDRON" => range("level", 1, 3),
        "LEVEL_COMPOSTER" => range("level", 0, 8),
        "LEVEL_FLOWING" => range("level", 1, 8),
        "MOISTURE" => range("moisture", 0, 7),
        "STAGE" => range("stage", 0, 1),
        "ROTATION_16" => range("rotation", 0, 15),
        "BITES" => range("bites", 0, 6),
        "CANDLES" | "EGGS" | "PICKLES" | "FLOWER_AMOUNT" => range(&field.to_ascii_lowercase(), 1, 4),
        "HATCH" => range("hatch", 0, 2),
        "LAYERS" => range("layers", 1, 8),
        "NOTE" => range("note", 0, 24),
        "DELAY" => range("delay", 1, 4),
        "UNSTABLE" | "PERSISTENT" | "WATERLOGGED" | "LIT" | "POWERED" | "OPEN" | "OCCUPIED" | "SNOWY"
        | "HANGING" | "ATTACHED" | "DISARMED" | "ENABLED" | "EXTENDED" | "INVERTED" | "IN_WALL"
        | "TRIGGERED" | "BERRIES" | "BLOOM" | "SHRIEKING" | "CAN_SUMMON" | "CRACKED" | "DRAG"
        | "EYE" | "CONDITIONAL" | "BOTTOM" | "SHORT" | "HAS_BOOK" | "HAS_RECORD" | "LOCKED"
        | "UP" | "DOWN" | "NORTH" | "EAST" | "SOUTH" | "WEST" => {
            Some((field.to_ascii_lowercase(), vec!["true".into(), "false".into()]))
        }
        _ => None,
    }
}

/// The position of a constructor's `BlockBehaviour.Properties` among its arguments.
fn property_argument(descriptor: &str) -> Option<usize> {
    argument_of(descriptor, "Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;")
}

/// The position of the first argument of type `wanted` (a descriptor) in a method descriptor.
pub(super) fn argument_of(descriptor: &str, wanted: &str) -> Option<usize> {
    let parameters = descriptor.strip_prefix('(')?.split_once(')')?.0;
    let (mut at, mut index) = (0, 0);
    let bytes = parameters.as_bytes();
    while at < bytes.len() {
        let start = at;
        while bytes[at] == b'[' {
            at += 1;
        }
        if bytes[at] == b'L' {
            at = start + parameters[start..].find(';')? + 1;
        } else {
            at += 1;
        }
        if &parameters[start..at] == wanted {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// The block Pumpkin registered for a mod's block, once registered.
pub(super) fn registered_block(index: usize) -> Option<&'static Block> {
    BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.registered
}

/// The mods' blocks the engine registered: their index, class and block.
pub(super) fn registered_blocks() -> Vec<(usize, String, &'static Block)> {
    let blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    blocks.iter().enumerate().filter_map(|(index, block)| Some((index, block.class.clone(), block.registered?))).collect()
}

pub(super) fn class_of(index: usize) -> Option<String> {
    Some(BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.class.clone())
}

/// Whether a mod's block collides and whether its states tick at random, as its properties say.
pub(super) fn block_traits(index: usize) -> Option<(bool, bool)> {
    let blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    let properties = &blocks.get(index)?.properties;
    Some((properties.has_collision, properties.random_ticks))
}

/// The block Pumpkin has for a mod's one now, after a change to its states.
pub(super) fn set_registered(index: usize, block: &'static Block) {
    if let Some(known) = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index) {
        known.registered = Some(block);
    }
}

/// The mods' blocks that burn, with their chances to catch fire and to burn away, and the items
/// that compost: asked for before the engine has them.
static FLAMMABLE: Mutex<Vec<(usize, u8, u8)>> = Mutex::new(Vec::new());
static COMPOSTABLE: Mutex<Vec<(i64, f32)>> = Mutex::new(Vec::new());

/// Gives the engine those chances, once it has every block and item.
pub(super) fn settle_chances() {
    for (index, spread, burn) in std::mem::take(&mut *FLAMMABLE.lock().unwrap_or_else(PoisonError::into_inner)) {
        match registered_block(index).and_then(|block| Block::set_dynamic_flammable(block.name, spread, burn).ok()) {
            Some(block) => set_registered(index, block),
            None => warn("un bloque de un mod no arderá: no está registrado"),
        }
    }
    for (word, chance) in std::mem::take(&mut *COMPOSTABLE.lock().unwrap_or_else(PoisonError::into_inner)) {
        match argument(word).and_then(|item| super::items::item_id(&item)) {
            Some(item) => pumpkin_core::block::blocks::composter::MOD_CHANCES.lock().unwrap_or_else(PoisonError::into_inner).push((item, chance)),
            None => warn("un objeto de un mod no se compostará: no está registrado"),
        }
    }
}

/// The mod's block a registered one is.
pub(super) fn index_of(block: &Block) -> Option<usize> {
    if !block.is_dynamic() {
        return None;
    }
    let blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    blocks.iter().position(|known| known.registered.is_some_and(|registered| registered.id == block.id))
}

/// A block as the module holds it: vanilla's, or a mod's once registered.
pub(super) fn block_of(object: &Object) -> Option<&'static Block> {
    match object {
        Object::Block(block) => Some(block),
        Object::ModBlock(index) => registered_block(*index),
        _ => None,
    }
}

/// The class a mod's block was made as: the mod's own, or the vanilla one it constructed.
pub(super) fn block_class(index: usize) -> Option<String> {
    BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).get(index).map(|block| block.class.clone())
}

fn properties(object: Option<Object>) -> Option<Properties> {
    match object? {
        Object::BlockProperties(index) => PROPERTIES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(index)
            .cloned(),
        _ => None,
    }
}

fn new_properties(properties: Properties) -> i64 {
    let mut all = PROPERTIES.lock().unwrap_or_else(PoisonError::into_inner);
    all.push(properties);
    add(Object::BlockProperties(all.len() - 1))
}

/// The register's index, which the mod made with `create*`.
fn new_register(modid: String, registry: &'static str) -> i64 {
    let mut all = REGISTERS.lock().unwrap_or_else(PoisonError::into_inner);
    all.push(Register {
        modid,
        registry,
        entries: Vec::new(),
        active: false,
    });
    // Mods keep registers and holders in statics: their handles last as long as the server.
    let index = all.len() - 1;
    drop(all);
    constant(Object::DeferredRegister(index), move |known| matches!(known, Object::DeferredRegister(other) if *other == index))
}

fn push(register: usize, name: String, factory: Factory) -> Option<i64> {
    let mut all = REGISTERS.lock().unwrap_or_else(PoisonError::into_inner);
    let entries = &mut all.get_mut(register)?.entries;
    entries.push(Entry {
        name,
        factory,
        made: None,
    });
    let entry = entries.len() - 1;
    // The register keeps the mod's lambdas until FML makes the entries.
    retain();
    drop(all);
    Some(constant(Object::DeferredHolder(register, entry), move |known| {
        matches!(known, Object::DeferredHolder(r, e) if *r == register && *e == entry)
    }))
}

/// The slots of `DeferredRegister`, its holders and `BlockBehaviour.Properties`.
pub(super) fn serve(
    (full, class, name, descriptor): (&str, &str, &str, &str),
    this: Option<Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    let first = || argument(arguments.first().copied().unwrap_or(0));
    let answer = match (class, name) {
        ("DeferredRegister", "createBlocks") => Some(new_register(read_string(arguments[0])?, "minecraft:block")),
        ("DeferredRegister", "createItems") => Some(new_register(read_string(arguments[0])?, "minecraft:item")),
        // `create(registry or its key, modid)`, and `createDataComponents(key, modid)`.
        ("DeferredRegister", "create" | "createDataComponents") => {
            let registry = match first()? {
                Object::BuiltInRegistry(id) | Object::RegistryKey(id) => id,
                _ => return Some(None),
            };
            Some(new_register(read_string(arguments[1])?, registry))
        }
        ("DeferredRegister" | "DeferredRegister$Blocks" | "DeferredRegister$Items" | "DeferredRegister$DataComponents", "register")
            if descriptor.starts_with("(Lnet/neoforged/bus/api/IEventBus;)")
                || descriptor.starts_with("(Lnet/minecraftforge/eventbus/api/bus/BusGroup;)") =>
        {
            let Object::DeferredRegister(register) = this? else { return Some(None) };
            REGISTERS.lock().unwrap_or_else(PoisonError::into_inner).get_mut(register)?.active = true;
            Some(0)
        }
        ("DeferredRegister$Blocks", "registerBlock") => {
            let Object::DeferredRegister(register) = this? else { return Some(None) };
            let name = read_string(arguments[0])?;
            // `(name, function, properties supplier)`, `(name, function, properties)` or
            // `(name, function)`, whose properties are `Properties.of()`.
            let properties = arguments.get(2).copied();
            push(register, name, Factory::Block { function: arguments[1], properties })
        }
        ("DeferredRegister$Blocks", "registerSimpleBlock") => {
            let Object::DeferredRegister(register) = this? else { return Some(None) };
            let name = read_string(arguments[0])?;
            push(register, name, Factory::Block { function: 0, properties: arguments.get(1).copied() })
        }
        ("DeferredRegister$Items", "registerSimpleBlockItem") => {
            let Object::DeferredRegister(register) = this? else { return Some(None) };
            // `(holder)` names the item as its block; `(name, supplier)` gives a holder.
            let (name, holder) = match descriptor {
                d if d.starts_with("(Ljava/lang/String;") => (Some(read_string(arguments[0])?), arguments[1]),
                _ => (None, arguments[0]),
            };
            let Object::DeferredHolder(block_register, block_entry) = argument(holder)? else {
                return Some(None);
            };
            let name = match name {
                Some(name) => name,
                None => REGISTERS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(block_register)?
                    .entries
                    .get(block_entry)?
                    .name
                    .clone(),
            };
            push(register, name, Factory::BlockItem { block: (block_register, block_entry) })
        }
        ("DeferredRegister" | "DeferredRegister$Blocks" | "DeferredRegister$Items", "register")
            if descriptor.starts_with("(Ljava/lang/String;") =>
        {
            let Object::DeferredRegister(register) = this? else { return Some(None) };
            push(register, read_string(arguments[0])?, Factory::Supplier(arguments[1]))
        }
        // The holders: the registered object, and its key.
        ("DeferredHolder" | "DeferredBlock" | "DeferredItem" | "RegistryObject" | "Supplier", "get" | "value")
            if matches!(this, Some(Object::DeferredHolder(..))) =>
        {
            let Object::DeferredHolder(register, entry) = this? else { return Some(None) };
            let all = REGISTERS.lock().unwrap_or_else(PoisonError::into_inner);
            match all.get(register)?.entries.get(entry)?.made? {
                Made::Block(block) => Some(super::block(block)),
                Made::BlockEntityType(index) => Some(super::block_entities::type_word(index)),
            }
        }
        ("DeferredHolder" | "DeferredBlock" | "DeferredItem" | "RegistryObject", "getId") => {
            let Object::DeferredHolder(register, entry) = this? else { return Some(None) };
            let all = REGISTERS.lock().unwrap_or_else(PoisonError::into_inner);
            let register = all.get(register)?;
            let id = format!("{}:{}", register.modid, register.entries.get(entry)?.name);
            drop(all);
            Some(add(Object::Identifier(id)))
        }
        ("DeferredHolder" | "DeferredBlock" | "DeferredItem" | "RegistryObject" | "Holder" | "Supplier", "instanceof")
            if matches!(this, Some(Object::DeferredHolder(..))) =>
        {
            Some(1)
        }
        // Forge's `ForgeRegistries`, and `DeferredRegister.key(name)`: the entry's key, which
        // `setId` takes and the host ignores (the key is the entry's).
        ("ForgeRegistries", field) if field.starts_with("static.") => {
            let registry: &'static str = match &field[7..] {
                "BLOCKS" => "minecraft:block",
                "ITEMS" => "minecraft:item",
                "BLOCK_ENTITY_TYPES" => "minecraft:block_entity_type",
                _ => return Some(None),
            };
            Some(constant(Object::BuiltInRegistry(registry), move |known| matches!(known, Object::BuiltInRegistry(other) if *other == registry)))
        }
        ("DeferredRegister", "key") => {
            let Object::DeferredRegister(register) = this? else { return Some(None) };
            let modid = REGISTERS.lock().unwrap_or_else(PoisonError::into_inner).get(register)?.modid.clone();
            Some(add(Object::Identifier(format!("{modid}:{}", read_string(arguments[0])?))))
        }
        ("BlockSetType", field) if field.starts_with("static.") => Some(constant(Object::Inert, |known| matches!(known, Object::Inert))),
        // `new BlockItem(block, properties)`, or a mod's subclass whose constructor is `super(...)`.
        (_, "<init>") if descriptor.starts_with("(Lnet/minecraft/world/level/block/Block;Lnet/minecraft/world/item/Item$Properties;)") => {
            let (Some(object), Some(Object::ItemProperties(index))) = (first(), argument(arguments[1])) else {
                return Some(None);
            };
            // A block Pumpkin could not register: a plain item of it (see `Registry.register`).
            let Some(block) = block_of(&object) else {
                return Some(Some(super::items::plain_item(full, index)?));
            };
            let stack = super::items::properties_stack(index)?;
            Some(add(Object::ModBlockItem(block.name.to_owned(), stack)))
        }
        // `new SignItem(properties, standing, wall)` and `new HangingSignItem(ceiling, wall,
        // properties)`: it places its first block, 16 a stack.
        ("SignItem" | "HangingSignItem", "<init>") if argument_of(descriptor, "Lnet/minecraft/world/level/block/Block;").is_some() => {
            let at = argument_of(descriptor, "Lnet/minecraft/world/level/block/Block;")?;
            let Some(block) = argument(*arguments.get(at)?).as_ref().and_then(block_of) else { return Some(None) };
            Some(add(Object::ModBlockItem(block.name.to_owned(), 16)))
        }
        // shortcut: every vanilla block item class (`ItemNameBlockItem`, a sign's) is one kind
        // here, so `instanceof` of any of them holds for each; give each its kind when a mod
        // tells them apart.
        (class, "instanceof")
            if matches!(this, Some(Object::ModBlockItem(..)))
                && (class.ends_with("BlockItem") || matches!(class, "Item" | "ItemLike" | "SignItem" | "HangingSignItem")) =>
        {
            Some(1)
        }
        // `BlockBehaviour.Properties`.
        ("BlockBehaviour$Properties", "of") => Some(new_properties(Properties::default())),
        ("BlockBehaviour$Properties", "ofFullCopy" | "ofLegacyCopy") => match first()? {
            Object::Block(block) => Some(new_properties(Properties::of_block(block))),
            // A block of the mod: its own properties.
            Object::ModBlock(index) => {
                let copied = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.properties.clone();
                Some(new_properties(copied))
            }
            _ => return Some(None),
        },
        ("BlockBehaviour$Properties", "instanceof") => Some(i64::from(matches!(this, Some(Object::BlockProperties(_))))),
        ("BlockBehaviour$Properties", _) if matches!(this, Some(Object::BlockProperties(_))) => {
            let Some(Object::BlockProperties(index)) = this else { return Some(None) };
            let mut all = PROPERTIES.lock().unwrap_or_else(PoisonError::into_inner);
            let properties = all.get_mut(index)?;
            let float = |at: usize| f32::from_bits(arguments[at] as u32);
            match (name, descriptor) {
                ("strength", "(F)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;") => {
                    properties.hardness = float(0);
                    properties.blast_resistance = float(0);
                }
                ("strength", _) => {
                    properties.hardness = float(0);
                    properties.blast_resistance = float(1);
                }
                ("destroyTime", _) => properties.hardness = float(0),
                ("explosionResistance", _) => properties.blast_resistance = float(0),
                ("instabreak", _) => {
                    properties.hardness = 0.0;
                    properties.blast_resistance = 0.0;
                }
                ("requiresCorrectToolForDrops", _) => properties.requires_correct_tool = true,
                ("noOcclusion", _) => properties.can_occlude = false,
                ("noCollision" | "noCollission", _) => {
                    properties.can_occlude = false;
                    properties.has_collision = false;
                }
                ("replaceable", _) => properties.replaceable = true,
                ("randomTicks", _) => properties.random_ticks = true,
                ("mapColor", _) => match argument(arguments[0]) {
                    Some(Object::MapColor(id)) => properties.map_color = id,
                    // A dye's colour is its wool's.
                    Some(Object::DyeColor(ordinal)) => {
                        properties.map_color =
                            Block::from_name(&format!("minecraft:{}_wool", DYE_COLORS[usize::from(ordinal)]))?.map_color;
                    }
                    _ => return Some(None),
                },
                ("sound", _) => match argument(arguments[0]) {
                    Some(Object::SoundType(sound)) => properties.sound_type = sound.to_owned(),
                    // A sound type the mod made of its own sounds: only the client plays them,
                    // so the block keeps its default.
                    Some(Object::Inert) => {}
                    _ => return Some(None),
                },
                // The light of each state: the mod's function, which FML evaluates per state.
                ("lightLevel", _) => properties.luminance = Some(arguments[0]),
                ("speedFactor", _) => properties.speed_factor = float(0),
                ("jumpFactor", _) => properties.jump_factor = float(0),
                ("friction", _) => properties.friction = float(0),
                // The key FML gives the block, and what only the client draws.
                ("setId" | "overrideLootTable" | "overrideDescription" | "noLootTable" | "pushReaction"
                | "isValidSpawn" | "isRedstoneConductor" | "isSuffocating" | "isViewBlocking"
                | "emissiveRendering" | "dynamicShape" | "forceSolidOn" | "forceSolidOff" | "noTerrainParticles"
                | "ignitedByLava" | "liquid" | "air"
                // Minecraft's own spelling, and what a note block plays and how a plant sits.
                | "instrument" | "offsetType", _) => {}
                _ => return Some(None),
            }
            drop(all);
            Some(add(Object::BlockProperties(index)))
        }
        // A block is a `BlockBehaviour`, as vanilla's `Block` extends it.
        ("BlockBehaviour", "instanceof") => Some(i64::from(matches!(this, Some(Object::Block(_) | Object::ModBlock(_))))),
        // `DyeColor`, a constant per colour; `TreeMap`s of the `EnumMap`s compare them.
        ("DyeColor", field) if field.starts_with("static.") => {
            let ordinal = DYE_COLORS.iter().position(|name| name.eq_ignore_ascii_case(&field[7..]))?;
            Some(dye(u8::try_from(ordinal).ok()?))
        }
        ("DyeColor", "valueOf") => {
            let Some(name) = pumpkin_hybrid_compat::aot::general_runtime::read_string(arguments[0]) else {
                return Some(None);
            };
            let Some(ordinal) = DYE_COLORS.iter().position(|other| other.eq_ignore_ascii_case(&name)) else {
                return Some(None);
            };
            Some(dye(u8::try_from(ordinal).ok()?))
        }
        ("DyeColor", "values") => {
            Some(pumpkin_hybrid_compat::aot::general_runtime::object_array(&(0..16).map(dye).collect::<Vec<_>>()))
        }
        ("StringRepresentable" | "Enum", "instanceof") => {
            Some(i64::from(matches!(this, Some(Object::DyeColor(_) | Object::Direction(_) | Object::Axis(_)))))
        }
        ("Enum", "ordinal") if matches!(this, Some(Object::Direction(_))) => {
            let Some(Object::Direction(side)) = this else { return Some(None) };
            Some(i64::from(side as u8))
        }
        ("DyeColor", "instanceof") => Some(i64::from(matches!(this, Some(Object::DyeColor(_))))),
        (_, "getName" | "getSerializedName" | "name" | "toString" | "ordinal" | "getId" | "compareTo")
            if matches!(this, Some(Object::DyeColor(_))) =>
        {
            let Some(Object::DyeColor(ordinal)) = this else { return Some(None) };
            match name {
                "ordinal" | "getId" => Some(i64::from(ordinal)),
                "compareTo" => match argument(arguments[0]) {
                    Some(Object::DyeColor(other)) => Some(i64::from(ordinal) - i64::from(other)),
                    _ => return Some(None),
                },
                "name" => Some(super::string_of(&DYE_COLORS[usize::from(ordinal)].to_ascii_uppercase())),
                _ => Some(super::string_of(DYE_COLORS[usize::from(ordinal)])),
            }
        }
        // A mod's block, which the server makes for its compiled constructor
        // (`mixins::hosted_constructors`), and vanilla's `Block` constructor.
        (_, "pumpkin$new") if descriptor.starts_with("()Lnet/minecraft/world/level/block/") && !descriptor.contains("/entity/") => {
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.push(ModBlock { class: full.to_owned(), ..ModBlock::default() });
            Some(add(Object::ModBlock(blocks.len() - 1)))
        }
        // The vanilla superclass's constructor of a mod's block, with its properties wherever
        // they are among the arguments (a sign's wood type comes first).
        (_, "pumpkin$super") if property_argument(descriptor).is_some() => {
            let Some(Object::ModBlock(index)) = this else { return Some(None) };
            let at = property_argument(descriptor)?;
            construct_block(index, properties(argument(*arguments.get(at)?))?)
        }
        // The fields of a mod's block class.
        // `stateDefinition` of a mod's block: its builder stands for the finished definition,
        // whose `any()` is each property's first value.
        (_, "get.stateDefinition" | "getStateDefinition") if matches!(this, Some(Object::ModBlock(_))) => {
            let Some(Object::ModBlock(index)) = this else { return Some(None) };
            Some(add(Object::StateBuilder(index)))
        }
        (_, field) if field.starts_with("get.") && matches!(this, Some(Object::ModBlock(_))) => {
            let Some(Object::ModBlock(index)) = this else { return Some(None) };
            let blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            Some(blocks.get(index)?.fields.get(&field[4..]).copied().unwrap_or(0))
        }
        (_, field) if field.starts_with("set.") && matches!(this, Some(Object::ModBlock(_))) => {
            let Some(Object::ModBlock(index)) = this else { return Some(None) };
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.get_mut(index)?.fields.insert(field[4..].to_owned(), arguments[0]);
            Some(0)
        }
        // Its states, before it is registered.
        ("BooleanProperty", "create") => Some(property(&read_string(arguments[0])?, &["true", "false"])),
        ("EnumProperty", "create") if descriptor.starts_with("(Ljava/lang/String;Ljava/lang/Class;)") => {
            Some(enum_property(&read_string(arguments[0])?, arguments[1])?)
        }
        ("Shapes", "empty") => Some(add(Object::Shape(Vec::new()))),
        // `Shapes.or(a, b)` and `Shapes.or(a, others...)`: all the shapes' boxes.
        ("Shapes", "or") if descriptor.starts_with("(Lnet/minecraft/world/phys/shapes/VoxelShape;") => {
            let boxes = |word: i64| match argument(word)? {
                Object::Shape(boxes) => Some(boxes),
                Object::FullShape => Some(vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]),
                _ => None,
            };
            let rest = if descriptor.contains(";[L") {
                pumpkin_hybrid_compat::aot::general_runtime::read_array(arguments[1])?
            } else {
                vec![arguments[1]]
            };
            let mut all = Vec::new();
            for word in std::iter::once(arguments[0]).chain(rest) {
                let Some(more) = boxes(word) else { return Some(None) };
                all.extend(more);
            }
            Some(add(Object::Shape(all)))
        }
        // `DirectionProperty.create(name)`: every direction, in `Direction`'s order.
        ("DirectionProperty", "create") if descriptor == "(Ljava/lang/String;)Lnet/minecraft/world/level/block/state/properties/DirectionProperty;" => {
            Some(property(&read_string(arguments[0])?, &["down", "up", "north", "south", "west", "east"]))
        }
        // `Shapes.box(x1, y1, z1, x2, y2, z2)` and `Shapes.create(...)`, in blocks.
        ("Shapes", "box" | "create") if descriptor.starts_with("(DDDDDD)") => {
            let at = |index: usize| f64::from_bits(arguments[index] as u64);
            Some(add(Object::Shape(vec![[at(0), at(1), at(2), at(3), at(4), at(5)]])))
        }
        // `Block.box(x1, y1, z1, x2, y2, z2)` in sixteenths of a block.
        (owner, "box") if owner.ends_with("Block") && descriptor.starts_with("(DDDDDD)") => {
            let at = |index: usize| f64::from_bits(arguments[index] as u64) / 16.0;
            Some(add(Object::Shape(vec![[at(0), at(1), at(2), at(3), at(4), at(5)]])))
        }
        ("IntegerProperty", "create") => {
            let (min, max) = (arguments[1] as i32, arguments[2] as i32);
            let values: Vec<String> = (min..=max).map(|value| value.to_string()).collect();
            Some(property(&read_string(arguments[0])?, &values.iter().map(String::as_str).collect::<Vec<_>>()))
        }
        // The facings, in vanilla's order: all six (a dispenser's), or the horizontal four (a
        // furnace's).
        ("DirectionalBlock" | "DispenserBlock" | "BlockStateProperties", "static.FACING") => Some(vanilla_property("minecraft:dispenser", "facing")?),
        ("HorizontalDirectionalBlock", "static.FACING") | ("BlockStateProperties", "static.HORIZONTAL_FACING") => {
            Some(vanilla_property("minecraft:furnace", "facing")?)
        }
        // `HALF` of a two-block plant or a door is upper or lower (`DOUBLE_BLOCK_HALF`).
        (_, "static.HALF")
            if is_a(full, "net/minecraft/world/level/block/DoublePlantBlock") || is_a(full, "net/minecraft/world/level/block/DoorBlock") =>
        {
            Some(vanilla_property("minecraft:tall_grass", "half")?)
        }
        // A block class's own property (`CropBlock.AGE`), as a vanilla block of that class.
        (owner, field) if class_property(owner, field).is_some() => {
            let (block, key) = class_property(owner, field)?;
            Some(vanilla_property(block, key)?)
        }
        // An enum property of vanilla's (`FACE`, `HALF`…), as a vanilla block that has it.
        (owner, field)
            if (owner == "BlockStateProperties" || owner.ends_with("Block"))
                && field.strip_prefix("static.").and_then(vanilla_enum_property).is_some() =>
        {
            let (block, key) = vanilla_enum_property(&field[7..])?;
            Some(vanilla_property(block, key)?)
        }
        // `FACING` through a subclass (`FaceAttachedHorizontalDirectionalBlock`): its
        // superclass's, from the server's hierarchy.
        (_, "static.FACING") if is_a(full, "net/minecraft/world/level/block/HorizontalDirectionalBlock") => {
            Some(vanilla_property("minecraft:furnace", "facing")?)
        }
        (_, "static.FACING") if is_a(full, "net/minecraft/world/level/block/DirectionalBlock") => {
            Some(vanilla_property("minecraft:dispenser", "facing")?)
        }
        // `defaultDestroyTime()` and `getExplosionResistance()`: what the block was made with.
        (_, "defaultDestroyTime" | "getExplosionResistance") if descriptor == "()F" => {
            let hardness = name == "defaultDestroyTime";
            let value = match this {
                Some(Object::ModBlock(index)) => {
                    let blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
                    let properties = &blocks.get(index)?.properties;
                    if hardness { properties.hardness } else { properties.blast_resistance }
                }
                Some(Object::Block(block)) => if hardness { block.hardness } else { block.blast_resistance },
                _ => return Some(None),
            };
            Some(i64::from(value.to_bits()))
        }
        // `forAllBoxes(consumer)`: the module's lambda, with each box's corners.
        ("VoxelShape", "forAllBoxes") => {
            let boxes = match this {
                Some(Object::Shape(boxes)) => boxes,
                Some(Object::FullShape) => vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]],
                _ => return Some(None),
            };
            let module = super::MODULE.get()?;
            let ((class, method, signature), captured) = module.lambda_call(arguments[0])?;
            for one in boxes {
                let mut words = captured.clone();
                words.extend(one.map(|value| value.to_bits() as i64));
                if !matches!(module.call(&class, &method, &signature, &words), Ok((0, _))) {
                    return Some(None);
                }
            }
            Some(0)
        }
        ("VoxelShape", "instanceof") => Some(matches!(this, Some(Object::Shape(_) | Object::FullShape)).into()),
        ("MapColor", "get.id") => match this {
            Some(Object::MapColor(id)) => Some(i64::from(id)),
            _ => return Some(None),
        },
        ("RotatedPillarBlock" | "BlockStateProperties", "static.AXIS") => Some(property("axis", &["x", "y", "z"])),
        // `BlockStateProperties.AGE_2`, or the same constant through a block class that
        // re-exports it (`LeavesBlock.WATERLOGGED`).
        (owner, field)
            if (owner == "BlockStateProperties" || owner.ends_with("Block"))
                && descriptor.ends_with("Property;")
                && field.strip_prefix("static.").and_then(block_state_property).is_some() =>
        {
            let (name, values) = block_state_property(&field[7..])?;
            Some(property(&name, &values.iter().map(String::as_str).collect::<Vec<_>>()))
        }
        // Vanilla's dispenser behaviours by item, which a mod adds to.
        // shortcut: seen empty; `dispensers` keeps what `registerBehavior` adds.
        ("DispenserBlock", "static.DISPENSER_REGISTRY") => {
            Some(constant(Object::DispenserBehaviors, |known| matches!(known, Object::DispenserBehaviors)))
        }
        ("Map", "put" | "get" | "remove" | "putIfAbsent") if matches!(this, Some(Object::DispenserBehaviors)) => Some(0),
        ("Map", "containsKey") if matches!(this, Some(Object::DispenserBehaviors)) => Some(0),
        ("DispenserBlock", "registerProjectileBehavior") => Some(0),
        // `((FireBlock) Blocks.FIRE).setFlammable(block, burn, spread)`.
        ("FireBlock", "setFlammable") => {
            // shortcut: a vanilla block keeps its own chances; change them when a mod does.
            if let Some(Object::ModBlock(index)) = argument(arguments[0]) {
                let (Ok(spread), Ok(burn)) = (u8::try_from(arguments[1]), u8::try_from(arguments[2])) else { return Some(None) };
                FLAMMABLE.lock().unwrap_or_else(PoisonError::into_inner).push((index, spread, burn));
            }
            Some(0)
        }
        // Fabric's composting chances.
        ("CompostingChanceRegistry", "static.INSTANCE") => Some(constant(Object::Inert, |known| matches!(known, Object::Inert))),
        ("CompostingChanceRegistry", "add") if matches!(this, Some(Object::Inert)) => {
            // shortcut: an item, not a tag of them; add its items when a mod gives one.
            let Some(chance) = pumpkin_hybrid_compat::aot::general_runtime::read_float(arguments[1]) else { return Some(None) };
            pumpkin_hybrid_compat::aot::general_runtime::retain_word(arguments[0]);
            COMPOSTABLE.lock().unwrap_or_else(PoisonError::into_inner).push((arguments[0], chance));
            Some(0)
        }
        // Fabric's axe stripping table: kept for the axe.
        // shortcut: recorded only; Pumpkin's axe strips vanilla logs. Upgrade when a mod's log
        // must strip in play.
        // A Fabric initializer's `Registry.register(BuiltInRegistries.BLOCK, key, block)`:
        // Pumpkin registers the block, with the states and properties it was made with.
        ("Registry", "register")
            if arguments.len() == 3 && matches!(first(), Some(Object::BuiltInRegistry("minecraft:block"))) =>
        {
            let (Some(Object::Identifier(id)), Some(Object::ModBlock(index))) = (argument(arguments[1]), argument(arguments[2])) else {
                return Some(None);
            };
            let module = super::MODULE.get()?;
            let block = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.clone();
            let states: usize = block.state.iter().map(|(_, values)| values.len()).product();
            static TOTAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let total = TOTAL.fetch_add(states, std::sync::atomic::Ordering::Relaxed) + states;
            if states > 256 || total % 1000 < states {
                warn(&format!("bloque {id}: {states} estados, {total} en total ({:?})", block.state.iter().map(|(name, values)| (name, values.len())).collect::<Vec<_>>()));
            }
            let registered = match crate::fabric_content::register_block(&block.into_content(&id, module)) {
                Ok(registered) => registered,
                // shortcut: a block Pumpkin cannot register (its 16-bit state ids run out under
                // Cobblemon) stays the mod's object only, and its item is a plain item. Register
                // it once `BlockStateId` is wider.
                Err(error) => {
                    warn(&format!("{error}: queda solo en el mod"));
                    return Some(Some(arguments[2]));
                }
            };
            BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index)?.registered = Some(registered);
            Some(arguments[2])
        }
        ("StrippableBlockRegistry", "register") => {
            let (Some(from), Some(to)) = (BlockRef::of(arguments[0]), BlockRef::of(arguments[1])) else { return Some(None) };
            STRIPPABLE.lock().unwrap_or_else(PoisonError::into_inner).push((from, to));
            Some(0)
        }
        // Which property class a mod's property is, from its values.
        (class @ ("Property" | "BooleanProperty" | "IntegerProperty" | "EnumProperty" | "DirectionProperty"), "instanceof")
            if matches!(this, Some(Object::ModProperty(..))) =>
        {
            let Some(Object::ModProperty(_, values, _)) = this else { return Some(None) };
            let boolean = values == ["true", "false"];
            let integer = values.iter().all(|value| value.parse::<i32>().is_ok());
            Some(match class {
                "Property" => 1,
                "BooleanProperty" => boolean.into(),
                "IntegerProperty" => integer.into(),
                _ => (!boolean && !integer).into(),
            })
        }
        // Vanilla's `createBlockStateDefinition` of the class a mod's block extends: that
        // class's properties, with their vanilla defaults.
        (vanilla, "super.createBlockStateDefinition")
            if matches!(this, Some(Object::ModBlock(_))) && SUPER_STATES.iter().any(|(class, _)| *class == vanilla) =>
        {
            let Some(Object::ModBlock(index)) = this else { return Some(None) };
            let Some(model) = SUPER_STATES.iter().find(|(class, _)| *class == vanilla)?.1 else { return Some(Some(0)) };
            let (state, default_state) = vanilla_states(Block::from_name(model)?);
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            let block = blocks.get_mut(index)?;
            for (name, values) in state {
                if !block.state.iter().any(|(other, _)| *other == name) {
                    block.state.push((name, values));
                }
            }
            for (name, value) in default_state {
                if !block.default_state.iter().any(|(other, _)| *other == name) {
                    block.default_state.push((name, value));
                }
            }
            Some(0)
        }
        ("StateDefinition$Builder", "add") => {
            let Some(Object::StateBuilder(index)) = this else { return Some(None) };
            let added: Vec<(String, Vec<String>)> = pumpkin_hybrid_compat::aot::general_runtime::read_array(arguments[0])?
                .into_iter()
                .map(|word| match argument(word)? {
                    Object::ModProperty(name, values, _) => Some((name, values)),
                    _ => None,
                })
                .collect::<Option<_>>()?;
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            // A property once: Java's builder refuses a second of the same name, and a block
            // whose definition runs again (its superclass's first) adds it again.
            let state = &mut blocks.get_mut(index)?.state;
            for (name, values) in added {
                if !state.iter().any(|(other, _)| *other == name) {
                    state.push((name, values));
                }
            }
            Some(add(Object::StateBuilder(index)))
        }
        // `getPossibleStates()`: every combination, the last property (by name) varying
        // fastest, as vanilla numbers them.
        ("StateDefinition", "getPossibleStates") if matches!(this, Some(Object::StateBuilder(_))) => {
            let Some(Object::StateBuilder(index)) = this else { return Some(None) };
            let mut state = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.state.clone();
            // `StateDefinition` keeps its properties sorted by name.
            state.sort_by(|a, b| a.0.cmp(&b.0));
            let mut all: Vec<Vec<(String, String)>> = vec![Vec::new()];
            for (name, values) in &state {
                all = all
                    .into_iter()
                    .flat_map(|prefix| {
                        values.iter().map(move |value| {
                            let mut next = prefix.clone();
                            next.push((name.clone(), value.clone()));
                            next
                        })
                    })
                    .collect();
            }
            use pumpkin_hybrid_compat::aot::general_runtime::{array_list, list_push};
            let list = array_list()?;
            for values in all {
                list_push(list, add(Object::ModState(index, values)))?;
            }
            Some(list)
        }
        ("StateDefinition", "any") if matches!(this, Some(Object::StateBuilder(_))) => {
            let Some(Object::StateBuilder(index)) = this else { return Some(None) };
            let blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            let values = blocks.get(index)?.state.iter().map(|(name, values)| (name.clone(), values[0].clone())).collect();
            Some(add(Object::ModState(index, values)))
        }
        (_, "defaultBlockState") if matches!(this, Some(Object::ModBlock(_))) => {
            let Some(Object::ModBlock(index)) = this else { return Some(None) };
            let blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            let block = blocks.get(index)?;
            if let Some(registered) = block.registered
                && super::blocks::compiled()
            {
                let id = registered.default_state.id.as_raw();
                drop(blocks);
                return Some(Some(super::state(id)));
            }
            // `stateDefinition.any()` until a default is registered: each property's first value.
            let values = block
                .state
                .iter()
                .map(|(name, values)| {
                    let value = block.default_state.iter().find(|(other, _)| other == name).map(|(_, value)| value.clone());
                    (name.clone(), value.unwrap_or_else(|| values[0].clone()))
                })
                .collect();
            Some(add(Object::ModState(index, values)))
        }
        ("BlockState" | "StateHolder" | "BlockBehaviour$BlockStateBase", "instanceof") if matches!(this, Some(Object::ModState(..))) => Some(1),
        ("BlockState" | "StateHolder", "setValue") if matches!(this, Some(Object::ModState(..))) => {
            let Some(Object::ModState(index, mut values)) = this else { return Some(None) };
            let Some(Object::ModProperty(name, allowed, _)) = first() else { return Some(None) };
            let value = state_value(arguments[1])?;
            if !allowed.contains(&value) {
                return Some(None);
            }
            let slot = values.iter_mut().find(|(other, _)| *other == name)?;
            slot.1 = value;
            Some(add(Object::ModState(index, values)))
        }
        (_, "registerDefaultState") if matches!(this, Some(Object::ModBlock(_))) => {
            let (Some(Object::ModBlock(index)), Some(Object::ModState(_, values))) = (this, first()) else {
                return Some(None);
            };
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.get_mut(index)?.default_state = values;
            Some(0)
        }
        // `MapColor.WOOD` and the like, and `SoundType.WOOD`.
        // `MapColor.MATERIAL_COLORS`: each colour at its id, `null` past the last.
        ("MapColor", "static.MATERIAL_COLORS") => {
            let colors: Vec<i64> = (0..64u8)
                .map(|id| {
                    if usize::from(id) < MAP_COLORS.len() {
                        constant(Object::MapColor(id), move |known| matches!(known, Object::MapColor(other) if *other == id))
                    } else {
                        0
                    }
                })
                .collect();
            Some(pumpkin_hybrid_compat::aot::general_runtime::object_array(&colors))
        }
        ("MapColor", field) if field.starts_with("static.") => {
            let id = u8::try_from(MAP_COLORS.iter().position(|color| *color == &field[7..])?).ok()?;
            Some(constant(Object::MapColor(id), |known| matches!(known, Object::MapColor(other) if *other == id)))
        }
        ("SoundType", field) if field.starts_with("static.") => {
            let name = pumpkin_data::block_properties::SOUND_TYPES
                .iter()
                .find(|sound| sound.name.eq_ignore_ascii_case(&field[7..]))?
                .name;
            Some(constant(Object::SoundType(name), |known| matches!(known, Object::SoundType(other) if *other == name)))
        }
        // `Blocks.WOOL` and the other colour collections, and their colour: the block of that
        // colour, as `white_wool`.
        ("Blocks", field) if field.starts_with("static.") && Block::from_name(&format!("minecraft:white_{}", field[7..].to_ascii_lowercase())).is_some() => {
            Some(add(Object::ColorCollection(field[7..].to_ascii_lowercase())))
        }
        ("ColorCollection", colour) if matches!(this, Some(Object::ColorCollection(_))) => {
            let Some(Object::ColorCollection(kind)) = this else { return Some(None) };
            let colour: String = colour.chars().map(|c| if c.is_ascii_uppercase() { format!("_{}", c.to_ascii_lowercase()) } else { c.to_string() }).collect();
            Some(super::block(Block::from_name(&format!("minecraft:{colour}_{kind}"))?))
        }
        // A vanilla block's constructor with its properties among other arguments (a fence
        // gate's wood type, a door's block set type, a stair's base state, a block's experience):
        // the block of that class with those properties.
        // shortcut: the other arguments are not read (the experience an ore drops, the state a
        // stair copies); serve each when a mod's block needs it.
        (_, "<init>")
            if full.starts_with("net/minecraft/world/level/block/")
                && property_argument(descriptor).is_some_and(|at| at > 0) =>
        {
            let at = property_argument(descriptor)?;
            let properties = properties(argument(*arguments.get(at)?))?;
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.push(made_block(full.to_owned(), properties));
            Some(add(Object::ModBlock(blocks.len() - 1)))
        }
        ("ConstantInt", "of") => Some(add(Object::Inert)),
        ("UniformInt", "of") | ("TimeUtil", "rangeOfSeconds") => {
            let ticks = if name == "of" { 1 } else { 20 };
            let (min, max) = (arguments[0] as i32 * ticks, arguments[1] as i32 * ticks);
            Some(super::constant(
                Object::UniformInt(min, max),
                |known| matches!(known, Object::UniformInt(from, to) if (*from, *to) == (min, max)),
            ))
        }
        ("UniformInt" | "IntProvider", _) if matches!(this, Some(Object::UniformInt(..))) => {
            let Some(Object::UniformInt(min, max)) = this else { return None };
            match name {
                "getMinValue" => Some(min.into()),
                "getMaxValue" => Some(max.into()),
                "sample" => {
                    let (random, bounds) = (argument(arguments[0]), [min.into(), max.into()]);
                    let method = "nextIntBetweenInclusive";
                    super::items::serve(
                        ("net/minecraft/util/RandomSource", "RandomSource", method, "(II)I"),
                        random.clone(),
                        &bounds,
                    )
                    .or_else(|| super::end_city::serve("RandomSource", method, random, &bounds))
                    .flatten()
                }
                "instanceof" => Some(1),
                _ => None,
            }
        }
        // A block's map colour: its properties', as `Block.defaultMapColor` gives it.
        ("Block" | "BlockBehaviour", "defaultMapColor") => {
            let id = match this {
                Some(Object::ModBlock(index)) => BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.properties.map_color,
                Some(Object::Block(block)) => block.map_color,
                _ => return Some(None),
            };
            Some(constant(Object::MapColor(id), |known| matches!(known, Object::MapColor(other) if *other == id)))
        }
        // `Blocks`' private factories a mod calls through an `@Invoker` (Cobblemon's logs,
        // leaves, buttons and flower pots): a block of the class each makes, with vanilla's
        // default properties.
        // shortcut: the factories' own properties (a log's colours, a button's sound) are not
        // read from their arguments; give each its vanilla properties when a mod's block needs them.
        ("Blocks", "log" | "leaves" | "woodenButton" | "stoneButton" | "flowerPot") => {
            let class = match name {
                "log" => "RotatedPillarBlock",
                "leaves" => "LeavesBlock",
                "flowerPot" => "FlowerPotBlock",
                _ => "ButtonBlock",
            };
            let made = made_block(format!("net/minecraft/world/level/block/{class}"), Properties::default());
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.push(made);
            Some(add(Object::ModBlock(blocks.len() - 1)))
        }
        // `new Block(properties)`, or a class of the mod whose constructor is `super(...)`.
        (_, "<init>") if descriptor.starts_with("(Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)") =>
        {
            let properties = properties(first())?;
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.push(made_block(full.to_owned(), properties));
            Some(add(Object::ModBlock(blocks.len() - 1)))
        }
        _ => return None,
    };
    Some(answer)
}

/// FML's `RegisterEvent`: the entries of the registers the mods handed their bus, blocks first
/// and then items, made in the permanent arena and registered as the JAR's content.
pub(super) fn register_all(module: &GeneralModule, jar: &PathBuf) -> Result<(), String> {
    let pending: Vec<(usize, usize, &'static str, String, String)> = REGISTERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .enumerate()
        .filter(|(_, register)| register.active)
        .flat_map(|(index, register)| {
            register.entries.iter().enumerate().map(move |(entry, made)| {
                (index, entry, register.registry, register.modid.clone(), made.name.clone())
            })
        })
        .collect();
    // Blocks, then items, each registered before the next registry's suppliers run: an item's
    // supplier reads its block's holder, as FML's registration order allows.
    for registry in ["minecraft:block", "minecraft:item"] {
        let mut content = FabricContent::default();
        for (register, entry, _, modid, name) in pending.iter().filter(|pending| pending.2 == registry) {
            let factory = {
                let all = REGISTERS.lock().unwrap_or_else(PoisonError::into_inner);
                match &all[*register].entries[*entry].factory {
                    Factory::Block { function, properties } => Factory::Block { function: *function, properties: *properties },
                    Factory::BlockItem { block } => Factory::BlockItem { block: *block },
                    Factory::Supplier(supplier) => Factory::Supplier(*supplier),
                }
            };
            let key = format!("{modid}:{name}");
            match factory {
                Factory::Block { function, properties } => {
                    let block = make_block(module, function, properties).ok_or_else(|| format!("{key}: el bloque no se pudo crear"))?;
                    content.blocks.push(block.into_content(&key, module));
                }
                Factory::BlockItem { block } => {
                    let block_key = {
                        let all = REGISTERS.lock().unwrap_or_else(PoisonError::into_inner);
                        let register = &all[block.0];
                        format!("{}:{}", register.modid, register.entries[block.1].name)
                    };
                    // NeoForge's `registerSimpleBlockItem` names the item after its block.
                    content.items.push(ContentItem {
                        key,
                        block: Some(block_key),
                        max_stack_size: 64,
                        block_name: true,
                    });
                }
                // A block register's `register(name, supplier)`: the supplier makes the block.
                Factory::Supplier(supplier) if registry == "minecraft:block" => {
                    let block = make_supplied(module, supplier).ok_or_else(|| format!("{key}: el bloque no se pudo crear"))?;
                    content.blocks.push(block.into_content(&key, module));
                }
                // An item register's: a `BlockItem` (its name is the item's own key, as
                // `Item.Properties.setId` gives it) or an item of the mod's class.
                Factory::Supplier(supplier) => {
                    // The object, read while the call's handles live.
                    let made = module
                        .in_permanent_arena(|| {
                            super::together(|| match module.run_lambda(supplier, &[])? {
                                Ok((0, word)) => argument(word),
                                _ => None,
                            })
                        })
                        .ok()
                        .flatten();
                    match made {
                        Some(Object::ModBlockItem(block, stack)) => content.items.push(ContentItem {
                            key,
                            block: Some(block),
                            max_stack_size: stack,
                            block_name: false,
                        }),
                        Some(Object::ModItem(index)) => content.items.push(ContentItem {
                            key,
                            block: None,
                            max_stack_size: super::items::mod_item_stack(index).unwrap_or(64),
                            block_name: false,
                        }),
                        _ => return Err(format!("{key}: el objeto no se pudo crear")),
                    }
                }
            }
        }
        if !content.blocks.is_empty() || !content.items.is_empty() {
            crate::fabric_content::register(&[(jar.clone(), content)]).map_err(|error| error.to_string())?;
        }
        // The holders give what Pumpkin registered.
        let mut all = REGISTERS.lock().unwrap_or_else(PoisonError::into_inner);
        for register in all.iter_mut().filter(|register| register.registry == "minecraft:block") {
            for entry in &mut register.entries {
                entry.made = Block::from_name(&format!("{}:{}", register.modid, entry.name)).map(Made::Block);
            }
        }
    }
    // Then the block entity types, whose suppliers name the registered blocks.
    for (register, entry, registry, modid, name) in &pending {
        if *registry != "minecraft:block_entity_type" {
            continue;
        }
        let key = format!("{modid}:{name}");
        let supplier = match REGISTERS.lock().unwrap_or_else(PoisonError::into_inner)[*register].entries[*entry].factory {
            Factory::Supplier(supplier) => supplier,
            _ => continue,
        };
        let made = module
            .in_permanent_arena(|| {
                super::together(|| match module.run_lambda(supplier, &[])? {
                    Ok((0, made)) => match argument(made)? {
                        Object::ModBlockEntityType(index) => Some(index),
                        _ => None,
                    },
                    other => {
                        warn(&format!("{key}: el tipo de entidad de bloque falló: {:?}", other.map(|(status, _)| status)));
                        None
                    }
                })
            })
            .ok()
            .flatten()
            .ok_or_else(|| format!("{key}: el tipo de entidad de bloque no se pudo crear"))?;
        super::block_entities::register_type(made, &key).ok_or_else(|| format!("{key}: tipo sin registrar"))?;
        REGISTERS.lock().unwrap_or_else(PoisonError::into_inner)[*register].entries[*entry].made = Some(Made::BlockEntityType(made));
    }
    Ok(())
}

/// The block a supplier makes, in the permanent arena.
fn make_supplied(module: &GeneralModule, supplier: i64) -> Option<ModBlock> {
    module
        .in_permanent_arena(|| {
            super::together(|| match module.run_lambda(supplier, &[])? {
                Ok((0, made)) => mod_block(made),
                other => {
                    warn(&format!("DeferredRegister: el bloque falló: {:?}", other.map(|(status, _)| status)));
                    None
                }
            })
        })
        .ok()
        .flatten()
        .map(with_light(module))
}

/// The registered copy of a `ModBlock` the module made.
fn mod_block(word: i64) -> Option<ModBlock> {
    match argument(word)? {
        Object::ModBlock(index) => {
            let blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            let block = blocks.get(index)?;
            Some(block.clone())
        }
        _ => None,
    }
}

/// The light of the default state, which the mod's function gives.
fn with_light(module: &GeneralModule) -> impl Fn(ModBlock) -> ModBlock + '_ {
    move |mut made| {
        if let Some(function) = made.properties.luminance {
            let light = module
                .in_permanent_arena(|| super::together(|| module.run_lambda(function, &[0])))
                .ok()
                .flatten()
                .and_then(Result::ok)
                .filter(|(status, _)| *status == 0)
                .map_or(0, |(_, light)| light);
            made.properties.luminance = Some(light.clamp(0, 15));
        }
        made
    }
}

/// The block an entry's function makes of its properties, in the permanent arena.
fn make_block(module: &GeneralModule, function: i64, properties: Option<i64>) -> Option<ModBlock> {
    let made = module
        .in_permanent_arena(|| {
            super::together(|| {
                // The properties: a supplier's, the given object, or `Properties.of()`.
                let properties = match properties {
                    Some(word) if matches!(argument(word), Some(Object::BlockProperties(_))) => word,
                    Some(word) => match module.run_lambda(word, &[])? {
                        Ok((0, made)) => made,
                        other => {
                            warn(&format!("DeferredRegister: las propiedades fallaron: {:?}", other.map(|(status, _)| status)));
                            return None;
                        }
                    },
                    None => new_properties(Properties::default()),
                };
                let block = if function == 0 {
                    let properties = self::properties(argument(properties))?;
                    let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
                    blocks.push(ModBlock { properties, class: "net/minecraft/world/level/block/Block".into(), ..ModBlock::default() });
                    add(Object::ModBlock(blocks.len() - 1))
                } else {
                    match module.run_lambda(function, &[properties])? {
                        Ok((0, made)) => made,
                        other => {
                            warn(&format!("DeferredRegister: el bloque falló: {:?}", other.map(|(status, _)| status)));
                            return None;
                        }
                    }
                };
                mod_block(block)
            })
        })
        .ok()
        .flatten()?;
    Some(with_light(module)(made))
}

impl ModBlock {
    fn into_content(self, key: &str, _module: &GeneralModule) -> ContentBlock {
        let properties = self.properties;
        ContentBlock {
            key: key.to_owned(),
            hardness: properties.hardness,
            blast_resistance: properties.blast_resistance,
            requires_correct_tool: properties.requires_correct_tool,
            sound_type: properties.sound_type,
            map_color: properties.map_color,
            instrument: properties.instrument,
            random_ticks: properties.random_ticks,
            can_occlude: properties.can_occlude,
            has_collision: properties.has_collision,
            replaceable: properties.replaceable,
            experience: None,
            // shortcut: a mod's own block class runs as vanilla's `Block`; compile its methods
            // as Fabric's blocks do when a NeoForge mod needs one.
            class: None,
            speed_factor: properties.speed_factor,
            jump_factor: properties.jump_factor,
            luminance: u8::try_from(properties.luminance.unwrap_or(0)).unwrap_or(0),
            properties: self.state,
            default_state: self.default_state,
        }
    }
}
