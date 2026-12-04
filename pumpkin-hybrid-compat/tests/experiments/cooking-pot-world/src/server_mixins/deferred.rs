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

fn dye(ordinal: u8) -> i64 {
    constant(Object::DyeColor(ordinal), |known| matches!(known, Object::DyeColor(other) if *other == ordinal))
}

/// Vanilla block classes a mod may make, and the vanilla block whose states they take.
// shortcut: the states only; the block's behaviour (a trapdoor opening) is a plain block's.
const VANILLA_KINDS: [(&str, &str); 1] = [("TrapDoorBlock", "minecraft:oak_trapdoor")];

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
    random_ticks: bool,
    speed_factor: f32,
    jump_factor: f32,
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
            random_ticks: false,
            speed_factor: 1.0,
            jump_factor: 1.0,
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
            random_ticks: false,
            speed_factor: block.velocity_multiplier,
            jump_factor: block.jump_velocity_multiplier,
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
}

const BUILDER_DESCRIPTOR: &str = "(Lnet/minecraft/world/level/block/state/StateDefinition$Builder;)V";

/// A `BooleanProperty` or `EnumProperty` as the module holds it.
fn property(name: &str, values: &[&str]) -> i64 {
    let values: Vec<String> = values.iter().map(|value| (*value).to_owned()).collect();
    let key = name.to_owned();
    constant(Object::ModProperty(key.clone(), values.clone()), move |known| {
        matches!(known, Object::ModProperty(other, same) if *other == key && *same == values)
    })
}

/// A state value as the module gives it to `setValue`: a direction or a boolean.
fn state_value(word: i64) -> Option<String> {
    use pumpkin_hybrid_compat::aot::general_runtime::boolean;
    if Some(word) == boolean(true) {
        return Some("true".into());
    }
    if Some(word) == boolean(false) {
        return Some("false".into());
    }
    match argument(word)? {
        Object::Direction(side) => Some(format!("{side:?}").to_ascii_lowercase()),
        _ => None,
    }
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
    // shortcut: the class itself, else the only class of the module that declares it; upgrade
    // to the class's superclass chain when a mod has two block classes that declare it.
    let declaring = exporters
        .iter()
        .find(|other| **other == class)
        .or_else(|| (exporters.len() == 1).then(|| &exporters[0]));
    if let Some(declaring) = declaring {
        let words = [add(Object::ModBlock(index)), add(Object::StateBuilder(index))];
        match module.call(declaring, "createBlockStateDefinition", BUILDER_DESCRIPTOR, &words) {
            Ok((0, _)) => {}
            other => {
                warn(&format!("{class}.createBlockStateDefinition falló: {:?}", other.map(|(status, _)| status)));
                return None;
            }
        }
    }
    Some(0)
}

static BLOCKS: Mutex<Vec<ModBlock>> = Mutex::new(Vec::new());

/// The position of a constructor's `BlockBehaviour.Properties` among its arguments.
fn property_argument(descriptor: &str) -> Option<usize> {
    const PROPERTIES: &str = "Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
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
        if &parameters[start..at] == PROPERTIES {
            return Some(index);
        }
        index += 1;
    }
    None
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
                Made::BlockEntityType(index) => Some(add(Object::ModBlockEntityType(index))),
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
        // A vanilla block class a mod makes, as `new TrapDoorBlock(type, properties)`: its states
        // are those of a vanilla block of that class.
        (vanilla, "<init>")
            if VANILLA_KINDS.iter().any(|(class, _)| *class == vanilla)
                && descriptor.contains("Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)") =>
        {
            let model = VANILLA_KINDS.iter().find(|(class, _)| *class == vanilla)?.1;
            let properties = arguments.iter().find_map(|&word| self::properties(argument(word)))?;
            let (state, default_state) = vanilla_states(Block::from_name(model)?);
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.push(ModBlock { properties, class: full.to_owned(), state, default_state, ..ModBlock::default() });
            Some(add(Object::ModBlock(blocks.len() - 1)))
        }
        ("BlockSetType", field) if field.starts_with("static.") => Some(constant(Object::Inert, |known| matches!(known, Object::Inert))),
        // `new BlockItem(block, properties)`, or a mod's subclass whose constructor is `super(...)`.
        (_, "<init>") if descriptor.starts_with("(Lnet/minecraft/world/level/block/Block;Lnet/minecraft/world/item/Item$Properties;)") => {
            let (Some(Object::Block(block)), Some(Object::ItemProperties(index))) = (first(), argument(arguments[1])) else {
                return Some(None);
            };
            let stack = super::items::properties_stack(index)?;
            Some(add(Object::ModBlockItem(block.name.to_owned(), stack)))
        }
        ("BlockItem" | "Item" | "ItemLike", "instanceof") if matches!(this, Some(Object::ModBlockItem(..))) => Some(1),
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
                // The key FML gives the block, and what only the client draws.
                ("setId" | "overrideLootTable" | "overrideDescription" | "noLootTable" | "pushReaction"
                | "isValidSpawn" | "isRedstoneConductor" | "isSuffocating" | "isViewBlocking"
                | "emissiveRendering" | "dynamicShape" | "forceSolidOn" | "forceSolidOff" | "noTerrainParticles"
                | "ignitedByLava" | "replaceable" | "noCollision" | "liquid" | "air"
                // Minecraft's own spelling, and what a note block plays and how a plant sits.
                | "noCollission" | "instrument" | "offsetType", _) => {}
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
        ("DyeColor", "values") => {
            Some(pumpkin_hybrid_compat::aot::general_runtime::object_array(&(0..16).map(dye).collect::<Vec<_>>()))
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
        ("HorizontalDirectionalBlock" | "BlockStateProperties", "static.FACING" | "static.HORIZONTAL_FACING") => {
            Some(property("facing", &["north", "south", "west", "east"]))
        }
        ("StateDefinition$Builder", "add") => {
            let Some(Object::StateBuilder(index)) = this else { return Some(None) };
            let added: Vec<(String, Vec<String>)> = pumpkin_hybrid_compat::aot::general_runtime::read_array(arguments[0])?
                .into_iter()
                .map(|word| match argument(word)? {
                    Object::ModProperty(name, values) => Some((name, values)),
                    _ => None,
                })
                .collect::<Option<_>>()?;
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.get_mut(index)?.state.extend(added);
            Some(add(Object::StateBuilder(index)))
        }
        (_, "defaultBlockState") if matches!(this, Some(Object::ModBlock(_))) => {
            let Some(Object::ModBlock(index)) = this else { return Some(None) };
            let blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            let block = blocks.get(index)?;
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
            let Some(Object::ModProperty(name, allowed)) = first() else { return Some(None) };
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
            blocks.push(ModBlock { properties, class: full.to_owned(), ..ModBlock::default() });
            Some(add(Object::ModBlock(blocks.len() - 1)))
        }
        ("UniformInt" | "ConstantInt", "of") => Some(add(Object::Inert)),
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
        // leaves, buttons and flower pots): a block of the class each returns, with vanilla's
        // default properties.
        // shortcut: the factories' own properties (a log's colours, a button's sound) are not
        // read from their arguments; give each its vanilla properties when a mod's block needs them.
        ("Blocks", "log" | "leaves" | "woodenButton" | "stoneButton" | "flowerPot") => {
            let class = descriptor.rsplit_once(")L").map(|(_, returned)| returned.trim_end_matches(';').to_owned())?;
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.push(ModBlock { class, ..ModBlock::default() });
            Some(add(Object::ModBlock(blocks.len() - 1)))
        }
        // `new Block(properties)`, or a class of the mod whose constructor is `super(...)`.
        (_, "<init>") if descriptor.starts_with("(Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)") =>
        {
            let properties = properties(first())?;
            let mut blocks = BLOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.push(ModBlock { properties, class: full.to_owned(), ..ModBlock::default() });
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
