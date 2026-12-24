//! Content registration of a Fabric initializer: the blocks, items and biome features its
//! `onInitialize` registers, evaluated over Mojang's builder and registry types.
//!
//! The evaluator runs the initializer and the static methods and `<clinit>` of the JAR's own
//! classes it reaches, with `BlockBehaviour.Properties`, `Item.Properties`, `Identifier`,
//! `ResourceKey`, the built-in registries, `Block`, `DropExperienceBlock`, `BlockItem` and the
//! value providers as values of their own. `Registry.register` and Fabric's
//! `BiomeModifications.addFeature` are its effects. Anything else, such as a block subclass of
//! the mod, whose behaviour is Java code, rejects the JAR with the class, method and offset.

use super::bytecode::{read_entry, unique_code_body};
use crate::Result;
use cafebabe::attributes::AttributeData;
use cafebabe::bytecode::Opcode;
use cafebabe::constant_pool::{
    BootstrapArgument, LiteralConstant, Loadable, MethodHandle, ReferenceKind,
};
use cafebabe::{ClassFile, MethodAccessFlags, ParseOptions};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};
use zip::ZipArchive;

/// A block as `BlockBehaviour.Properties` and its constructor describe it.
#[derive(Clone, Debug, PartialEq)]
pub struct ContentBlock {
    pub key: String,
    pub hardness: f32,
    pub blast_resistance: f32,
    pub requires_correct_tool: bool,
    /// Field name of the vanilla `SoundType`, such as `NETHERRACK`.
    pub sound_type: String,
    /// Vanilla `MapColor` id.
    pub map_color: u8,
    /// Field name of the `NoteBlockInstrument` a note block above plays, such as `BASEDRUM`.
    pub instrument: String,
    pub random_ticks: bool,
    /// Vanilla `canOcclude`, false after `noOcclusion()`.
    pub can_occlude: bool,
    /// False after `noCollision()`, whose block nothing bumps into.
    pub has_collision: bool,
    pub replaceable: bool,
    /// The experience a `DropExperienceBlock` drops, as an inclusive range.
    pub experience: Option<(i32, i32)>,
    /// The JAR's block class, whose `fallOn` and `useWithoutItem` the general frontend
    /// compiles, and the constant factors its `getSpeedFactor` and `getJumpFactor` return.
    pub class: Option<String>,
    pub speed_factor: f32,
    pub jump_factor: f32,
    /// The light every state emits, 0 to 15.
    pub luminance: u8,
    /// The block's state properties and their values in order (`true` and `false` for a
    /// boolean), and the values of its default state.
    pub properties: Vec<(String, Vec<String>)>,
    pub default_state: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentItem {
    pub key: String,
    /// The block a `BlockItem` places.
    pub block: Option<String>,
    pub max_stack_size: u8,
    /// `useBlockDescriptionPrefix`: the item's name is its block's, `block.<ns>.<path>`.
    pub block_name: bool,
}

/// A placed feature `BiomeModifications.addFeature` adds to the biomes of a dimension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BiomeFeature {
    /// `overworld`, `the_nether` or `the_end`, after `BiomeSelectors.foundIn*`.
    pub dimension: String,
    /// Field name of the `GenerationStep.Decoration`, such as `UNDERGROUND_ORES`.
    pub step: String,
    pub feature: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FabricContent {
    pub blocks: Vec<ContentBlock>,
    pub items: Vec<ContentItem>,
    pub features: Vec<BiomeFeature>,
}

impl FabricContent {
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty() && self.items.is_empty() && self.features.is_empty()
    }
}

const PROPERTIES: &str = "net/minecraft/world/level/block/state/BlockBehaviour$Properties";
const ITEM_PROPERTIES: &str = "net/minecraft/world/item/Item$Properties";
const BLOCK: &str = "net/minecraft/world/level/block/Block";
const XP_BLOCK: &str = "net/minecraft/world/level/block/DropExperienceBlock";
const SOUND_TYPE: &str = "net/minecraft/world/level/block/SoundType";
const MAP_COLOR: &str = "net/minecraft/world/level/material/MapColor";
const INSTRUMENT: &str = "net/minecraft/world/level/block/state/properties/NoteBlockInstrument";
const DECORATION: &str = "net/minecraft/world/level/levelgen/GenerationStep$Decoration";
const BLOCK_ITEM: &str = "net/minecraft/world/item/BlockItem";
const ITEM: &str = "net/minecraft/world/item/Item";
/// Steps the evaluator may take: registration code is straight-line.
const BUDGET: usize = 200_000;

/// `MapColor` ids by field, from `MapColor.<clinit>` of Minecraft 26.3.
pub const MAP_COLORS: [&str; 62] = [
    "NONE",
    "GRASS",
    "SAND",
    "WOOL",
    "FIRE",
    "ICE",
    "METAL",
    "PLANT",
    "SNOW",
    "CLAY",
    "DIRT",
    "STONE",
    "WATER",
    "WOOD",
    "QUARTZ",
    "COLOR_ORANGE",
    "COLOR_MAGENTA",
    "COLOR_LIGHT_BLUE",
    "COLOR_YELLOW",
    "COLOR_LIGHT_GREEN",
    "COLOR_PINK",
    "COLOR_GRAY",
    "COLOR_LIGHT_GRAY",
    "COLOR_CYAN",
    "COLOR_PURPLE",
    "COLOR_BLUE",
    "COLOR_BROWN",
    "COLOR_GREEN",
    "COLOR_RED",
    "COLOR_BLACK",
    "GOLD",
    "DIAMOND",
    "LAPIS",
    "EMERALD",
    "PODZOL",
    "NETHER",
    "TERRACOTTA_WHITE",
    "TERRACOTTA_ORANGE",
    "TERRACOTTA_MAGENTA",
    "TERRACOTTA_LIGHT_BLUE",
    "TERRACOTTA_YELLOW",
    "TERRACOTTA_LIGHT_GREEN",
    "TERRACOTTA_PINK",
    "TERRACOTTA_GRAY",
    "TERRACOTTA_LIGHT_GRAY",
    "TERRACOTTA_CYAN",
    "TERRACOTTA_PURPLE",
    "TERRACOTTA_BLUE",
    "TERRACOTTA_BROWN",
    "TERRACOTTA_GREEN",
    "TERRACOTTA_RED",
    "TERRACOTTA_BLACK",
    "CRIMSON_NYLIUM",
    "CRIMSON_STEM",
    "CRIMSON_HYPHAE",
    "WARPED_NYLIUM",
    "WARPED_STEM",
    "WARPED_HYPHAE",
    "WARPED_WART_BLOCK",
    "DEEPSLATE",
    "RAW_IRON",
    "GLOW_LICHEN",
];

#[derive(Clone, Debug)]
enum V {
    Null,
    Int(i32),
    Float(f32),
    Str(String),
    Id(String),
    /// A `ResourceKey`: its registry's path, then the id.
    Key(String, String),
    /// A built-in registry, by path (`block`, `item`).
    Registry(String),
    /// A key of `Registries`, by the path of the registry it names.
    RegistryKey(String),
    /// A constant of a Mojang class this evaluator only passes on, by class and field.
    Named(String, String),
    Selector(String),
    /// A heap object: properties, blocks, items and value providers.
    Object(usize),
    Lambda(Box<(MethodHandle<'static>, Vec<V>)>),
    /// Loggers, events and the initializer itself: no effect on the content.
    Ignored,
}

#[derive(Clone, Debug)]
enum Object {
    Uninitialized(String),
    Properties(ContentBlock, Option<String>),
    /// Stack size, `setId` key and `useBlockDescriptionPrefix`.
    ItemProperties(u8, Option<String>, bool),
    Provider(i32, i32),
    Block(ContentBlock),
    Item(ContentItem),
}

fn default_block() -> ContentBlock {
    ContentBlock {
        key: String::new(),
        hardness: 0.0,
        blast_resistance: 0.0,
        requires_correct_tool: false,
        sound_type: "STONE".into(),
        map_color: 0,
        instrument: "HARP".into(),
        random_ticks: false,
        can_occlude: true,
        has_collision: true,
        replaceable: false,
        experience: None,
        class: None,
        speed_factor: 1.0,
        jump_factor: 1.0,
        luminance: 0,
        properties: Vec::new(),
        default_state: Vec::new(),
    }
}

/// The overrides of a block class the server calls compiled: Minecraft 26.3's signatures.
const COMPILED_OVERRIDES: [(&str, &str); 2] = [
    (
        "fallOn",
        "(Lnet/minecraft/world/level/Level;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/entity/Entity;D)V",
    ),
    (
        "useWithoutItem",
        "(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/world/phys/BlockHitResult;)Lnet/minecraft/world/InteractionResult;",
    ),
];

struct Evaluator<'j, R> {
    jar: &'j mut ZipArchive<R>,
    classes: HashMap<String, std::rc::Rc<Vec<u8>>>,
    statics: HashMap<(String, String), V>,
    initialized: HashSet<String>,
    heap: Vec<Object>,
    content: FabricContent,
    steps: usize,
    /// The JAR's block classes and the speed and jump factors they return.
    block_classes: HashMap<String, (f32, f32)>,
}

/// The content the main initializers of a Fabric JAR register.
pub fn read_content(
    jar: &mut ZipArchive<impl Read + Seek>,
    metadata: &Value,
) -> Result<FabricContent> {
    let entrypoints = metadata["entrypoints"]
        .as_object()
        .ok_or("fabric.mod.json: faltan entrypoints")?;
    let mut evaluator = Evaluator {
        jar,
        classes: HashMap::new(),
        statics: HashMap::new(),
        initialized: HashSet::new(),
        heap: Vec::new(),
        content: FabricContent::default(),
        steps: 0,
        block_classes: HashMap::new(),
    };
    for (key, value) in entrypoints {
        if super::inert_fabric::server_ignores(key) {
            continue;
        }
        let main = value
            .as_array()
            .filter(|_| key == "main" || key == "server")
            .ok_or_else(|| format!("fabric.mod.json: entrypoint {key} fuera del contrato"))?;
        for initializer in main {
            let class = initializer
                .as_str()
                .ok_or("se requiere una clase inicializadora sin adaptador")?
                .replace('.', "/");
            evaluator.initializer(&class)?;
        }
    }
    Ok(evaluator.content)
}

fn signature(descriptor: &str) -> Option<(usize, bool)> {
    let (parameters, result) = descriptor.strip_prefix('(')?.split_once(')')?;
    let mut count = 0;
    let mut bytes = parameters.bytes();
    while let Some(mut byte) = bytes.next() {
        while byte == b'[' {
            byte = bytes.next()?;
        }
        if byte == b'L' {
            bytes.by_ref().find(|&b| b == b';')?;
        }
        count += 1;
    }
    Some((count, result != "V"))
}

fn valid_path(text: &str, namespace: bool) -> bool {
    !text.is_empty()
        && text.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'_' | b'-' | b'.')
                || (!namespace && byte == b'/')
        })
}

impl<R: Read + Seek> Evaluator<'_, R> {
    fn class(&mut self, name: &str) -> Result<std::rc::Rc<Vec<u8>>> {
        if let Some(bytes) = self.classes.get(name) {
            return Ok(bytes.clone());
        }
        let bytes = std::rc::Rc::new(read_entry(self.jar, &format!("{name}.class"), 1 << 20)?);
        self.classes.insert(name.to_owned(), bytes.clone());
        Ok(bytes)
    }

    /// A block class of the JAR: `Block`'s subclass whose constructor only passes its
    /// properties on, without fields, overriding what the server calls compiled and the factors
    /// as constants.
    fn block_class(&mut self, class: &str) -> Result<(f32, f32)> {
        if let Some(&factors) = self.block_classes.get(class) {
            return Ok(factors);
        }
        let bytes = self.class(class)?;
        let file = cafebabe::parse_class_with_options(&bytes, &ParseOptions::default())
            .map_err(|error| format!("{class}: {error}"))?;
        let fail = |what: &str| format!("{class}: {what} fuera del contrato de contenido");
        if file.super_class.as_deref() != Some(BLOCK)
            || !file.interfaces.is_empty()
            || !file.fields.is_empty()
        {
            return Err(fail("clase de bloque").into());
        }
        let mut factors = (1.0, 1.0);
        for method in &file.methods {
            let name = method.name.as_ref();
            let descriptor = method.descriptor.to_string();
            let code = unique_code_body(method)
                .ok()
                .and_then(|body| body.bytecode.as_ref())
                .map(|code| code.opcodes.as_slice())
                .ok_or_else(|| fail(name))?;
            match (name, descriptor.as_str()) {
                (
                    "<init>",
                    "(Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)V",
                ) => {
                    let [
                        (_, Opcode::Aload(0)),
                        (_, Opcode::Aload(1)),
                        (_, Opcode::Invokespecial(parent)),
                        (_, Opcode::Return),
                    ] = code
                    else {
                        return Err(fail("constructor").into());
                    };
                    if parent.class_name != BLOCK || parent.name_and_type.name != "<init>" {
                        return Err(fail("constructor").into());
                    }
                }
                ("getSpeedFactor" | "getJumpFactor", "()F") => {
                    let value = match code {
                        [
                            (
                                _,
                                Opcode::Ldc(Loadable::LiteralConstant(LiteralConstant::Float(
                                    value,
                                ))),
                            ),
                            (_, Opcode::Freturn),
                        ] => *value,
                        [(_, Opcode::Fconst0), (_, Opcode::Freturn)] => 0.0,
                        [(_, Opcode::Fconst1), (_, Opcode::Freturn)] => 1.0,
                        _ => return Err(fail(name).into()),
                    };
                    if name == "getSpeedFactor" {
                        factors.0 = value;
                    } else {
                        factors.1 = value;
                    }
                }
                _ if COMPILED_OVERRIDES.contains(&(name, descriptor.as_str())) => {}
                _ => return Err(fail(&format!("método {name}{descriptor}")).into()),
            }
        }
        self.block_classes.insert(class.to_owned(), factors);
        Ok(factors)
    }

    fn owns(&self, name: &str) -> bool {
        self.classes.contains_key(name)
            || self.jar.index_for_name(&format!("{name}.class")).is_some()
    }

    fn initializer(&mut self, class: &str) -> Result<()> {
        let bytes = self.class(class)?;
        let file = cafebabe::parse_class_with_options(&bytes, &ParseOptions::default())
            .map_err(|error| format!("{class}: {error}"))?;
        if !file
            .interfaces
            .iter()
            .any(|interface| &**interface == "net/fabricmc/api/ModInitializer")
            || file.super_class.as_deref() != Some("java/lang/Object")
        {
            return Err(format!("{class}: se requiere un ModInitializer sin superclase").into());
        }
        self.initialize(class)?;
        self.call(class, "onInitialize", "()V", vec![V::Ignored], false)?;
        Ok(())
    }

    fn initialize(&mut self, class: &str) -> Result<()> {
        if !self.initialized.insert(class.to_owned()) {
            return Ok(());
        }
        let bytes = self.class(class)?;
        let file = cafebabe::parse_class_with_options(&bytes, &ParseOptions::default())
            .map_err(|error| format!("{class}: {error}"))?;
        if let Some(parent) = file.super_class.as_deref()
            && parent != "java/lang/Object"
        {
            return Err(
                format!("{class}: superclase {parent} fuera del contrato de contenido").into(),
            );
        }
        if file.methods.iter().any(|method| method.name == "<clinit>") {
            self.call(class, "<clinit>", "()V", Vec::new(), true)?;
        }
        Ok(())
    }

    fn call(
        &mut self,
        class: &str,
        name: &str,
        descriptor: &str,
        arguments: Vec<V>,
        is_static: bool,
    ) -> Result<Option<V>> {
        let bytes = self.class(class)?;
        let file = cafebabe::parse_class_with_options(&bytes, &ParseOptions::default())
            .map_err(|error| format!("{class}: {error}"))?;
        let method = file
            .methods
            .iter()
            .find(|method| method.name == name && method.descriptor.to_string() == descriptor)
            .ok_or_else(|| format!("{class}.{name}{descriptor}: método ausente"))?;
        if method.access_flags.contains(MethodAccessFlags::STATIC) != is_static
            || method
                .access_flags
                .intersects(MethodAccessFlags::NATIVE | MethodAccessFlags::ABSTRACT)
        {
            return Err(format!("{class}.{name}: método fuera del contrato de contenido").into());
        }
        let body = unique_code_body(method)?;
        if !body.exception_table.is_empty() {
            return Err(
                format!("{class}.{name}: manejadores fuera del contrato de contenido").into(),
            );
        }
        let code = &body.bytecode.as_ref().ok_or("falta el bytecode")?.opcodes;
        let mut locals = vec![V::Null; usize::from(body.max_locals)];
        for (slot, argument) in arguments.into_iter().enumerate() {
            *locals.get_mut(slot).ok_or("argumentos de más")? = argument;
        }
        self.run(&file, name, code, locals)
            .map_err(|error| format!("{class}.{name}: {error}").into())
    }

    /// The heap index of the object `new` made for the constructor of `class`.
    fn uninitialized(&self, value: &V, class: &str) -> std::result::Result<usize, String> {
        match value {
            V::Object(index) if matches!(&self.heap[*index], Object::Uninitialized(made) if made == class) => {
                Ok(*index)
            }
            _ => Err(format!("constructor de {class} sobre otro objeto")),
        }
    }

    fn object(&self, value: &V) -> std::result::Result<&Object, String> {
        match value {
            V::Object(index) => Ok(&self.heap[*index]),
            other => Err(format!("se esperaba un objeto, no {other:?}")),
        }
    }

    #[expect(clippy::too_many_lines)]
    fn run(
        &mut self,
        file: &ClassFile<'_>,
        method: &str,
        code: &[(usize, Opcode<'_>)],
        mut locals: Vec<V>,
    ) -> std::result::Result<Option<V>, String> {
        let class = file.this_class.to_string();
        let mut stack: Vec<V> = Vec::new();
        let _ = method;
        let mut index = 0;
        loop {
            self.steps += 1;
            if self.steps > BUDGET {
                return Err("demasiados pasos".into());
            }
            let (offset, opcode) = code.get(index).ok_or("el método no termina")?;
            let mut next = index + 1;
            let at = |what: &str| format!("bytecode @{offset}: {what}");
            let jump = |delta: i32| -> std::result::Result<usize, String> {
                offset
                    .checked_add_signed(delta as isize)
                    .and_then(|target| code.binary_search_by_key(&target, |step| step.0).ok())
                    .ok_or_else(|| at("salto fuera del método"))
            };
            macro_rules! pop {
                () => {
                    stack.pop().ok_or_else(|| at("pila vacía"))?
                };
            }
            match opcode {
                Opcode::AconstNull => stack.push(V::Null),
                Opcode::IconstM1 => stack.push(V::Int(-1)),
                Opcode::Iconst0 => stack.push(V::Int(0)),
                Opcode::Iconst1 => stack.push(V::Int(1)),
                Opcode::Iconst2 => stack.push(V::Int(2)),
                Opcode::Iconst3 => stack.push(V::Int(3)),
                Opcode::Iconst4 => stack.push(V::Int(4)),
                Opcode::Iconst5 => stack.push(V::Int(5)),
                Opcode::Bipush(value) => stack.push(V::Int(i32::from(*value))),
                Opcode::Sipush(value) => stack.push(V::Int(i32::from(*value))),
                Opcode::Fconst0 => stack.push(V::Float(0.0)),
                Opcode::Fconst1 => stack.push(V::Float(1.0)),
                Opcode::Fconst2 => stack.push(V::Float(2.0)),
                Opcode::Ldc(loadable) | Opcode::LdcW(loadable) => stack.push(match loadable {
                    Loadable::LiteralConstant(LiteralConstant::Integer(value)) => V::Int(*value),
                    Loadable::LiteralConstant(LiteralConstant::Float(value)) => V::Float(*value),
                    Loadable::LiteralConstant(LiteralConstant::String(text)) => {
                        V::Str(text.to_string())
                    }
                    _ => return Err(at("constante fuera del contrato")),
                }),
                Opcode::Aload(slot) | Opcode::Iload(slot) | Opcode::Fload(slot) => stack.push(
                    locals
                        .get(usize::from(*slot))
                        .cloned()
                        .ok_or_else(|| at("local"))?,
                ),
                Opcode::Astore(slot) | Opcode::Istore(slot) | Opcode::Fstore(slot) => {
                    let value = pop!();
                    *locals
                        .get_mut(usize::from(*slot))
                        .ok_or_else(|| at("local"))? = value;
                }
                Opcode::Dup => {
                    let top = stack.last().cloned().ok_or_else(|| at("pila vacía"))?;
                    stack.push(top);
                }
                Opcode::Pop => {
                    pop!();
                }
                Opcode::Checkcast(_) => {}
                Opcode::Return => return Ok(None),
                Opcode::Areturn | Opcode::Ireturn | Opcode::Freturn => return Ok(Some(pop!())),
                Opcode::Getstatic(member) => {
                    let owner = member.class_name.as_ref();
                    let name = member.name_and_type.name.to_string();
                    let value = match owner {
                        "net/minecraft/core/registries/BuiltInRegistries" => {
                            V::Registry(name.to_ascii_lowercase())
                        }
                        "net/minecraft/core/registries/Registries" => {
                            V::RegistryKey(name.to_ascii_lowercase())
                        }
                        SOUND_TYPE
                        | MAP_COLOR
                        | INSTRUMENT
                        | DECORATION
                        | "net/minecraft/world/item/CreativeModeTabs" => {
                            V::Named(owner.to_owned(), name)
                        }
                        _ if self.owns(owner) => {
                            self.initialize(owner).map_err(|error| error.to_string())?;
                            self.statics
                                .get(&(owner.to_owned(), name.clone()))
                                .cloned()
                                .ok_or_else(|| at(&format!("{owner}.{name} sin valor")))?
                        }
                        _ => return Err(at(&format!("campo {owner}.{name} fuera del contrato"))),
                    };
                    stack.push(value);
                }
                Opcode::Putstatic(member) => {
                    let value = pop!();
                    if member.class_name != class.as_str() {
                        return Err(at("putstatic de otra clase"));
                    }
                    self.statics.insert(
                        (class.clone(), member.name_and_type.name.to_string()),
                        value,
                    );
                }
                Opcode::New(name) if self.owns(name) => {
                    self.block_class(name).map_err(|error| error.to_string())?;
                    self.heap.push(Object::Uninitialized(name.to_string()));
                    stack.push(V::Object(self.heap.len() - 1));
                }
                Opcode::New(name) => {
                    let name = name.to_string();
                    if ![
                        PROPERTIES,
                        ITEM_PROPERTIES,
                        BLOCK,
                        XP_BLOCK,
                        BLOCK_ITEM,
                        ITEM,
                    ]
                    .contains(&name.as_str())
                    {
                        return Err(at(&format!("new {name} fuera del contrato de contenido")));
                    }
                    self.heap.push(Object::Uninitialized(name));
                    stack.push(V::Object(self.heap.len() - 1));
                }
                Opcode::Invokedynamic(site) => {
                    let handle = lambda_target(file, site.attr_index)
                        .ok_or_else(|| at("invokedynamic fuera de LambdaMetafactory"))?;
                    let (count, _) = signature(&site.name_and_type.descriptor)
                        .ok_or_else(|| at("descriptor"))?;
                    let mut captured = Vec::new();
                    for _ in 0..count {
                        captured.push(pop!());
                    }
                    captured.reverse();
                    stack.push(V::Lambda(Box::new((handle, captured))));
                }
                Opcode::Invokestatic(member)
                | Opcode::Invokevirtual(member)
                | Opcode::Invokeinterface(member, _)
                | Opcode::Invokespecial(member) => {
                    let descriptor = member.name_and_type.descriptor.to_string();
                    let (count, returns) =
                        signature(&descriptor).ok_or_else(|| at("descriptor"))?;
                    let mut arguments = Vec::new();
                    for _ in 0..count {
                        arguments.push(pop!());
                    }
                    if !matches!(opcode, Opcode::Invokestatic(_)) {
                        arguments.push(pop!());
                    }
                    arguments.reverse();
                    let owner = member.class_name.to_string();
                    let name = member.name_and_type.name.to_string();
                    let result = if self.owns(&owner) && matches!(opcode, Opcode::Invokestatic(_)) {
                        self.initialize(&owner).map_err(|error| error.to_string())?;
                        self.call(&owner, &name, &descriptor, arguments, true)
                            .map_err(|error| error.to_string())?
                    } else {
                        self.api(&owner, &name, &descriptor, arguments)
                            .map_err(|error| at(&error))?
                    };
                    match (result, returns) {
                        (Some(value), true) => stack.push(value),
                        (None, false) => {}
                        _ => return Err(at("resultado inesperado")),
                    }
                }
                Opcode::Goto(delta) => next = jump(*delta)?,
                Opcode::Ifeq(delta) | Opcode::Ifne(delta) => {
                    let V::Int(value) = pop!() else {
                        return Err(at("salto sobre un valor desconocido"));
                    };
                    if (value == 0) == matches!(opcode, Opcode::Ifeq(_)) {
                        next = jump(*delta)?;
                    }
                }
                Opcode::Ifnull(delta) | Opcode::Ifnonnull(delta) => {
                    let is_null = match pop!() {
                        V::Null => true,
                        V::Ignored => return Err(at("salto sobre un valor desconocido")),
                        _ => false,
                    };
                    if is_null == matches!(opcode, Opcode::Ifnull(_)) {
                        next = jump(*delta)?;
                    }
                }
                _ => return Err(at(&format!("{opcode:?} fuera del contrato de contenido"))),
            }
            index = next;
        }
    }

    /// A call to Minecraft or Fabric API.
    #[expect(clippy::too_many_lines)]
    fn api(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        arguments: Vec<V>,
    ) -> std::result::Result<Option<V>, String> {
        let text = |value: &V| match value {
            V::Str(text) => Ok(text.clone()),
            other => Err(format!("se esperaba una cadena, no {other:?}")),
        };
        let float = |value: &V| match value {
            V::Float(value) => Ok(*value),
            other => Err(format!("se esperaba un float, no {other:?}")),
        };
        let int = |value: &V| match value {
            V::Int(value) => Ok(*value),
            other => Err(format!("se esperaba un int, no {other:?}")),
        };
        let unsupported = || format!("{owner}.{name}{descriptor} fuera del contrato de contenido");
        Ok(Some(match (owner, name, descriptor) {
            ("java/lang/Object", "<init>", "()V") => return Ok(None),
            ("org/slf4j/LoggerFactory", "getLogger", _)
            | ("com/mojang/logging/LogUtils", "getLogger", "()Lorg/slf4j/Logger;") => V::Ignored,
            ("org/slf4j/Logger", "info" | "debug" | "warn", _) => return Ok(None),
            // A registered object's text, which only a logger may take.
            (BLOCK | ITEM, "toString", "()Ljava/lang/String;")
                if matches!(
                    self.object(&arguments[0])?,
                    Object::Block(_) | Object::Item(_)
                ) =>
            {
                V::Ignored
            }
            ("net/minecraft/resources/Identifier", "fromNamespaceAndPath", _) => {
                let (namespace, path) = (text(&arguments[0])?, text(&arguments[1])?);
                if !valid_path(&namespace, true) || !valid_path(&path, false) {
                    return Err(format!("identificador {namespace}:{path} no válido"));
                }
                V::Id(format!("{namespace}:{path}"))
            }
            ("net/minecraft/resources/ResourceKey", "create", _) => {
                match (&arguments[0], &arguments[1]) {
                    (V::RegistryKey(registry), V::Id(id)) => V::Key(registry.clone(), id.clone()),
                    _ => return Err(unsupported()),
                }
            }
            ("net/minecraft/core/Registry", "register", _) => {
                let (registry, key) = match (&arguments[0], &arguments[1]) {
                    (V::Registry(registry), V::Key(of, id)) if of == registry => {
                        (registry.clone(), id.clone())
                    }
                    (V::Registry(registry), V::Id(id)) => (registry.clone(), id.clone()),
                    _ => return Err(unsupported()),
                };
                let value = arguments[2].clone();
                match (registry.as_str(), self.object(&value)?.clone()) {
                    ("block", Object::Block(block)) if block.key == key => {
                        self.content.blocks.push(block);
                    }
                    ("item", Object::Item(item)) if item.key == key => {
                        self.content.items.push(item);
                    }
                    _ => return Err(format!("registro {registry} de {key} fuera del contrato")),
                }
                value
            }
            (
                "net/fabricmc/fabric/api/biome/v1/BiomeSelectors",
                _,
                "()Ljava/util/function/Predicate;",
            ) => V::Selector(
                match name {
                    "foundInOverworld" => "overworld",
                    "foundInTheNether" => "the_nether",
                    "foundInTheEnd" => "the_end",
                    _ => return Err(unsupported()),
                }
                .to_owned(),
            ),
            ("net/fabricmc/fabric/api/biome/v1/BiomeModifications", "addFeature", _) => {
                match (&arguments[0], &arguments[1], &arguments[2]) {
                    (V::Selector(dimension), V::Named(class, step), V::Key(registry, feature))
                        if registry == "placed_feature" && class == DECORATION =>
                    {
                        self.content.features.push(BiomeFeature {
                            dimension: dimension.clone(),
                            step: step.clone(),
                            feature: feature.clone(),
                        });
                    }
                    _ => return Err(unsupported()),
                }
                return Ok(None);
            }
            // Creative tabs are the client's.
            (
                "net/fabricmc/fabric/api/creativetab/v1/CreativeModeTabEvents",
                "modifyOutputEvent",
                _,
            ) => V::Ignored,
            ("net/fabricmc/fabric/api/event/Event", "register", "(Ljava/lang/Object;)V")
                if matches!(arguments[0], V::Ignored) =>
            {
                return Ok(None);
            }
            (
                "net/minecraft/util/valueproviders/UniformInt",
                "of",
                "(II)Lnet/minecraft/util/valueproviders/UniformInt;",
            ) => {
                let (low, high) = (int(&arguments[0])?, int(&arguments[1])?);
                if low > high {
                    return Err("UniformInt con mínimo mayor que el máximo".into());
                }
                self.heap.push(Object::Provider(low, high));
                V::Object(self.heap.len() - 1)
            }
            (
                "net/minecraft/util/valueproviders/ConstantInt",
                "of",
                "(I)Lnet/minecraft/util/valueproviders/ConstantInt;",
            ) => {
                let value = int(&arguments[0])?;
                self.heap.push(Object::Provider(value, value));
                V::Object(self.heap.len() - 1)
            }
            (
                PROPERTIES,
                "of",
                "()Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;",
            ) => {
                self.heap.push(Object::Properties(default_block(), None));
                V::Object(self.heap.len() - 1)
            }
            (PROPERTIES, _, _) => {
                let this = arguments[0].clone();
                let V::Object(index) = this else {
                    return Err(unsupported());
                };
                let Object::Properties(block, id) = &mut self.heap[index] else {
                    return Err(unsupported());
                };
                match (name, descriptor) {
                    ("requiresCorrectToolForDrops", _) => block.requires_correct_tool = true,
                    ("randomTicks", _) => block.random_ticks = true,
                    ("noOcclusion", _) => block.can_occlude = false,
                    ("noCollision" | "noCollission", _) => {
                        block.can_occlude = false;
                        block.has_collision = false;
                    }
                    ("replaceable", _) => block.replaceable = true,
                    (
                        "strength",
                        "(FF)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;",
                    ) => {
                        block.hardness = float(&arguments[1])?;
                        block.blast_resistance = float(&arguments[2])?.max(0.0);
                    }
                    (
                        "strength",
                        "(F)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;",
                    ) => {
                        let value = float(&arguments[1])?;
                        block.hardness = value;
                        block.blast_resistance = value.max(0.0);
                    }
                    ("sound", _) => match &arguments[1] {
                        V::Named(class, field) if class == SOUND_TYPE => {
                            block.sound_type = field.clone();
                        }
                        _ => return Err(unsupported()),
                    },
                    (
                        "mapColor",
                        "(Lnet/minecraft/world/level/material/MapColor;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;",
                    ) => match &arguments[1] {
                        V::Named(class, field) if class == MAP_COLOR => {
                            block.map_color = MAP_COLORS
                                .iter()
                                .position(|color| color == field)
                                .and_then(|id| u8::try_from(id).ok())
                                .ok_or_else(unsupported)?;
                        }
                        _ => return Err(unsupported()),
                    },
                    ("instrument", _) => match &arguments[1] {
                        V::Named(class, field) if class == INSTRUMENT => {
                            block.instrument = field.clone();
                        }
                        _ => return Err(unsupported()),
                    },
                    ("setId", _) => match &arguments[1] {
                        V::Key(registry, key) if registry == "block" => *id = Some(key.clone()),
                        _ => return Err(unsupported()),
                    },
                    _ => return Err(unsupported()),
                }
                this
            }
            (ITEM_PROPERTIES, "<init>", "()V") => {
                let index = self.uninitialized(&arguments[0], owner)?;
                self.heap[index] = Object::ItemProperties(64, None, false);
                return Ok(None);
            }
            (ITEM_PROPERTIES, _, _) => {
                let this = arguments[0].clone();
                let V::Object(index) = this else {
                    return Err(unsupported());
                };
                let Object::ItemProperties(stack_size, id, block_name) = &mut self.heap[index] else {
                    return Err(unsupported());
                };
                match name {
                    // The translation key the client shows.
                    "useBlockDescriptionPrefix" => *block_name = true,
                    "stacksTo" => {
                        *stack_size = u8::try_from(int(&arguments[1])?)
                            .ok()
                            .filter(|size| (1..=99).contains(size))
                            .ok_or("stacksTo fuera de 1..99")?;
                    }
                    "setId" => match &arguments[1] {
                        V::Key(registry, key) if registry == "item" => *id = Some(key.clone()),
                        _ => return Err(unsupported()),
                    },
                    _ => return Err(unsupported()),
                }
                this
            }
            (
                _,
                "<init>",
                "(Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)V",
            ) if self.block_classes.contains_key(owner) => {
                let index = self.uninitialized(&arguments[0], owner)?;
                let (speed_factor, jump_factor) = self.block_classes[owner];
                let Object::Properties(block, Some(id)) = self.object(&arguments[1])?.clone()
                else {
                    return Err("bloque sin setId".into());
                };
                self.heap[index] = Object::Block(ContentBlock {
                    key: id,
                    class: Some(owner.to_owned()),
                    speed_factor,
                    jump_factor,
                    ..block
                });
                return Ok(None);
            }
            (BLOCK | XP_BLOCK, "<init>", _) => {
                let index = self.uninitialized(&arguments[0], owner)?;
                let (experience, properties) = match (owner, descriptor) {
                    (
                        BLOCK,
                        "(Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)V",
                    ) => (None, &arguments[1]),
                    (
                        XP_BLOCK,
                        "(Lnet/minecraft/util/valueproviders/IntProvider;Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)V",
                    ) => match self.object(&arguments[1])? {
                        Object::Provider(low, high) => (Some((*low, *high)), &arguments[2]),
                        _ => return Err(unsupported()),
                    },
                    _ => return Err(unsupported()),
                };
                let Object::Properties(block, Some(id)) = self.object(properties)?.clone() else {
                    // Vanilla's `Block` constructor throws when the properties have no id.
                    return Err("bloque sin setId".into());
                };
                self.heap[index] = Object::Block(ContentBlock {
                    key: id,
                    experience,
                    ..block
                });
                return Ok(None);
            }
            (BLOCK_ITEM | ITEM, "<init>", _) => {
                let index = self.uninitialized(&arguments[0], owner)?;
                let (block, properties) = match (owner, descriptor) {
                    (
                        BLOCK_ITEM,
                        "(Lnet/minecraft/world/level/block/Block;Lnet/minecraft/world/item/Item$Properties;)V",
                    ) => match self.object(&arguments[1])? {
                        Object::Block(block) => (Some(block.key.clone()), &arguments[2]),
                        _ => return Err(unsupported()),
                    },
                    (ITEM, "(Lnet/minecraft/world/item/Item$Properties;)V") => {
                        (None, &arguments[1])
                    }
                    _ => return Err(unsupported()),
                };
                let Object::ItemProperties(max_stack_size, Some(key), block_name) =
                    self.object(properties)?.clone()
                else {
                    return Err("objeto sin setId".into());
                };
                self.heap[index] = Object::Item(ContentItem {
                    key,
                    block,
                    max_stack_size,
                    block_name,
                });
                return Ok(None);
            }
            ("java/util/function/Function", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                let V::Lambda(lambda) = &arguments[0] else {
                    return Err(unsupported());
                };
                let (handle, captured) = lambda.as_ref().clone();
                let mut values = captured;
                values.push(arguments[1].clone());
                return self.invoke_handle(&handle, values);
            }
            _ => return Err(unsupported()),
        }))
    }

    /// A lambda's call: a static method of the JAR or a constructor this evaluator models.
    fn invoke_handle(
        &mut self,
        handle: &MethodHandle<'static>,
        arguments: Vec<V>,
    ) -> std::result::Result<Option<V>, String> {
        let owner = handle.class_name.to_string();
        let name = handle.member_ref.name.to_string();
        let descriptor = handle.member_ref.descriptor.to_string();
        match handle.kind {
            ReferenceKind::InvokeStatic if self.owns(&owner) => {
                self.initialize(&owner).map_err(|error| error.to_string())?;
                self.call(&owner, &name, &descriptor, arguments, true)
                    .map_err(|error| error.to_string())
            }
            ReferenceKind::NewInvokeSpecial => {
                if self.owns(&owner) {
                    self.block_class(&owner)
                        .map_err(|error| error.to_string())?;
                } else if ![BLOCK, XP_BLOCK, BLOCK_ITEM, ITEM].contains(&owner.as_str()) {
                    return Err(format!("new {owner} fuera del contrato de contenido"));
                }
                self.heap.push(Object::Uninitialized(owner.clone()));
                let object = V::Object(self.heap.len() - 1);
                let mut values = vec![object.clone()];
                values.extend(arguments);
                self.api(&owner, "<init>", &descriptor, values)?;
                Ok(Some(object))
            }
            _ => Err(format!(
                "referencia {owner}.{name} fuera del contrato de contenido"
            )),
        }
    }
}

/// The implementation a `LambdaMetafactory.metafactory` call site binds.
fn lambda_target(file: &ClassFile<'_>, index: u16) -> Option<MethodHandle<'static>> {
    let entries = file
        .attributes
        .iter()
        .find_map(|attribute| match &attribute.data {
            AttributeData::BootstrapMethods(entries) => Some(entries),
            _ => None,
        })?;
    let entry = entries.get(usize::from(index))?;
    if entry.method.class_name != "java/lang/invoke/LambdaMetafactory"
        || entry.method.member_ref.name != "metafactory"
    {
        return None;
    }
    match entry.arguments.get(1)? {
        BootstrapArgument::MethodHandle(handle) => Some(owned_handle(handle)),
        _ => None,
    }
}

fn owned_handle(handle: &MethodHandle<'_>) -> MethodHandle<'static> {
    use cafebabe::constant_pool::NameAndType;
    use std::borrow::Cow;
    MethodHandle {
        kind: handle.kind,
        class_name: Cow::Owned(handle.class_name.to_string()),
        member_kind: handle.member_kind,
        member_ref: NameAndType {
            name: Cow::Owned(handle.member_ref.name.to_string()),
            descriptor: Cow::Owned(handle.member_ref.descriptor.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    /// The published Skniro's Nether and End Ores 1.2.0 for Fabric 26.3.
    #[test]
    #[ignore = "needs PUMPKIN_AOT_CONTENT_JAR"]
    fn reads_the_ore_registrations_of_a_published_jar() {
        let path = std::env::var("PUMPKIN_AOT_CONTENT_JAR").expect("PUMPKIN_AOT_CONTENT_JAR");
        let mut jar = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        let metadata: serde_json::Value = serde_json::from_slice(
            &super::read_entry(&mut jar, "fabric.mod.json", 1 << 16).unwrap(),
        )
        .unwrap();
        let content = super::read_content(&mut jar, &metadata).unwrap();
        assert_eq!(
            content.blocks[0],
            super::ContentBlock {
                key: "nether_ores_reborn:coal_ore".into(),
                hardness: 3.0,
                blast_resistance: 3.0,
                requires_correct_tool: true,
                sound_type: "NETHERRACK".into(),
                map_color: 35,
                instrument: "BASEDRUM".into(),
                random_ticks: true,
                can_occlude: true,
                has_collision: true,
                replaceable: false,
                experience: Some((0, 2)),
                class: None,
                speed_factor: 1.0,
                jump_factor: 1.0,
                luminance: 0,
                properties: Vec::new(),
                default_state: Vec::new(),
            }
        );
        assert_eq!(content.blocks[15].map_color, 2);
        assert_eq!(
            content.items[0].block.as_deref(),
            Some("nether_ores_reborn:coal_ore")
        );
        assert_eq!(
            content.features[0],
            super::BiomeFeature {
                dimension: "the_nether".into(),
                step: "UNDERGROUND_ORES".into(),
                feature: "nether_ores_reborn:coal_ore_placed".into(),
            }
        );
        assert_eq!(
            (
                content.blocks.len(),
                content.items.len(),
                content.features.len()
            ),
            (16, 16, 16)
        );
    }
}
