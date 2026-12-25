//! A NeoForge mod's block entities: the `BlockEntityType` its `DeferredRegister` makes, which
//! Pumpkin registers for its blocks, and the block entity, whose class compiles. The server makes
//! the object (`mixins::hosted_constructors`) and keeps its fields; Pumpkin's `BlockEntity` runs
//! the compiled `saveAdditional` and `loadAdditional` with a `ValueOutput` and a `ValueInput` of
//! NBT, and the codecs they take are the host's (`CodecModel`).
//!
//! Threads: Pumpkin creates, saves and loads block entities on any thread. Each one calls the
//! module through `GeneralModule::call`, which takes the module lock, and the state here is
//! behind its own mutexes, never held across a module call.

use super::{MODULE, Object, add, argument, constant, warn};
use pumpkin_core::world::World;
use pumpkin_core::block::entities::{BlockEntity, beehive::BeehiveBlockEntity, DynamicBlockEntityRegistration, sign::SignEntityRef};
use pumpkin_data::{Block, BlockStateId};
use pumpkin_hybrid_compat::aot::general_runtime::{array_list, list_push, read_string};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::position::BlockPos;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError},
};

/// A `BlockEntityType`: its key once registered, the mod's factory (`BlockEntitySupplier`,
/// made in the permanent arena) and its blocks.
struct EntityType {
    id: Option<&'static str>,
    factory: i64,
    blocks: Vec<&'static Block>,
}

static TYPES: Mutex<Vec<EntityType>> = Mutex::new(Vec::new());

/// A field of a mod's object: a block state (kept by id: a server handle lives only for a call)
/// or a word of the module.
// shortcut: other server objects keep their word, valid only within the call that set it; keep
// each kind as the state is when a mod stores one in a block entity.
#[derive(Clone, Copy)]
enum Field {
    State(pumpkin_data::RawBlockStateId),
    Word(i64),
}

impl Field {
    fn of(word: i64) -> Self {
        match argument(word) {
            Some(Object::State(id)) => Self::State(id),
            _ => Self::Word(word),
        }
    }

    fn word(self) -> i64 {
        match self {
            Self::State(id) => add(Object::State(id)),
            Self::Word(word) => word,
        }
    }
}

/// A block entity of a mod: its class, type, position and state, and the fields of its class.
#[derive(Default)]
struct Entity {
    class: String,
    kind: Option<usize>,
    pos: (i32, i32, i32),
    state: pumpkin_data::RawBlockStateId,
    fields: HashMap<String, Field>,
}

/// The live block entities; a slot is freed when Pumpkin drops its block entity.
static ENTITIES: Mutex<Vec<Option<Entity>>> = Mutex::new(Vec::new());

/// The NBT a `ValueOutput` collects while `saveAdditional` runs.
static OUTPUTS: Mutex<Vec<NbtCompound>> = Mutex::new(Vec::new());

/// The codecs the host models.
#[derive(Clone)]
pub(super) enum CodecModel {
    /// `BlockState.CODEC`: `"namespace:id"` for a state without properties, else
    /// `{id, properties}`, as Minecraft 26.3 writes it.
    BlockState,
    /// `Codec.PASSTHROUGH`: the `Dynamic` itself.
    Passthrough,
    /// `comapFlatMap(decode, encode)` of a codec: the mod's decoding lambda, made where the
    /// codec's class initialised, which returns a `DataResult`.
    Mapped { base: usize, decode: i64 },
    /// `Codec.withAlternative(first, second)`: the second decodes what the first does not; the
    /// first encodes.
    Alternative(usize, usize),
}

static CODECS: Mutex<Vec<CodecModel>> = Mutex::new(Vec::new());

fn codec(model: CodecModel) -> i64 {
    let mut codecs = CODECS.lock().unwrap_or_else(PoisonError::into_inner);
    codecs.push(model);
    let index = codecs.len() - 1;
    drop(codecs);
    // Codecs live in statics: their handles last as long as the server.
    constant(Object::ModCodec(index), move |known| matches!(known, Object::ModCodec(other) if *other == index))
}

/// The registrations of the types made so far, drained once for Pumpkin's registry.
static PENDING: Mutex<Vec<DynamicBlockEntityRegistration>> = Mutex::new(Vec::new());

pub(super) fn take_block_entities() -> Vec<DynamicBlockEntityRegistration> {
    std::mem::take(&mut *PENDING.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The key a type was registered under.
pub(super) fn type_key(index: usize) -> Option<&'static str> {
    TYPES.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.id
}

/// A mod's type, the same object each time: its blocks' `getTicker` compares it with their own.
pub(super) fn type_word(index: usize) -> i64 {
    super::constant(Object::ModBlockEntityType(index), |known| matches!(known, Object::ModBlockEntityType(other) if *other == index))
}

/// Registers a type the mod's supplier made under its key, for each of its blocks.
pub(super) fn register_type(index: usize, key: &str) -> Option<()> {
    let id: &'static str = Box::leak(key.to_owned().into_boxed_str());
    let mut types = TYPES.lock().unwrap_or_else(PoisonError::into_inner);
    let kind = types.get_mut(index)?;
    kind.id = Some(id);
    let mut pending = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
    for &block in &kind.blocks {
        pending.push(DynamicBlockEntityRegistration { block, id, create: create_entity });
    }
    Some(())
}

fn create_entity(nbt: &NbtCompound, pos: BlockPos) -> Arc<dyn BlockEntity> {
    if super::blocks::compiled() {
        let id = nbt.get_string("id").unwrap_or_default();
        let types = TYPES.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((kind, id)) = types.iter().enumerate().find_map(|(at, kind)| Some((at, kind.id.filter(|known| *known == id)?))) {
            return Arc::new(super::blocks::CodeBlockEntity::new(nbt, pos, id, kind));
        }
    }
    Arc::new(ModBlockEntity::from_nbt(nbt, pos))
}

/// The class of a module that declares a method, preferring `class` itself.
// shortcut: else the only class of the module that declares it; upgrade to the class's
// superclass chain when a mod has two block entity classes that declare one.
fn declaring(class: &str, name: &str, descriptor: &str) -> Option<String> {
    let exporters = MODULE.get()?.exporters(name, descriptor);
    exporters
        .iter()
        .find(|other| *other == class)
        .or_else(|| (exporters.len() == 1).then(|| &exporters[0]))
        .cloned()
}

const SAVE: &str = "(Lnet/minecraft/world/level/storage/ValueOutput;)V";
const LOAD: &str = "(Lnet/minecraft/world/level/storage/ValueInput;)V";

/// Pumpkin's block entity for one of a mod's: the module's object, by its `ENTITIES` slot.
pub(super) struct ModBlockEntity {
    pos: BlockPos,
    id: &'static str,
    slot: Option<usize>,
}

impl ModBlockEntity {
    fn class(&self) -> Option<String> {
        let entities = ENTITIES.lock().unwrap_or_else(PoisonError::into_inner);
        Some(entities.get(self.slot?)?.as_ref()?.class.clone())
    }

    /// Runs one of the object's compiled methods with a host argument.
    fn run(&self, name: &str, descriptor: &str, argument: Object) -> bool {
        let (Some(module), Some(slot), Some(class)) = (MODULE.get(), self.slot, self.class()) else {
            return false;
        };
        let Some(declaring) = declaring(&class, name, descriptor) else {
            return true;
        };
        let outcome = super::together(|| {
            module.call(&declaring, name, descriptor, &[add(Object::ModBlockEntity(slot)), add(argument)])
        });
        match outcome {
            Ok((0, _)) => true,
            other => {
                warn(&format!("{class}.{name} falló: {:?}", other.map(|(status, _)| status)));
                false
            }
        }
    }
}

impl Drop for ModBlockEntity {
    fn drop(&mut self) {
        if let Some(slot) = self.slot {
            let mut entities = ENTITIES.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = entities.get_mut(slot) {
                *entry = None;
            }
        }
    }
}

impl BlockEntity for ModBlockEntity {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn resource_location(&self) -> &'static str {
        self.id
    }

    fn get_position(&self) -> BlockPos {
        self.pos
    }

    /// The type's factory makes the object, as `BlockEntityType.create`, and `loadAdditional`
    /// reads what the NBT has besides its id and position.
    fn from_nbt(nbt: &NbtCompound, pos: BlockPos) -> Self {
        let id = nbt.get_string("id").unwrap_or_default();
        let found = {
            let types = TYPES.lock().unwrap_or_else(PoisonError::into_inner);
            types
                .iter()
                .find(|kind| kind.id == Some(id))
                .map(|kind| (kind.id.unwrap_or_default(), kind.factory, kind.blocks.first().map(|block| block.default_state.id)))
        };
        let Some((id, factory, Some(state))) = found else {
            warn(&format!("entidad de bloque {id} sin tipo"));
            return Self { pos, id: "minecraft:empty", slot: None };
        };
        let made = MODULE.get().and_then(|module| {
            super::together(|| {
                let words = [add(Object::Pos(pos.0.x, pos.0.y, pos.0.z)), add(Object::State(state.as_raw()))];
                match module.run_lambda(factory, &words)? {
                    Ok((0, made)) => match argument(made)? {
                        Object::ModBlockEntity(slot) => Some(slot),
                        _ => None,
                    },
                    other => {
                        warn(&format!("{id}: la fábrica falló: {:?}", other.map(|(status, _)| status)));
                        None
                    }
                }
            })
        });
        let entity = Self { pos, id, slot: made };
        if nbt.child_tags.keys().any(|key| !matches!(&**key, "id" | "x" | "y" | "z" | "components")) {
            entity.run("loadAdditional", LOAD, Object::ValueInput(nbt.clone()));
        }
        entity
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let index = {
            let mut outputs = OUTPUTS.lock().unwrap_or_else(PoisonError::into_inner);
            outputs.push(NbtCompound::new());
            outputs.len() - 1
        };
        self.run("saveAdditional", SAVE, Object::ValueOutput(index));
        let saved = {
            let mut outputs = OUTPUTS.lock().unwrap_or_else(PoisonError::into_inner);
            let saved = std::mem::take(&mut outputs[index]);
            // Outputs nest only within one save: the last one ends the stack.
            if index + 1 == outputs.len() {
                outputs.pop();
            }
            saved
        };
        // Vanilla's `BlockEntity` saves its data components too, none here.
        nbt.put_compound("components", NbtCompound::new());
        for (key, value) in saved.child_tags {
            nbt.put(&key, value);
        }
    }
}

/// `BlockState.CODEC`'s encoding of a state.
fn encode_state(id: pumpkin_data::RawBlockStateId) -> Option<NbtTag> {
    let state = BlockStateId::from_raw(id)?;
    let block = Block::from_state_id(state);
    // Pumpkin names vanilla blocks without their namespace and a mod's with it.
    let name = if block.name.contains(':') { block.name.to_owned() } else { format!("minecraft:{}", block.name) };
    let properties: Vec<(String, String)> = block
        .properties(state)
        .map(|properties| {
            properties
                .to_props()
                .into_iter()
                .map(|property| (property.key_str().to_owned(), property.value_str().to_owned()))
                .collect()
        })
        .unwrap_or_default();
    if properties.is_empty() {
        return Some(NbtTag::String(name.into()));
    }
    let mut values = NbtCompound::new();
    // Minecraft's state keeps its values in a map that iterates them last property first.
    for (key, value) in properties.into_iter().rev() {
        values.put_string(&key, value);
    }
    let mut compound = NbtCompound::new();
    compound.put_string("id", name);
    compound.put_compound("properties", values);
    Some(NbtTag::Compound(compound))
}

/// `BlockState.CODEC`'s decoding: `None` for anything it refuses.
fn decode_state(tag: &NbtTag) -> Option<pumpkin_data::RawBlockStateId> {
    let (name, properties) = match tag {
        NbtTag::String(name) => (name.to_string(), None),
        NbtTag::Compound(compound) => (compound.get_string("id")?.to_owned(), compound.get_compound("properties")),
        _ => return None,
    };
    let block = Block::from_name(&name)?;
    let mut defined = Vec::new();
    for (key, value) in properties.map(|values| values.child_tags.iter()).into_iter().flatten() {
        let NbtTag::String(value) = value else { return None };
        defined.push(block.parse_property(key, value).ok()?);
    }
    Some(block.apply_properties(block.default_state.id, &defined).as_raw())
}

fn decode(index: usize, tag: &NbtTag) -> Option<Object> {
    let model = CODECS.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.clone();
    match model {
        CodecModel::BlockState => decode_state(tag).map(Object::State),
        CodecModel::Passthrough => Some(Object::Dynamic(tag.clone())),
        CodecModel::Mapped { base, decode: lambda } => {
            let input = decode(base, tag)?;
            let module = MODULE.get()?;
            match module.run_lambda(lambda, &[add(input)])? {
                Ok((0, result)) => match argument(result)? {
                    Object::ModDataResult(value) => value.map(|value| *value),
                    _ => None,
                },
                _ => None,
            }
        }
        CodecModel::Alternative(first, second) => decode(first, tag).or_else(|| decode(second, tag)),
    }
}

fn encode(index: usize, value: &Object) -> Option<NbtTag> {
    let model = CODECS.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.clone();
    match (model, value) {
        (CodecModel::BlockState, Object::State(id)) => encode_state(*id),
        (CodecModel::Passthrough, Object::Dynamic(tag)) => Some(tag.clone()),
        (CodecModel::Alternative(first, _), _) => encode(first, value),
        _ => None,
    }
}

/// The slots of block entity types, the mod's block entities, their `ValueInput` and
/// `ValueOutput`, and the codecs.
/// Whether a block entity of the engine's is of a class of Minecraft's, by its simple name.
pub(super) fn is_a(entity: &Arc<dyn BlockEntity>, class: &str) -> bool {
    let kind = entity.resource_location().trim_start_matches("minecraft:");
    match class.strip_suffix("BlockEntity") {
        Some("") => true,
        Some("Chest") => matches!(kind, "chest" | "trapped_chest"),
        Some("Sign") => matches!(kind, "sign" | "hanging_sign"),
        Some("Spawner") => kind == "mob_spawner",
        Some("AbstractFurnace") => matches!(kind, "furnace" | "smoker" | "blast_furnace"),
        // `Container`, `MenuProvider`, `BaseContainerBlockEntity`…
        None | Some("BaseContainer" | "RandomizableContainer") => entity.clone().get_inventory().is_some(),
        Some(own) => own.to_ascii_lowercase() == kind.replace('_', ""),
    }
}

/// What a mod asks of a block entity of the engine's.
fn engine_block_entity(entity: &Arc<dyn BlockEntity>, world: &World, name: &str, arguments: &[i64]) -> Option<i64> {
    let kind = entity.resource_location().trim_start_matches("minecraft:");
    Some(match name {
        "getItems" if kind == "campfire" => {
            let campfire = entity.as_any().downcast_ref::<pumpkin_core::block::entities::campfire::CampfireBlockEntity>()?;
            let list = array_list()?;
            for item in &campfire.items {
                let stack = item.lock().unwrap_or_else(PoisonError::into_inner).clone();
                list_push(list, add(Object::Stack(Rc::new(RefCell::new(stack)))))?;
            }
            list
        }
        "getText" if matches!(kind, "sign" | "hanging_sign") => {
            let front = arguments[0] & 1 != 0;
            let glows = SignEntityRef::from_block_entity(&**entity)?.get_text(front).has_glowing_text();
            add(Object::SignText(glows))
        }
        // shortcut: only its glow, which is all a mod changes today; the colour and lines stay.
        "setText" => {
            let Object::SignText(glows) = argument(arguments[0])? else { return None };
            SignEntityRef::from_block_entity(&**entity)?.get_text(arguments[1] & 1 != 0).set_has_glowing_text(glows);
            1
        }
        "isFull" if kind == "beehive" => entity.as_any().downcast_ref::<BeehiveBlockEntity>()?.is_full().into(),
        "isFireNearby" if kind == "beehive" => entity.as_any().downcast_ref::<BeehiveBlockEntity>()?.is_fire_nearby(world).into(),
        "getBlockPos" => {
            let at = entity.get_position().0;
            add(Object::Pos(at.x, at.y, at.z))
        }
        // The engine drops it when the block changes.
        "setRemoved" => 0,
        _ => return None,
    })
}

pub(super) fn serve(
    (full, class, name, descriptor): (&str, &str, &str, &str),
    this: Option<Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    let first = || argument(arguments.first().copied().unwrap_or(0));
    if let Some(Object::EngineBlockEntity(entity, world)) = &this
        && let Some(answer) = engine_block_entity(entity, world, name, arguments)
    {
        return Some(Some(answer));
    }
    let answer = match (class, name) {
        // `new BlockEntityType(factory, blocks...)`, and 1.21.1's `BlockEntityType.Builder.of`
        // with the same, whose `build(null)` is the type.
        ("BlockEntityType$Builder", "build") if matches!(this, Some(Object::ModBlockEntityType(_))) => {
            let Some(Object::ModBlockEntityType(index)) = this else { return None };
            Some(type_word(index))
        }
        // `Registry.register(BLOCK_ENTITY_TYPE, key, type)`.
        ("Registry", "register")
            if arguments.len() == 3 && matches!(argument(arguments[2]), Some(Object::ModBlockEntityType(_))) =>
        {
            let (Some(Object::Identifier(id)), Some(Object::ModBlockEntityType(index))) = (argument(arguments[1]), argument(arguments[2])) else {
                return None;
            };
            register_type(index, &id)?;
            Some(arguments[2])
        }
        ("BlockEntityType", "<init>") | ("BlockEntityType$Builder", "of")
            if descriptor.starts_with("(Lnet/minecraft/world/level/block/entity/BlockEntityType$BlockEntitySupplier;[") =>
        {
            let blocks = pumpkin_hybrid_compat::aot::general_runtime::read_array(arguments[1])?
                .into_iter()
                .enumerate()
                .map(|(at, word)| {
                    let object = argument(word);
                    let block = object.as_ref().and_then(super::deferred::block_of);
                    if block.is_none() {
                        let what = match &object {
                            Some(Object::ModBlock(index)) => format!("{:?} sin registrar", super::deferred::block_class(*index)),
                            Some(other) => format!("{:?}", std::mem::discriminant(other)),
                            None => format!("palabra {word:x}, clase {:?}", MODULE.get().and_then(|module| module.class_of(word)).map(|(class, _)| class)),
                        };
                        super::warn(&format!("tipo de entidad de bloque: el bloque {at} no es del servidor: {what}"));
                    }
                    block
                })
                .collect::<Option<Vec<_>>>()?;
            // The factory lives with the type.
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            let mut types = TYPES.lock().unwrap_or_else(PoisonError::into_inner);
            types.push(EntityType { id: None, factory: arguments[0], blocks });
            let index = types.len() - 1;
            drop(types);
            Some(type_word(index))
        }
        ("BlockEntityType", "instanceof") => Some(i64::from(matches!(this, Some(Object::ModBlockEntityType(_))))),
        // A mod's block entity, which the server makes for its compiled constructor, and
        // vanilla's `BlockEntity` constructor.
        (_, "pumpkin$new") if descriptor.starts_with("()Lnet/minecraft/world/level/block/entity/") => {
            let mut entities = ENTITIES.lock().unwrap_or_else(PoisonError::into_inner);
            let entity = Entity { class: full.to_owned(), ..Entity::default() };
            let slot = match entities.iter().position(Option::is_none) {
                Some(free) => {
                    entities[free] = Some(entity);
                    free
                }
                None => {
                    entities.push(Some(entity));
                    entities.len() - 1
                }
            };
            Some(add(Object::ModBlockEntity(slot)))
        }
        (_, "pumpkin$super") if matches!(this, Some(Object::ModBlockEntity(_))) => {
            let Some(Object::ModBlockEntity(slot)) = this else { return Some(None) };
            let (Some(Object::ModBlockEntityType(kind)), Some(Object::Pos(x, y, z)), Some(Object::State(state))) =
                (argument(arguments[0]), argument(arguments[1]), argument(arguments[2]))
            else {
                return Some(None);
            };
            let mut entities = ENTITIES.lock().unwrap_or_else(PoisonError::into_inner);
            let entity = entities.get_mut(slot)?.as_mut()?;
            entity.kind = Some(kind);
            entity.pos = (x, y, z);
            entity.state = state;
            Some(0)
        }
        (_, field) if (field.starts_with("get.") || field.starts_with("set.")) && matches!(this, Some(Object::ModBlockEntity(_))) => {
            let Some(Object::ModBlockEntity(slot)) = this else { return Some(None) };
            let mut entities = ENTITIES.lock().unwrap_or_else(PoisonError::into_inner);
            let entity = entities.get_mut(slot)?.as_mut()?;
            if let Some(field) = field.strip_prefix("set.") {
                entity.fields.insert(field.to_owned(), Field::of(arguments[0]));
                Some(0)
            } else {
                // `level` and the other fields are null until set; the level stays null, as
                // for a block entity loaded with its chunk before `setLevel`.
                let value = entity.fields.get(&field[4..]).copied();
                drop(entities);
                Some(value.map_or(0, |value| value.word()))
            }
        }
        (_, "getBlockPos") if matches!(this, Some(Object::ModBlockEntity(_))) => {
            let Some(Object::ModBlockEntity(slot)) = this else { return Some(None) };
            let entities = ENTITIES.lock().unwrap_or_else(PoisonError::into_inner);
            let (x, y, z) = entities.get(slot)?.as_ref()?.pos;
            drop(entities);
            Some(add(Object::Pos(x, y, z)))
        }
        (_, "getBlockState") if matches!(this, Some(Object::ModBlockEntity(_))) => {
            let Some(Object::ModBlockEntity(slot)) = this else { return Some(None) };
            let entities = ENTITIES.lock().unwrap_or_else(PoisonError::into_inner);
            let state = entities.get(slot)?.as_ref()?.state;
            drop(entities);
            Some(add(Object::State(state)))
        }
        // Vanilla's `BlockEntity` saves and loads nothing of its own here, and its `setChanged`
        // marks the chunk, which Pumpkin saves with its block entities anyway.
        (_, "super.saveAdditional" | "super.loadAdditional" | "super.setChanged") if matches!(this, Some(Object::ModBlockEntity(_))) => Some(0),
        // `ValueInput.read(name, codec)`: the value, or null, which a bridge makes the
        // `Optional`.
        ("ValueInput", "read") if descriptor.starts_with("(Ljava/lang/String;Lcom/mojang/serialization/Codec;)") => {
            let Some(Object::ValueInput(nbt)) = this else { return Some(None) };
            let (key, Some(Object::ModCodec(codec))) = (read_string(arguments[0])?, argument(arguments[1])) else {
                return Some(None);
            };
            Some(nbt.get(&key).and_then(|tag| decode(codec, tag)).map_or(0, add))
        }
        ("ValueOutput", "storeNullable" | "store") => {
            let Some(Object::ValueOutput(index)) = this else { return Some(None) };
            let (key, Some(Object::ModCodec(codec))) = (read_string(arguments[0])?, argument(arguments[1])) else {
                return Some(None);
            };
            if arguments[2] != 0 {
                let value = argument(arguments[2])?;
                let tag = encode(codec, &value)?;
                OUTPUTS.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index)?.put(&key, tag);
            }
            Some(0)
        }
        // The codecs.
        ("BlockState", "static.CODEC") => Some(codec(CodecModel::BlockState)),
        ("Codec", "static.PASSTHROUGH") => Some(codec(CodecModel::Passthrough)),
        ("Codec" | "MapCodec", "comapFlatMap") => {
            let Some(Object::ModCodec(base)) = this else { return Some(None) };
            // The lambda lives with the codec, in a static.
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            Some(codec(CodecModel::Mapped { base, decode: arguments[0] }))
        }
        ("Codec", "withAlternative") => {
            let (Some(Object::ModCodec(first)), Some(Object::ModCodec(second))) = (first(), argument(arguments[1])) else {
                return Some(None);
            };
            Some(codec(CodecModel::Alternative(first, second)))
        }
        ("Codec" | "Decoder", "parse") if descriptor.starts_with("(Lcom/mojang/serialization/Dynamic;)") => {
            let (Some(Object::ModCodec(index)), Some(Object::Dynamic(tag))) = (this, first()) else {
                return Some(None);
            };
            Some(add(Object::ModDataResult(decode(index, &tag).map(Box::new))))
        }
        // Every codec the host models is a `Codec` (a record codec, a validated one, a unit).
        // shortcut: a `MapCodec` and a `Codec` are not told apart; tell them apart when a mod
        // branches on which it holds.
        ("Codec" | "MapCodec", "instanceof") => Some(i64::from(matches!(
            this,
            Some(
                Object::ModCodec(_)
                    | Object::InertCodec
                    | Object::RecordCodec(_)
                    | Object::CompoundCodec
                    | Object::ValidatedCodec(..)
                    | Object::UnitCodec(_)
            )
        ))),
        // `Dynamic.renameField(from, to)`: the same value with the field renamed, when it has it.
        ("Dynamic", "renameField") => {
            let Some(Object::Dynamic(tag)) = this else { return Some(None) };
            let (from, to) = (read_string(arguments[0])?, read_string(arguments[1])?);
            let renamed = match tag {
                NbtTag::Compound(mut compound) => {
                    if let Some(value) = compound.child_tags.remove(from.as_str()) {
                        compound.child_tags.insert(to.into(), value);
                    }
                    NbtTag::Compound(compound)
                }
                other => other,
            };
            Some(add(Object::Dynamic(renamed)))
        }
        _ => return None,
    };
    Some(answer)
}
