//! The features a 1.21.1 mod writes in code (`Feature.place(FeaturePlaceContext)`): their
//! placement, and what they ask of the generation region and of Minecraft's worldgen classes.

use super::{MODULE, Object, add, argument, constant, items, position, reclaimable, state, state_id, together, values::helper, warn, with_property};
use crate::{code_structures::{Building, add_building}, repurposed_features::{place_template, tagged}};
use pumpkin_data::{Block, BlockStateId, Rotation};
use pumpkin_hybrid_compat::aot::general_runtime::{array_list, in_permanent, list_push, low_priority, read_array, read_list, read_string, retain_word, string};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::{math::{position::BlockPos, vector3::Vector3}, random::{RandomGenerator, RandomImpl}};
use pumpkin_world::generation::{feature::configured_features::FeatureWorld, structure::template::{StructureTemplate, get_template}};
use std::{cell::{Cell, RefCell}, collections::HashMap, rc::Rc, sync::{Arc, Mutex, PoisonError}};

const CONTEXT: &str = "Lnet/minecraft/world/level/levelgen/feature/FeaturePlaceContext;";

/// What a feature makes of Minecraft's worldgen classes to place a block or a template.
pub(super) enum Part {
    /// `ClampedNormalInt.of(mean, deviation, min, max)`.
    Normal([f32; 2], [i32; 2]),
    /// A `SimpleStateProvider`, or a `RandomizedIntStateProvider` over one.
    Provider(BlockStateId, Option<(String, [f32; 2], [i32; 2])>),
    /// A `ConfiguredFeature` of a mod's data and its holder, by its type and its configuration.
    Configured(String, String),
    /// `Feature.SIMPLE_BLOCK`.
    SimpleBlock,
    /// `BlockPredicate.matchesTag(offset, tag)` and the `BlockPredicateFilter` of it.
    TagAt(Vector3<i32>, String),
    /// `PlacementUtils.inlinePlaced(Feature.SIMPLE_BLOCK, config, filters)`.
    Placed(Rc<Part>, Vec<(Vector3<i32>, String)>),
    Template(Arc<StructureTemplate>),
    /// `StructurePlaceSettings`: its rotation and its processor lists.
    Settings(RefCell<(Rotation, Vec<String>)>),
    /// A `StructureProcessorList`, its holder and all its processors, by the list's key.
    Processors(String),
    /// A `StructureTemplatePool` by its id, and the module's list of the buildings a mod adds.
    Pool(String, Cell<i64>),
    /// A `SinglePoolElement`.
    Building(Building),
}

pub(super) fn processors(list: String) -> i64 {
    part(Part::Processors(list))
}

/// `SinglePoolElement.single(template, processors).apply(projection)`.
pub(super) fn building(arguments: &[i64]) -> Option<i64> {
    let processors = read_part(arguments[1])?;
    let (Part::Processors(list), Object::ServerConstant(_, projection)) = (&*processors, argument(arguments[2])?) else {
        return None;
    };
    Some(part(Part::Building(Building {
        template: read_string(arguments[0])?,
        processors: list.clone(),
        rigid: projection == "RIGID",
    })))
}

/// The configured feature of that id in the mods' data, or null.
pub(super) fn configured(id: &str) -> i64 {
    let read = || {
        let (namespace, path) = id.split_once(':')?;
        let bytes = super::resources::data(namespace, &format!("worldgen/configured_feature/{path}.json"))?;
        let json: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        Some(part(Part::Configured(json.get("type")?.as_str()?.to_owned(), json.get("config")?.to_string())))
    };
    read().unwrap_or(0)
}

/// A template pool the server has, or null.
pub(super) fn pool(id: String) -> i64 {
    use pumpkin_world::generation::structure::structures::jigsaw::TemplatePool;
    TemplatePool::discover(&id).map_or(0, |_| part(Part::Pool(id, Cell::new(0))))
}

fn part(part: Part) -> i64 {
    add(Object::FeaturePart(Rc::new(part)))
}

fn read_part(word: i64) -> Option<Rc<Part>> {
    match argument(word)? {
        Object::FeaturePart(part) => Some(part),
        _ => None,
    }
}

/// The codecs mods' features give `Feature`'s constructor, by the features' hosted index.
static CODECS: Mutex<Vec<(usize, i64)>> = Mutex::new(Vec::new());
/// The configurations read so far, by feature type and JSON, which their features only read.
static CONFIGS: Mutex<Option<HashMap<(String, String), i64>>> = Mutex::new(None);

/// A configuration of the feature type `id`, whose object is `feature`, as its codec reads it.
fn config(id: &str, feature: usize, json: &str) -> Option<i64> {
    let key = (id.to_owned(), json.to_owned());
    if let Some(&word) = CONFIGS.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().get(&key) {
        return Some(word);
    }
    let codec = CODECS.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(index, _)| *index == feature)?.1;
    let read = || {
        together(|| helper("decode", "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/Object;", &[codec, string(json)]))
    };
    let module = MODULE.get()?;
    let word = if in_permanent() { read() } else { module.in_permanent_arena(read).ok()? }?;
    retain_word(word);
    if std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some() {
        eprintln!("CONFIG {word:x} {id} permanente={} {:?} {json}", in_permanent(), module.class_of(word));
    }
    CONFIGS.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().insert(key, word);
    Some(word)
}

/// Places a feature a 1.21.1 mod registered, as `ConfiguredFeature.place` does; `None` when no
/// mod registered one of that type.
pub(super) fn place(
    id: &str,
    json: &str,
    world: *mut (dyn FeatureWorld + 'static),
    random: *mut RandomGenerator,
    origin: BlockPos,
) -> Option<bool> {
    let module = MODULE.get()?;
    placer(id)?;
    // A generation worker's: of low priority, so the server's tick goes on during it.
    let ran = low_priority(|| {
        reclaimable(module, || {
            place_with(id, json, || {
                [
                    add(Object::GenLevel(world)),
                    // The chunk generator: the features only pass it on.
                    add(Object::Inert),
                    add(Object::Random(random)),
                    add(Object::Pos(origin.0.x, origin.0.y, origin.0.z)),
                ]
            })
        })
    });
    Some(ran.ok().flatten().unwrap_or(false))
}

/// The object of the mod's feature `id`, its index and the class that declares its `place`.
fn placer(id: &str) -> Option<(i64, usize, String)> {
    let module = MODULE.get()?;
    let feature = items::lookup_mod_entry("minecraft:worldgen/feature", id)?;
    let Some(Object::Hosted(index)) = argument(feature) else { return None };
    let class = super::hosted_objects::class_of(index)?;
    let owner = std::iter::successors(Some(class.as_str()), |class| module.hosted_super(class))
        .find(|class| module.has(class, "place", &format!("({CONTEXT})Z")))?;
    Some((feature, index, owner.to_owned()))
}

/// `Feature.place` of the mod's feature `id` with the level, the chunk generator, the random and
/// the position that `made` gives; `None` when it is not a mod's or fails.
fn place_with(id: &str, json: &str, made: impl FnOnce() -> [i64; 4]) -> Option<bool> {
    let module = MODULE.get()?;
    let (feature, index, owner) = placer(id)?;
    let Some(config) = config(id, index, json) else {
        warn(&format!("feature {id}: configuración que su códec no lee: {json}"));
        return None;
    };
    together(|| {
        let [level, generator, random, origin] = made();
        let words = [level, generator, random, origin, config];
        let context = helper(
            "featureContext",
            "(Lnet/minecraft/world/level/WorldGenLevel;Lnet/minecraft/world/level/chunk/ChunkGenerator;Lnet/minecraft/util/RandomSource;Lnet/minecraft/core/BlockPos;Ljava/lang/Object;)Ljava/lang/Object;",
            &words,
        )
        .or_else(|| {
            warn(&format!("feature {id}: configuración {config:x} de clase {:?}: {json}", module.class_of(config)));
            None
        })?;
        match module.call(&owner, "place", &format!("({CONTEXT})Z"), &[feature, context]) {
            Ok((0, placed)) => {
                Some(placed != 0)
            }
            other => {
                warn(&format!("feature {id}: {:?}", other.map(|(status, _)| status)));
                super::trace_last_calls();
                None
            }
        }
    })
}

/// A block state as `BlockState.CODEC` reads it.
pub(super) fn read_state(tag: &NbtCompound) -> Option<BlockStateId> {
    let name = tag.get_string("Name")?;
    let mut read = Block::from_registry_key(name.strip_prefix("minecraft:").unwrap_or(name))?.default_state.id;
    if let Some(properties) = tag.get_compound("Properties") {
        for (key, value) in &properties.child_tags {
            let NbtTag::String(value) = value else { return None };
            // Vanilla's codec keeps the default of a property it cannot read.
            read = with_property(read, key, value).unwrap_or(read);
        }
    }
    Some(read)
}

fn normal([mean, deviation]: [f32; 2], [min, max]: [i32; 2], random: &mut RandomGenerator) -> i32 {
    (mean + random.next_gaussian() as f32 * deviation).clamp(min as f32, max as f32) as i32
}

/// `LeavesBlock.updateDistance`: one more than the nearest log's or leaves' beside it, up to 7.
fn leaves(leaves: BlockStateId, at: Vector3<i32>, read: impl Fn(Vector3<i32>) -> BlockStateId) -> Option<BlockStateId> {
    let mut distance = 7;
    for (x, y, z) in [(0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)] {
        let beside = read(Vector3::new(at.x + x, at.y + y, at.z + z));
        let its = if tagged(beside.to_state(), "minecraft:logs") {
            0
        } else {
            super::state_property(beside, "distance").and_then(|value| value.parse().ok()).unwrap_or(7)
        };
        distance = distance.min(its + 1);
    }
    with_property(leaves, "distance", &distance.to_string())
}

/// What a level or a generation region has at a position.
fn block_at(level: &Object, at: Vector3<i32>) -> Option<BlockStateId> {
    match level {
        Object::World(world) => Some(world.get_block_state_id(&BlockPos(at))),
        // SAFETY: the region is lent for the placement that made the object, which runs now.
        Object::GenLevel(region) => Some(unsafe { &**region }.block_state(&at)),
        _ => None,
    }
}

/// `PlacementUtils.inlinePlaced(Feature.SIMPLE_BLOCK, new SimpleBlockConfiguration(provider),
/// filters)`, as `pumpkin.codecs.PlacementUtils` gives them.
pub(super) fn placed(arguments: &[i64]) -> Option<i64> {
    let (feature, provider) = (read_part(arguments[0])?, read_part(arguments[1])?);
    if !matches!((&*feature, &*provider), (Part::SimpleBlock, Part::Provider(..))) {
        return None;
    }
    let filters = read_array(arguments[2])?
        .into_iter()
        .map(|word| match &*read_part(word)? {
            Part::TagAt(offset, tag) => Some((*offset, tag.clone())),
            _ => None,
        })
        .collect::<Option<_>>()?;
    Some(part(Part::Placed(provider, filters)))
}

#[allow(clippy::too_many_lines)]
pub(super) fn serve((class, name, descriptor): (&str, &str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<Option<i64>> {
    let own = match this {
        Some(Object::FeaturePart(part)) => Some(part.clone()),
        _ => None,
    };
    let at = |index: usize| arguments.get(index).and_then(|&word| position(argument(word))).map(|at| at.0);
    let answer = match (class, name, own.as_deref()) {
        (_, "pumpkin$super", None) if descriptor == "(Lcom/mojang/serialization/Codec;)V" => {
            let Some(&Object::Hosted(index)) = this else { return None };
            retain_word(arguments[0]);
            CODECS.lock().unwrap_or_else(PoisonError::into_inner).push((index, arguments[0]));
            Some(0)
        }
        // The region's chunks are being made, so none is `ChunkStatus.FULL`.
        (_, "getChunk", None) if matches!(this, Some(Object::GenLevel(_))) => Some(add(Object::Inert)),
        ("ChunkAccess", "getPersistedStatus", None) => Some(match this? {
            Object::Chunk(..) => add(Object::ChunkStatusFull),
            _ => add(Object::Inert),
        }),
        (_, "getBiome", None) if matches!(this, Some(Object::GenLevel(_))) => {
            let Some(Object::GenLevel(region)) = this else { return None };
            // SAFETY: as in `block_at`.
            at(0).map(|at| add(Object::BiomeHolder(unsafe { &**region }.biome(&at).id)))
        }
        (_, "blockUpdated", None) if matches!(this, Some(Object::GenLevel(_))) => Some(0),
        // shortcut: a generated bee nest is empty; give it its bees when the engine's region
        // lends the block entities it holds.
        (_, "getBlockEntity", None) if matches!(this, Some(Object::GenLevel(_))) && descriptor.contains("BlockEntityType;") => Some(0),
        (_, "isStateAtPosition", None) => {
            let block = block_at(this?, at(0)?)?;
            match MODULE.get()?.run_lambda(arguments[1], &[state(block.as_raw())])? {
                Ok((0, answer)) => Some(answer),
                _ => None,
            }
        }
        ("TreeFeature", "isAirOrLeaves", _) => (|| {
            let block = block_at(&argument(arguments[0])?, at(1)?)?.to_state();
            Some((block.is_air() || tagged(block, "minecraft:leaves")).into())
        })(),
        ("LeavesBlock", "updateDistance", _) => (|| {
            let level = argument(arguments[1])?;
            let made = leaves(state_id(argument(arguments[0]))?, at(2)?, |at| {
                block_at(&level, at).unwrap_or(Block::AIR.default_state.id)
            })?;
            Some(state(made.as_raw()))
        })(),
        ("ClampedNormalInt", "of", _) => Some(part(Part::Normal(
            [arguments[0], arguments[1]].map(|word| f32::from_bits(word as u32)),
            [arguments[2] as i32, arguments[3] as i32],
        ))),
        ("BlockStateProvider", "simple", _) => (|| {
            let block = match argument(arguments[0])? {
                Object::Block(block) => block.default_state.id,
                other => state_id(Some(other))?,
            };
            Some(part(Part::Provider(block, None)))
        })(),
        ("RandomizedIntStateProvider", "<init>", _) => (|| {
            let (provider, spread) = (read_part(arguments[0])?, read_part(arguments[2])?);
            let (Part::Provider(block, None), Part::Normal(shape, bounds)) = (&*provider, &*spread) else { return None };
            let key = match argument(arguments[1])? {
                Object::StateProperty(key) => key.to_owned(),
                Object::ModProperty(key, ..) => key,
                _ => return None,
            };
            Some(part(Part::Provider(*block, Some((key, *shape, *bounds)))))
        })(),
        ("Feature", "static.SIMPLE_BLOCK", _) => Some(part(Part::SimpleBlock)),
        ("BlockPredicate", "matchesTag", _) => (|| {
            let (offset, tag) = match arguments {
                [offset, tag] => (position(argument(*offset))?.0, *tag),
                _ => (Vector3::new(0, 0, 0), arguments[0]),
            };
            let Object::Tag("minecraft:block", tag) = argument(tag)? else { return None };
            Some(part(Part::TagAt(offset, tag)))
        })(),
        ("BlockPredicateFilter", "forPredicate", _) => {
            read_part(arguments[0]).filter(|part| matches!(**part, Part::TagAt(..))).map(|_| arguments[0])
        }
        ("Holder" | "Holder$Reference", "value", Some(Part::Configured(..))) => Some(add(this?.clone())),
        // shortcut: a sapling of a mod's that grows Minecraft's own trees is refused; place the
        // engine's when a mod has one.
        ("TreeFeatures", field, _) if field.starts_with("static.") => {
            Some(add(Object::ResourceKey(format!("minecraft:{}", field[7..].to_ascii_lowercase()))))
        }
        ("ConfiguredFeature", "place", Some(Part::Configured(id, json))) => {
            place_with(id, json, || [arguments[0], arguments[1], arguments[2], arguments[3]]).map(i64::from)
        }
        ("PlacedFeature", "place", Some(Part::Placed(provider, filters))) => (|| {
            let (Object::GenLevel(region), Object::Random(random)) = (argument(arguments[0])?, argument(arguments[2])?) else {
                return None;
            };
            // SAFETY: as in `block_at`; the random is lent as the region is.
            let (region, random) = unsafe { (&mut *region, &mut *random) };
            let pos = at(3)?;
            let passes = filters.iter().all(|(offset, tag)| tagged(region.block_state(&(pos + *offset)).to_state(), tag));
            let Part::Provider(block, spread) = &**provider else { return None };
            if !passes {
                return Some(0);
            }
            let placed = match spread {
                Some((key, shape, bounds)) => with_property(*block, key, &normal(*shape, *bounds, random).to_string())?,
                None => *block,
            };
            // `SimpleBlockFeature`: a double plant would need both halves, which no mod asks.
            let survives = region.can_place_at(placed.to_state(), &BlockPos(pos));
            if survives {
                region.set_block_state(&pos, placed.to_state());
            }
            Some(survives.into())
        })(),
        ("MinecraftServer", "getStructureManager", _) => Some(add(Object::Inert)),
        ("StructureTemplateManager", "getOrCreate", _) => match argument(arguments[0])? {
            // A template that is not there is empty, as Minecraft's new one.
            Object::Identifier(id) => Some(part(Part::Template(get_template(&id).unwrap_or_default()))),
            _ => None,
        },
        ("StructureTemplate", "getSize", Some(Part::Template(template))) => (|| {
            let size = template.size;
            let turned = matches!(super::end_city::rotation(arguments[0])?, Rotation::Clockwise90 | Rotation::CounterClockwise90);
            Some(add(if turned { Object::Pos(size.z, size.y, size.x) } else { Object::Pos(size.x, size.y, size.z) }))
        })(),
        ("Mirror", "static.NONE", _) => Some(constant(Object::Inert, |known| matches!(known, Object::Inert))),
        // Without a mirror, the only one a mod gives.
        ("StructureTemplate", "getZeroPositionWithTransform", Some(Part::Template(template))) => (|| {
            let (at, x, z) = (at(0)?, template.size.x - 1, template.size.z - 1);
            let (x, z) = match super::end_city::rotation(arguments[2])? {
                Rotation::None => (0, 0),
                Rotation::Clockwise90 => (z, 0),
                Rotation::Rotate180 => (x, z),
                Rotation::CounterClockwise90 => (0, x),
            };
            Some(add(Object::Pos(at.x + x, at.y, at.z + z)))
        })(),
        ("StructurePlaceSettings", "<init>", _) => Some(part(Part::Settings(RefCell::new((Rotation::None, Vec::new()))))),
        ("StructurePlaceSettings", _, Some(Part::Settings(settings))) => (|| {
            match name {
                "setRotation" => settings.borrow_mut().0 = super::end_city::rotation(arguments[0])?,
                // The random of the placement, which places it.
                "setRandom" => {}
                "clearProcessors" => settings.borrow_mut().1.clear(),
                "addProcessor" => match &*read_part(arguments[0])? {
                    Part::Processors(list) => settings.borrow_mut().1.push(list.clone()),
                    _ => return None,
                },
                _ => return None,
            }
            Some(add(this?.clone()))
        })(),
        ("Holder", "value", Some(Part::Processors(_) | Part::Placed(..))) => Some(add(this?.clone())),
        // One processor stands for the whole list.
        ("StructureProcessorList", "list", Some(Part::Processors(_))) => (|| {
            let list = array_list()?;
            list_push(list, add(this?.clone()))?;
            Some(list)
        })(),
        ("StructureTemplate", "placeInWorld", Some(Part::Template(template))) => (|| {
            let (Object::GenLevel(region), Object::Random(random)) = (argument(arguments[0])?, argument(arguments[4])?) else {
                return None;
            };
            let settings = read_part(arguments[3])?;
            let Part::Settings(settings) = &*settings else { return None };
            let (rotation, lists) = &*settings.borrow();
            // SAFETY: as in `PlacedFeature.place`.
            let (region, random) = unsafe { (&mut *region, &mut *random) };
            place_template(region, random, template, at(1)?, *rotation, lists);
            Some(1)
        })(),
        ("StructureTemplatePool", "get.templates", Some(Part::Pool(_, added))) => {
            if added.get() == 0 {
                added.set(array_list()?);
            }
            Some(added.get())
        }
        ("StructureTemplatePool", "get.rawTemplates", Some(Part::Pool(..))) => array_list(),
        // The mod's last step: each time a building is in the list is one more of its weight.
        ("StructureTemplatePool", "set.rawTemplates", Some(Part::Pool(id, added))) => (|| {
            for word in read_list(added.get())? {
                let building = read_part(word)?;
                let Part::Building(building) = &*building else { return None };
                add_building(id, building)?;
            }
            added.set(0);
            Some(0)
        })(),
        (_, "instanceof", Some(part)) => Some(
            match part {
                Part::Normal(..) => matches!(class, "ClampedNormalInt" | "IntProvider"),
                Part::Provider(..) => {
                    matches!(class, "BlockStateProvider" | "SimpleStateProvider" | "RandomizedIntStateProvider")
                }
                Part::SimpleBlock => class == "Feature",
                Part::TagAt(..) => matches!(class, "BlockPredicate" | "BlockPredicateFilter" | "PlacementModifier"),
                Part::Placed(..) => matches!(class, "PlacedFeature" | "Holder"),
                Part::Template(_) => class == "StructureTemplate",
                Part::Settings(_) => class == "StructurePlaceSettings",
                Part::Processors(_) => matches!(class, "StructureProcessorList" | "StructureProcessor" | "Holder" | "Holder$Reference"),
                Part::Configured(..) => matches!(class, "ConfiguredFeature" | "Holder" | "Holder$Reference"),
                Part::Pool(..) => matches!(class, "StructureTemplatePool" | "StructurePoolAccessor"),
                Part::Building(..) => matches!(class, "SinglePoolElement" | "LegacySinglePoolElement" | "StructurePoolElement"),
            }
            .into(),
        ),
        _ => return None,
    };
    Some(answer)
}
