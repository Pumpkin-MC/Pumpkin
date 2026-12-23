//! Repurposed Structures 7.8.4's structure processors, which the host runs natively in the
//! engine's per-block and finalizing passes of custom processors. Ported from its sources
//! (LGPL-3.0); OpenSimplex2F is KdotJPG's public-domain noise.
//!
//! The engine places a piece into the chunk being generated only, which is what each processor's
//! `WorldGenRegion.getCenter` check keeps; reads and writes of a neighbouring chunk, which
//! vanilla's region allows, are skipped.
// shortcut: neighbouring-chunk reads and writes are skipped (vanilla's region has the 3x3
// chunks); upgrade if the engine's structure placer gets the neighbours.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
};

use pumpkin_data::{Block, BlockState, tag::Taggable};
use pumpkin_hybrid_compat::{
    Result,
    worldgen::repurposed_processors::{Direction, RepurposedProcessor},
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::{
    HeightMap,
    math::vector3::Vector3,
    random::{RandomImpl, hash_block_pos, legacy_rand::LegacyRand},
};
use pumpkin_world::generation::structure::template::{
    BlockPlacer, CustomBlock, CustomProcessing, FinalBlock, Finalize, StructureProcessor,
    install_custom_processing, load_processor_list, process_vanilla,
    processor::CustomProcessor,
};

use super::formations_processors::{block_of, pairs, with, with_properties_of};

type Blocks = HashSet<u16>;

/// A processor, compiled for the engine's blocks.
pub(super) enum Processor {
    Air(Blocks),
    BlockRemovalPost(Blocks),
    BottomPillar {
        list: String,
        length: i32,
        forced: bool,
    },
    StructureSurface {
        delegate: StructureProcessor,
        allow_void_sides: bool,
    },
    CloseOffAirSources(Vec<(&'static Block, i32)>),
    CloseOffFluidSources {
        blocks: Vec<(&'static Block, i32)>,
        ignore_down: bool,
        if_air_in_world: bool,
    },
    CoralAliveDead,
    EndGateway(Option<[i32; 3]>),
    FillEndPortalFrame(f32),
    FloodWithWater(i32),
    ForcePlaceMushroomBlocks,
    MineshaftSkyView,
    NoiseReplace {
        input: u16,
        output: &'static Block,
        threshold: f32,
        xz_scale: f32,
        y_scale: f32,
        noise: OnceLock<(i64, Box<OpenSimplex2F>)>,
    },
    PieceChanceReplace {
        input: u16,
        output: &'static BlockState,
        probability: f32,
        seed_addition: i32,
    },
    Pillar {
        triggers: HashMap<pumpkin_data::RawBlockStateId, &'static BlockState>,
        list: String,
        direction: Direction,
        original: Option<&'static BlockState>,
        length: i32,
        forced: bool,
    },
    PostProcessList(Vec<StructureProcessor>),
    RandomReplace {
        input: u16,
        output: Option<&'static Block>,
        outputs: Vec<&'static Block>,
        probability: f32,
    },
    RemoveFloatingBlocks,
    SpawnerRandomizing(Box<Spawner>),
    StructureVoid,
    SuperGravity {
        heightmap: HeightMap,
        offset: i32,
        ignore: Blocks,
        require_water_surface: bool,
    },
    TickBlocks,
    /// `ReplaceAirOnly` (`true`) and `ReplaceLiquidsOnly`, with the states they always place.
    ReplaceOnly(bool, HashSet<pumpkin_data::RawBlockStateId>),
    WaterlogWhenReplacingWater,
    WallVine(f32),
    CeilingVine(f32, &'static BlockState),
}

pub(super) struct Spawner {
    id: String,
    block_light: Option<(i32, i32)>,
    sky_light: Option<(i32, i32)>,
    delay: i32,
    max_nearby_entities: i32,
    max_spawn_delay: i32,
    min_spawn_delay: i32,
    required_player_range: i32,
    spawn_count: i32,
    spawn_range: i32,
    replacement: &'static BlockState,
}

/// The `rs_spawners` lists: mob ids and weights, by file id.
static SPAWNERS: OnceLock<HashMap<String, Vec<(String, f32)>>> = OnceLock::new();

thread_local! {
    /// For a feature's own settings: what `getProcessors().indexOf(this) + 1` adds to a
    /// processor's index in its list.
    static INDEX_BASE: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

/// Vanilla's `processBlockInfos` for a feature's template: each block through the list, then
/// each processor's `finalizeProcessing`. `index_base` is what `indexOf(this) + 1` adds to a
/// processor's place in the list, for the processors the settings hold before it. `piece` is
/// the world seed and the pool element's position, for a structure piece's template.
pub(super) fn process_infos(
    list: &[StructureProcessor],
    placer: &mut dyn BlockPlacer,
    mut blocks: Vec<FinalBlock>,
    rotation: pumpkin_data::Rotation,
    center: Option<&pumpkin_util::math::block_box::BlockBox>,
    index_base: i64,
    piece: Option<(i64, Vector3<i32>)>,
) -> Vec<FinalBlock> {
    let previous = INDEX_BASE.with(|cell| cell.replace(Some(index_base)));
    blocks.retain_mut(|block| {
        let (mut pos, mut state, mut nbt) = (block.pos, block.state, block.nbt.take());
        for (index, processor) in list.iter().enumerate() {
            let processed = match processor {
                StructureProcessor::Custom(custom) => match custom.0.downcast_ref::<Processor>() {
                    Some(own) => own.process(&mut CustomBlock {
                        index,
                        legacy: false,
                        template_pos: block.template_pos,
                        pos,
                        state,
                        nbt: &mut nbt,
                        rotation,
                        seed: piece.map_or(0, |(seed, _)| seed),
                        piece_pos: piece.map(|(_, pos)| pos),
                        chunk_box: center,
                        placer: &mut *placer,
                    }),
                    None => Some((pos, state)),
                },
                vanilla => process_vanilla(vanilla, placer, block.template_pos, pos, state, &mut nbt).map(|state| (pos, state)),
            };
            match processed {
                Some((new_pos, new_state)) => (pos, state) = (new_pos, new_state),
                None => return false,
            }
        }
        (block.pos, block.state, block.nbt) = (pos, state, nbt);
        true
    });
    for (index, processor) in list.iter().enumerate() {
        if let StructureProcessor::Custom(custom) = processor
            && let Some(own) = custom.0.downcast_ref::<Processor>()
        {
            own.finalize(&mut Finalize {
                index,
                legacy: false,
                blocks: &mut blocks,
                rotation,
                chunk_box: center,
                placer: &mut *placer,
            });
        }
    }
    INDEX_BASE.with(|cell| cell.set(previous));
    blocks
}

fn block(name: &str) -> Result<&'static Block> {
    Block::from_name(name).ok_or_else(|| format!("repurposed_structures: bloque {name} desconocido").into())
}

fn blocks(names: Vec<String>) -> Result<Blocks> {
    names.iter().map(|name| Ok(block(name)?.id.as_u16())).collect()
}

fn weighted(list: Vec<pumpkin_hybrid_compat::worldgen::repurposed_processors::WeightedBlock>) -> Result<Vec<(&'static Block, i32)>> {
    list.into_iter().map(|entry| Ok((block(&entry.block)?, entry.weight))).collect()
}

fn heightmap(name: &str) -> HeightMap {
    match name {
        "WORLD_SURFACE" => HeightMap::WorldSurface,
        "OCEAN_FLOOR_WG" => HeightMap::OceanFloorWg,
        "OCEAN_FLOOR" => HeightMap::OceanFloor,
        "MOTION_BLOCKING" => HeightMap::MotionBlocking,
        "MOTION_BLOCKING_NO_LEAVES" => HeightMap::MotionBlockingNoLeaves,
        _ => HeightMap::WorldSurfaceWg,
    }
}

/// The processor as the engine's custom one; `delegate` compiles nested processors.
pub(super) fn compile(
    processor: RepurposedProcessor,
    delegate: &dyn Fn(pumpkin_hybrid_compat::worldgen::jigsaw_resources::FabricProcessor) -> Result<StructureProcessor>,
) -> Result<StructureProcessor> {
    let state = super::material::block_state;
    let compiled = match processor {
        RepurposedProcessor::Air { ignore_block } => Processor::Air(blocks(ignore_block)?),
        RepurposedProcessor::BlockRemovalPost { remove_blocks } => Processor::BlockRemovalPost(blocks(remove_blocks)?),
        RepurposedProcessor::BottomPillar {
            pillar_processor_list,
            pillar_length,
            forced_placement,
        } => Processor::BottomPillar {
            list: pillar_processor_list,
            length: pillar_length,
            forced: forced_placement,
        },
        RepurposedProcessor::StructureSurface {
            delegate: inner,
            allow_void_sides,
        } => Processor::StructureSurface {
            delegate: delegate(*inner)?,
            allow_void_sides,
        },
        RepurposedProcessor::CloseOffAirSources {
            weighted_list_of_replacement_blocks,
        } => Processor::CloseOffAirSources(weighted(weighted_list_of_replacement_blocks)?),
        RepurposedProcessor::CloseOffFluidSources {
            weighted_list_of_replacement_blocks,
            ignore_down,
            if_air_in_world,
        } => Processor::CloseOffFluidSources {
            blocks: weighted(weighted_list_of_replacement_blocks)?,
            ignore_down,
            if_air_in_world,
        },
        RepurposedProcessor::CoralAliveDead {} => Processor::CoralAliveDead,
        RepurposedProcessor::EndGateway { exit_position } => Processor::EndGateway(exit_position),
        RepurposedProcessor::FillEndPortalFrame {
            probability_per_block,
        } => Processor::FillEndPortalFrame(probability_per_block),
        RepurposedProcessor::FloodWithWater { flood_level } => Processor::FloodWithWater(flood_level),
        RepurposedProcessor::ForcePlaceMushroomBlocks {} => Processor::ForcePlaceMushroomBlocks,
        RepurposedProcessor::MineshaftSkyView {} => Processor::MineshaftSkyView,
        RepurposedProcessor::NoiseReplace {
            input_block,
            output_block,
            threshold,
            xz_scale,
            y_scale,
        } => Processor::NoiseReplace {
            input: block(&input_block)?.id.as_u16(),
            output: block(&output_block)?,
            threshold,
            xz_scale,
            y_scale,
            noise: OnceLock::new(),
        },
        RepurposedProcessor::PieceChanceReplace {
            input_block,
            output_block,
            probability,
            seed_random_addition,
        } => Processor::PieceChanceReplace {
            input: block(&input_block)?.id.as_u16(),
            output: state(output_block)?,
            probability,
            seed_addition: seed_random_addition,
        },
        RepurposedProcessor::Pillar {
            pillar_trigger_and_replacements,
            pillar_processor_list,
            direction,
            original_replaced_block,
            pillar_length,
            forced_placement,
        } => Processor::Pillar {
            // `Collectors.toMap` throws on a repeated trigger.
            triggers: {
                let mut triggers = HashMap::new();
                for entry in pillar_trigger_and_replacements {
                    if triggers.insert(state(entry.trigger)?.id.as_raw(), state(entry.replacement)?).is_some() {
                        return Err("repurposed_structures: disparador de pilar repetido".into());
                    }
                }
                triggers
            },
            list: pillar_processor_list,
            direction,
            original: original_replaced_block.map(state).transpose()?,
            length: pillar_length,
            forced: forced_placement,
        },
        RepurposedProcessor::PostProcessList { delegates } => Processor::PostProcessList(
            delegates.into_iter().map(delegate).collect::<Result<_>>()?,
        ),
        RepurposedProcessor::RandomReplace {
            input_block,
            output_block,
            output_blocks,
            probability,
        } => Processor::RandomReplace {
            input: block(&input_block)?.id.as_u16(),
            output: output_block.as_deref().map(block).transpose()?,
            outputs: output_blocks.iter().map(|name| block(name)).collect::<Result<_>>()?,
            probability,
        },
        RepurposedProcessor::RemoveFloatingBlocks {} => Processor::RemoveFloatingBlocks,
        RepurposedProcessor::SpawnerRandomizing {
            rs_spawner_identifier,
            valid_block_light_level,
            valid_sky_light_level,
            delay,
            max_nearby_entities,
            max_spawn_delay,
            min_spawn_delay,
            required_player_range,
            spawn_count,
            spawn_range,
            spawner_replacement_block,
        } => Processor::SpawnerRandomizing(Box::new(Spawner {
            id: rs_spawner_identifier,
            block_light: valid_block_light_level.map(|range| (range.min_inclusive, range.max_inclusive)),
            sky_light: valid_sky_light_level.map(|range| (range.min_inclusive, range.max_inclusive)),
            delay,
            max_nearby_entities,
            max_spawn_delay,
            min_spawn_delay,
            required_player_range,
            spawn_count,
            spawn_range,
            replacement: state(spawner_replacement_block)?,
        })),
        RepurposedProcessor::StructureVoid {} => Processor::StructureVoid,
        RepurposedProcessor::SuperGravity {
            heightmap: map,
            offset,
            ignore_block,
            require_water_surface,
        } => Processor::SuperGravity {
            heightmap: heightmap(&map),
            offset,
            ignore: blocks(ignore_block)?,
            require_water_surface,
        },
        RepurposedProcessor::TickBlocks { .. } => Processor::TickBlocks,
        RepurposedProcessor::ReplaceAirOnly {
            blocks_to_always_place,
        } => Processor::ReplaceOnly(
            true,
            blocks_to_always_place.into_iter().map(|block| Ok(state(block)?.id.as_raw())).collect::<Result<_>>()?,
        ),
        RepurposedProcessor::ReplaceLiquidsOnly {
            blocks_to_always_place,
        } => Processor::ReplaceOnly(
            false,
            blocks_to_always_place.into_iter().map(|block| Ok(state(block)?.id.as_raw())).collect::<Result<_>>()?,
        ),
        RepurposedProcessor::WaterlogWhenReplacingWater {} => Processor::WaterlogWhenReplacingWater,
        RepurposedProcessor::WallVinePost { probability } => Processor::WallVine(probability),
        RepurposedProcessor::CeilingVinePost {
            probability,
            blockstate,
        } => Processor::CeilingVine(probability, state(blockstate)?),
    };
    ensure_installed()?;
    Ok(StructureProcessor::Custom(CustomProcessor(Arc::new(compiled))))
}

/// Loads the `rs_spawners` lists of the JARs with structures, as its data manager.
pub(super) fn install_spawners<'a>(jars: impl Iterator<Item = &'a std::path::Path>) -> Result<()> {
    let mut lists = HashMap::new();
    for jar in jars {
        for (path, text) in pumpkin_hybrid_compat::aot::dusk_config::read_data_json(jar, "rs_spawners")? {
            let (namespace, rest) = path.split_once('/').ok_or("rs_spawners sin namespace")?;
            let id = format!("{namespace}:{}", rest.strip_prefix("rs_spawners/").unwrap_or(rest).trim_end_matches(".json"));
            let json: serde_json::Value = serde_json::from_str(&text)?;
            let mut mobs = Vec::new();
            for mob in json["mobs"].as_array().ok_or("rs_spawners sin mobs")? {
                let name = mob["name"].as_str().ok_or("mob sin name")?.to_owned();
                #[allow(clippy::cast_possible_truncation)]
                let weight = mob["weight"].as_f64().unwrap_or(0.0) as f32;
                // `setEntityType` leaves an unknown mob out, as a weight of 0.
                if weight == 0.0 || pumpkin_data::entity::EntityType::from_name(name.strip_prefix("minecraft:").unwrap_or(&name)).is_none() {
                    continue;
                }
                if weight < 0.0 {
                    return Err(format!("{path}: {name} con peso negativo").into());
                }
                mobs.push((name, weight));
            }
            lists.insert(id, mobs);
        }
    }
    SPAWNERS.set(lists).map_err(|_| "rs_spawners ya cargados")?;
    Ok(())
}

static INSTALLED: OnceLock<()> = OnceLock::new();

pub(super) fn ensure_installed() -> Result<()> {
    if INSTALLED.get().is_some() {
        return Ok(());
    }
    install_custom_processing(CustomProcessing {
        block: Box::new(|custom, block| match custom.0.downcast_ref::<Processor>() {
            Some(processor) => processor.process(block),
            // Formations' act in their pre-pass.
            None => Some(super::code_structures::process(custom, block)),
        }),
        finalize: Box::new(|custom, finalize| {
            if let Some(processor) = custom.0.downcast_ref::<Processor>() {
                processor.finalize(finalize);
            }
        }),
    })?;
    INSTALLED.set(()).ok();
    Ok(())
}

fn id(state: &BlockState) -> u16 {
    block_of(state).id.as_u16()
}

fn is(state: &BlockState, block: &Block) -> bool {
    block_of(state).id == block.id
}

/// The fluid a state holds: `(water, source)`.
fn fluid(state: &BlockState) -> Option<(bool, bool)> {
    let block = block_of(state);
    let level = || {
        pairs(state)
            .iter()
            .find(|(key, _)| *key == "level")
            .is_some_and(|(_, value)| *value == "0")
    };
    if block.id == Block::WATER.id {
        return Some((true, level()));
    }
    if block.id == Block::LAVA.id {
        return Some((false, level()));
    }
    if state.is_waterlogged()
        || [Block::BUBBLE_COLUMN.id, Block::KELP.id, Block::KELP_PLANT.id, Block::SEAGRASS.id, Block::TALL_SEAGRASS.id]
            .contains(&block.id)
    {
        return Some((true, true));
    }
    None
}

fn in_chunk(block: &CustomBlock<'_>, pos: Vector3<i32>) -> bool {
    block
        .chunk_box
        .is_none_or(|bounds| pos.x >> 4 == bounds.min.x >> 4 && pos.z >> 4 == bounds.min.z >> 4)
}

fn in_height(placer: &dyn BlockPlacer, y: i32) -> bool {
    placer.y_range().is_none_or(|(min, max)| y >= min && y < max)
}

fn get(placer: &dyn BlockPlacer, pos: Vector3<i32>) -> &'static BlockState {
    BlockState::from_id(placer.get_block_state(&pos))
}

/// `StructurePlaceSettings.getRandom(pos)`: the block's own random.
fn random_at(pos: Vector3<i32>) -> LegacyRand {
    LegacyRand::from_seed(hash_block_pos(pos.x, pos.y, pos.z) as u64)
}

/// `GeneralUtils.getRandomEntry`.
fn random_entry<T: Copy>(list: &[(T, i32)], random: &mut impl RandomImpl) -> T {
    let total: f64 = list.iter().map(|(_, weight)| f64::from(*weight)).sum();
    let mut picked = f64::from(random.next_f32()) * total;
    let mut index = 0;
    while index < list.len() - 1 {
        picked -= f64::from(list[index].1);
        if picked <= 0.0 {
            break;
        }
        index += 1;
    }
    list[index].0
}

fn offset(pos: Vector3<i32>, direction: pumpkin_util::BlockDirection) -> Vector3<i32> {
    let step = direction.to_vector();
    Vector3::new(pos.x + step.x, pos.y + step.y, pos.z + step.z)
}

/// The horizontal sides in `Direction.Plane.HORIZONTAL` order, their opposite and the vine's
/// face property toward them.
const HORIZONTAL: [(pumpkin_util::BlockDirection, pumpkin_data::BlockDirection, &str); 4] = [
    (pumpkin_util::BlockDirection::North, pumpkin_data::BlockDirection::South, "north"),
    (pumpkin_util::BlockDirection::East, pumpkin_data::BlockDirection::West, "east"),
    (pumpkin_util::BlockDirection::South, pumpkin_data::BlockDirection::North, "south"),
    (pumpkin_util::BlockDirection::West, pumpkin_data::BlockDirection::East, "west"),
];

const DIRECTIONS: [pumpkin_util::BlockDirection; 6] = [
    pumpkin_util::BlockDirection::Down,
    pumpkin_util::BlockDirection::Up,
    pumpkin_util::BlockDirection::North,
    pumpkin_util::BlockDirection::South,
    pumpkin_util::BlockDirection::West,
    pumpkin_util::BlockDirection::East,
];

/// `GeneralUtils.getFirstLandYFromPos`.
fn first_land(placer: &dyn BlockPlacer, pos: Vector3<i32>) -> i32 {
    let min = placer.y_range().map_or(i32::MIN, |(min, _)| min);
    let mut y = pos.y;
    loop {
        let state = get(placer, Vector3::new(pos.x, y, pos.z));
        let replaceable = state.is_air() || fluid(state).is_some() || replaceable_by_trees(state);
        if !(y >= min && replaceable) {
            return y;
        }
        y -= 1;
    }
}

fn replaceable_by_trees(state: &BlockState) -> bool {
    block_of(state)
        .is_tagged_with("minecraft:replaceable_by_trees")
        .unwrap_or(false)
}

/// Whether a pillar may replace `state`.
fn pillar_spot(state: &BlockState, forced: bool) -> bool {
    (forced && block_of(state).hardness >= 0.0) || !state.can_occlude()
}

fn distance_below(a: Vector3<i32>, b: Vector3<i32>, length: i32) -> bool {
    let (dx, dy, dz) = (f64::from(a.x - b.x), f64::from(a.y - b.y), f64::from(a.z - b.z));
    dx * dx + dy * dy + dz * dz < f64::from(length) * f64::from(length)
}

/// The placement facts a nested processor gets from the block that started it.
#[derive(Clone, Copy)]
struct Context<'a> {
    legacy: bool,
    rotation: pumpkin_data::Rotation,
    seed: i64,
    piece_pos: Option<Vector3<i32>>,
    chunk_box: Option<&'a pumpkin_util::math::block_box::BlockBox>,
}

impl<'a> Context<'a> {
    fn of(block: &CustomBlock<'a>) -> Self {
        Self {
            legacy: block.legacy,
            rotation: block.rotation,
            seed: block.seed,
            piece_pos: block.piece_pos,
            chunk_box: block.chunk_box,
        }
    }
}

/// A pillar block through the pillar's processor list, as the processors give it to
/// `processBlock` with no index of their own.
fn pillar_block(
    list: &str,
    placer: &mut dyn BlockPlacer,
    template: Context<'_>,
    pos: Vector3<i32>,
    state: &'static BlockState,
) -> Option<&'static BlockState> {
    if list == "minecraft:empty" {
        return Some(state);
    }
    let processors = load_processor_list(list);
    let (mut pos, mut state, mut nbt) = (pos, state, None);
    for processor in processors.iter() {
        match processor {
            StructureProcessor::Custom(custom) => {
                let Some(processor) = custom.0.downcast_ref::<Processor>() else {
                    continue;
                };
                let mut nested = CustomBlock {
                    index: usize::MAX,
                    legacy: template.legacy,
                    template_pos: pos,
                    pos,
                    state,
                    nbt: &mut nbt,
                    rotation: template.rotation,
                    seed: template.seed,
                    piece_pos: template.piece_pos,
                    chunk_box: template.chunk_box,
                    placer: &mut *placer,
                };
                (pos, state) = processor.process(&mut nested)?;
            }
            // shortcut: the pillar block's own position stands for its template-relative one
            // (`current - worldPos + referencePos`), which only the piece-origin rule test reads.
            vanilla => state = process_vanilla(vanilla, placer, pos, pos, state, &mut nbt)?,
        }
    }
    Some(state)
}

impl Processor {
    /// `processBlock`: the block's new position and state, or `None` to drop it.
    #[allow(clippy::too_many_lines)]
    fn process(&self, block: &mut CustomBlock<'_>) -> Option<(Vector3<i32>, &'static BlockState)> {
        let (pos, state) = (block.pos, block.state);
        let context = Context::of(block);
        let same = Some((pos, state));
        match self {
            Self::StructureVoid => (!is(state, &Block::STRUCTURE_VOID)).then_some((pos, state)),
            Self::Air(ignore) => {
                if state.is_air() && in_chunk(block, pos) && in_height(block.placer, pos.y) && !ignore.contains(&id(get(block.placer, pos))) {
                    block.placer.set_block_state(&pos, state);
                }
                same
            }
            Self::BottomPillar { list, length, forced } => {
                if block.template_pos.y != 0 || !in_chunk(block, pos) {
                    return same;
                }
                let min = block.placer.y_range().map_or(i32::MIN, |(min, _)| min);
                let mut terrain = i32::MIN;
                if !forced {
                    terrain = first_land(block.placer, pos);
                    if terrain <= min && length + 2 >= pos.y - min {
                        return same;
                    }
                }
                let valid = |placer: &dyn BlockPlacer, at: Vector3<i32>| {
                    pillar_spot(get(placer, at), *forced) && in_height(placer, at.y) && distance_below(at, pos, *length)
                };
                let mut current = Vector3::new(pos.x, pos.y - 1, pos.z);
                let mut layer = valid(block.placer, current);
                let mut skip_initial = valid(block.placer, Vector3::new(pos.x, pos.y - 2, pos.z));
                while skip_initial || layer {
                    skip_initial = false;
                    if let Some(placed) = pillar_block(list, block.placer, context, current, state) {
                        block.placer.set_block_state(&current, placed);
                    }
                    current.y -= 1;
                    layer = valid(block.placer, current);
                }
                let _ = terrain;
                same
            }
            Self::Pillar { triggers, list, direction, original, length, forced } => {
                let Some(&replacement) = triggers.get(&state.id.as_raw()) else {
                    return same;
                };
                let original = original.unwrap_or(replacement);
                let result = (!is(original, &Block::STRUCTURE_VOID)).then_some((pos, original));
                if !in_chunk(block, pos) {
                    return result;
                }
                let min = block.placer.y_range().map_or(i32::MIN, |(min, _)| min);
                let mut terrain = i32::MIN;
                if *direction == Direction::Down && !forced {
                    terrain = first_land(block.placer, pos);
                    if terrain <= min && length + 2 >= pos.y - min {
                        return result;
                    }
                }
                let step = match direction {
                    Direction::Down => pumpkin_util::BlockDirection::Down,
                    Direction::Up => pumpkin_util::BlockDirection::Up,
                    Direction::North => pumpkin_util::BlockDirection::North,
                    Direction::South => pumpkin_util::BlockDirection::South,
                    Direction::West => pumpkin_util::BlockDirection::West,
                    Direction::East => pumpkin_util::BlockDirection::East,
                };
                // The loop reads below the block first, then each position it moves to.
                let mut current = pos;
                let mut reading = Vector3::new(pos.x, pos.y - 1, pos.z);
                while pillar_spot(get(block.placer, reading), *forced) {
                    if (!forced && current.y < terrain) || !in_height(block.placer, current.y) || !distance_below(current, pos, *length) {
                        break;
                    }
                    if in_chunk(block, current)
                        && let Some(placed) = pillar_block(list, block.placer, context, current, replacement)
                    {
                        block.placer.set_block_state(&current, placed);
                    }
                    current = offset(current, step);
                    reading = current;
                }
                result
            }
            Self::CloseOffFluidSources { blocks, ignore_down, if_air_in_world } => {
                if is(state, &Block::STRUCTURE_VOID) || fluid(state).is_some() || !in_chunk(block, pos) {
                    return same;
                }
                if !state.is_full_cube() || !(state.is_solid() && !is(state, &Block::COBWEB) && !is(state, &Block::BAMBOO_SAPLING)) {
                    if *if_air_in_world && !get(block.placer, pos).is_air() {
                        return same;
                    }
                    for direction in DIRECTIONS {
                        if *ignore_down && direction == pumpkin_util::BlockDirection::Down {
                            continue;
                        }
                        let side = offset(pos, direction);
                        if !in_height(block.placer, side.y) || !in_chunk(block, side) {
                            continue;
                        }
                        if fluid(get(block.placer, side)).is_some_and(|(_, source)| source) {
                            let replacement = random_entry(blocks, &mut random_at(pos));
                            block.placer.set_block_state(&side, replacement.default_state);
                        }
                    }
                }
                same
            }
            Self::CloseOffAirSources(blocks) => {
                let Some((water, _)) = fluid(state) else {
                    return same;
                };
                if !in_chunk(block, pos) {
                    return same;
                }
                for direction in DIRECTIONS {
                    let side = offset(pos, direction);
                    if !in_height(block.placer, side.y) || !in_chunk(block, side) {
                        continue;
                    }
                    let neighbour = get(block.placer, side);
                    let liquid_block = is(neighbour, &Block::WATER) || is(neighbour, &Block::LAVA);
                    let other_fluid = fluid(neighbour).is_some_and(|(neighbour_water, _)| neighbour_water != water);
                    if neighbour.is_air() || (liquid_block && other_fluid) {
                        let replacement = if blocks.len() == 1 { blocks[0].0 } else { random_entry(blocks, &mut random_at(pos)) };
                        block.placer.set_block_state(&side, replacement.default_state);
                    }
                }
                same
            }
            Self::CoralAliveDead => {
                let Some(dead) = dead_coral(block_of(state).name) else {
                    return same;
                };
                let biome = block.placer.biome_at(&pos).and_then(pumpkin_data::biome_registry::by_id);
                let (namespace, path, temperature) = biome.map_or(("minecraft", "plains", 0.8), |biome| {
                    let (namespace, path) = biome.registry_id.split_once(':').unwrap_or(("minecraft", biome.registry_id));
                    (namespace, path, biome.weather.base_temperature())
                });
                let vanilla = namespace == "minecraft";
                let named = |words: &[&str]| words.iter().any(|word| path.contains(word));
                let dead_state = || with_properties_of(Block::from_name(dead).unwrap_or(block_of(state)), state);
                if named(&["hot", "tropic", "warm", "cold", "chilly", "frozen", "snow", "ice", "frost"])
                    && (vanilla || !(temperature >= 0.5) || !(temperature < 0.9))
                {
                    if named(&["cold", "chilly"]) || (!vanilla && (0.0..0.5).contains(&temperature)) {
                        return Some((pos, dead_state()));
                    }
                    if named(&["frozen", "snow", "ice", "frost"]) || (!vanilla && temperature < 0.0) {
                        return Some((pos, dead_state()));
                    }
                } else if random_at(pos).next_f32() < 0.5 {
                    return Some((pos, dead_state()));
                }
                same
            }
            Self::EndGateway(exit) => {
                if !is(state, &Block::END_GATEWAY) {
                    return same;
                }
                let exit = exit.unwrap_or_else(|| {
                    // The chunk's origin column, with an obsidian floor when it has no ground.
                    let origin = block.chunk_box.map_or(Vector3::new(0, 0, 0), |bounds| Vector3::new(bounds.min.x, 0, bounds.min.z));
                    let (min, max) = block.placer.y_range().unwrap_or((0, 256));
                    let mut terrain = block.placer.get_height(HeightMap::MotionBlocking, origin.x, origin.z).unwrap_or(min);
                    if terrain <= min || terrain >= max {
                        terrain = min + 1;
                        block.placer.set_block_state(&Vector3::new(origin.x, min, origin.z), Block::OBSIDIAN.default_state);
                    }
                    [0, terrain, 0]
                });
                let nbt = block.nbt.get_or_insert_with(NbtCompound::new);
                nbt.put("exit_portal", NbtTag::IntArray(exit.to_vec()));
                same
            }
            Self::FillEndPortalFrame(probability) => {
                if !is(state, &Block::END_PORTAL_FRAME) {
                    return same;
                }
                let eye = random_at(pos).next_f32() < *probability;
                Some((pos, with(state, "eye", if eye { "true" } else { "false" })))
            }
            Self::FloodWithWater(level) => {
                if fluid(state).is_some_and(|(water, _)| water) {
                    return same;
                }
                if !in_chunk(block, pos) || pos.y > *level {
                    return same;
                }
                let replaceable = state.is_air()
                    || block_of(state).is_tagged_with("minecraft:flower_pots").unwrap_or(false)
                    || block_of(state).is_tagged_with("minecraft:buttons").unwrap_or(false)
                    || (state.replaceable() && fluid(state).is_none());
                let flooded = if replaceable || is_bush(state) {
                    Block::WATER.default_state
                } else if let Some(waterlogged) = state.set_waterlogged(true) {
                    waterlogged
                } else {
                    return same;
                };
                for direction in DIRECTIONS {
                    if direction == pumpkin_util::BlockDirection::Up {
                        continue;
                    }
                    let side = offset(pos, direction);
                    if !in_chunk(block, side) {
                        continue;
                    }
                    let neighbour = get(block.placer, side);
                    if !neighbour.can_occlude() && fluid(neighbour).is_none() {
                        block.placer.set_block_state(&side, Block::CRACKED_STONE_BRICKS.default_state);
                    }
                }
                // shortcut: the water's scheduled tick is not kept; generated fluids do not tick
                // in Pumpkin yet.
                Some((pos, flooded))
            }
            Self::ForcePlaceMushroomBlocks => {
                if [Block::BROWN_MUSHROOM_BLOCK.id, Block::RED_MUSHROOM_BLOCK.id, Block::MUSHROOM_STEM.id].contains(&block_of(state).id) {
                    if in_chunk(block, pos) {
                        block.placer.set_block_state(&pos, state);
                    }
                    return None;
                }
                same
            }
            Self::MineshaftSkyView => {
                if is(state, &Block::RAIL) && get(block.placer, Vector3::new(pos.x, pos.y - 1, pos.z)).can_occlude() {
                    let water = fluid(get(block.placer, pos)).is_some_and(|(water, _)| water);
                    return Some((pos, with(state, "waterlogged", if water { "true" } else { "false" })));
                }
                let floor = block.placer.get_height(HeightMap::OceanFloorWg, pos.x, pos.z).unwrap_or(i32::MIN);
                (pos.y < floor).then_some((pos, state))
            }
            Self::NoiseReplace { input, output, threshold, xz_scale, y_scale, noise } => {
                if id(state) != *input {
                    return same;
                }
                let (_, generator) = noise.get_or_init(|| (block.seed, Box::new(OpenSimplex2F::new(block.seed))));
                let value = generator.noise3_classic(
                    f64::from(pos.x as f32 * xz_scale),
                    f64::from(pos.y as f32 * y_scale),
                    f64::from(pos.z as f32 * xz_scale),
                );
                if value / 2.0 + 0.5 < f64::from(*threshold) {
                    return Some((pos, with_properties_of(output, state)));
                }
                same
            }
            Self::PieceChanceReplace { input, output, probability, seed_addition } => {
                if id(state) != *input {
                    return same;
                }
                // `getRandom(position.above(n))`: the pool element's position.
                let at = block.piece_pos.unwrap_or(block.template_pos);
                if random_at(Vector3::new(at.x, at.y + seed_addition, at.z)).next_f32() < *probability {
                    *block.nbt = None;
                    return Some((pos, output));
                }
                same
            }
            Self::RandomReplace { input, output, outputs, probability } => {
                if id(state) != *input {
                    return same;
                }
                // `getProcessors().indexOf(this) + 1`: the block ignore and the jigsaw
                // replacement come before the list, the legacy ignore after it.
                let offset = if block.index == usize::MAX {
                    0
                } else if let Some(base) = INDEX_BASE.with(std::cell::Cell::get) {
                    block.index as i64 + base
                } else {
                    block.index as i64 + if block.legacy { 2 } else { 3 }
                };
                let long = pos_as_long(pos);
                let mut random = LegacyRand::from_seed(long.wrapping_mul(long).wrapping_mul(offset) as u64);
                if random.next_f32() < *probability {
                    if let Some(output) = output {
                        return Some((pos, with_properties_of(output, state)));
                    }
                    if !outputs.is_empty() {
                        let picked = outputs[random.next_bounded_i32(outputs.len() as i32) as usize];
                        return Some((pos, with_properties_of(picked, state)));
                    }
                }
                same
            }
            Self::RemoveFloatingBlocks => {
                if !in_chunk(block, pos) || !(state.is_air() || fluid(state).is_some()) {
                    return same;
                }
                block.placer.set_block_state(&pos, state);
                let top = block.placer.y_range().map_or(i32::MAX, |(_, max)| max);
                let mut above = Vector3::new(pos.x, pos.y + 1, pos.z);
                while above.y < top && !survives(block.placer, above) {
                    block.placer.set_block_state(&above, state);
                    above.y += 1;
                }
                for direction in [
                    pumpkin_util::BlockDirection::North,
                    pumpkin_util::BlockDirection::East,
                    pumpkin_util::BlockDirection::South,
                    pumpkin_util::BlockDirection::West,
                ] {
                    let side = offset(pos, direction);
                    if in_chunk(block, side) && !survives(block.placer, side) {
                        block.placer.set_block_state(&side, state);
                    }
                }
                same
            }
            Self::SpawnerRandomizing(spawner) => {
                if !is(state, &Block::SPAWNER) {
                    return same;
                }
                match spawner.nbt(&mut random_at(pos)) {
                    Some(nbt) => {
                        *block.nbt = Some(nbt);
                        same
                    }
                    None => {
                        *block.nbt = None;
                        Some((pos, spawner.replacement))
                    }
                }
            }
            // Its `processBlock` takes the 1.20 parameters, which 26.3's interface no longer has, so
            // the default one runs and leaves the block as it is.
            Self::SuperGravity { .. } => same,
            Self::ReplaceOnly(air, always) => {
                if always.contains(&state.id.as_raw()) {
                    return same;
                }
                let world = get(block.placer, pos);
                let above = get(block.placer, Vector3::new(pos.x, pos.y + 1, pos.z));
                let replaced = if *air { world.is_air() } else { fluid(world).is_some() };
                if (replaced && !state.has_block_entity() && !above.has_block_entity()) || world.has_block_entity() {
                    *block.nbt = None;
                    return Some((pos, world));
                }
                same
            }
            Self::WaterlogWhenReplacingWater => {
                if !pairs(state).iter().any(|(key, _)| *key == "waterlogged") || !in_chunk(block, pos) {
                    return same;
                }
                let water = fluid(get(block.placer, pos)).is_some_and(|(water, _)| water);
                // shortcut: the block's scheduled tick is not kept, as for the other processors.
                Some((pos, with(state, "waterlogged", if water { "true" } else { "false" })))
            }
            Self::WallVine(probability) => {
                if !state.is_air() {
                    return same;
                }
                let mut random = random_at(pos);
                if random.next_f32() < *probability && get(block.placer, pos).is_air() {
                    for (facing, opposite, face) in HORIZONTAL {
                        let side = offset(pos, facing);
                        if !in_chunk(block, side) {
                            continue;
                        }
                        let wall = get(block.placer, side);
                        if !is(wall, &Block::SPAWNER) && wall.is_side_solid(opposite) {
                            if in_chunk(block, pos) {
                                block.placer.set_block_state(&pos, with(Block::VINE.default_state, face, "true"));
                            }
                            break;
                        }
                    }
                }
                same
            }
            Self::CeilingVine(probability, hung) => {
                if !state.is_air() || !in_chunk(block, pos) {
                    return same;
                }
                let long = pos_as_long(pos);
                let mut random = LegacyRand::from_seed(long.wrapping_mul(i64::from(pos.y)) as u64);
                let above = get(block.placer, Vector3::new(pos.x, pos.y + 1, pos.z));
                if random.next_f32() < *probability
                    && get(block.placer, pos).is_air()
                    && above.is_side_solid(pumpkin_data::BlockDirection::Down)
                {
                    // shortcut: vanilla shuffles the sides with an unseeded random, so Fabric's choice
                    // is not reproducible; the sides are tried in a fixed order.
                    for (facing, _, face) in HORIZONTAL {
                        let side = offset(pos, facing);
                        if !in_chunk(block, side) || get(block.placer, side).can_occlude() {
                            continue;
                        }
                        block.placer.set_block_state(&side, hung);
                        let vine = with(with(Block::VINE.default_state, face, "true"), "up", "true");
                        block.placer.set_block_state(&pos, vine);
                        let vine = with(vine, "up", "false");
                        let mut cursor = pos;
                        for _ in random.next_bounded_i32(4)..3 {
                            cursor.y -= 1;
                            if !get(block.placer, cursor).is_air() {
                                return same;
                            }
                            block.placer.set_block_state(&cursor, vine);
                        }
                        break;
                    }
                }
                same
            }
            // shortcut: the scheduled tick is not kept; Pumpkin's generation keeps no ticks for
            // structure blocks yet.
            Self::TickBlocks | Self::BlockRemovalPost(_) | Self::StructureSurface { .. } | Self::PostProcessList(_) => same,
        }
    }

    /// `finalizeProcessing`.
    fn finalize(&self, finalize: &mut Finalize<'_>) {
        let placement = Placement {
            legacy: finalize.legacy,
            rotation: finalize.rotation,
            chunk_box: finalize.chunk_box,
        };
        match self {
            Self::BlockRemovalPost(remove) => finalize.blocks.retain(|block| !remove.contains(&id(block.state))),
            Self::PostProcessList(delegates) => {
                for block in finalize.blocks.iter_mut() {
                    let (mut pos, mut state, mut nbt) = (block.pos, block.state, block.nbt.clone());
                    let mut kept = true;
                    for delegate in delegates {
                        match run(delegate, &mut *finalize.placer, placement, block.template_pos, pos, state, &mut nbt) {
                            Some((new_pos, new_state)) => (pos, state) = (new_pos, new_state),
                            None => {
                                kept = false;
                                break;
                            }
                        }
                    }
                    if kept {
                        (block.pos, block.state, block.nbt) = (pos, state, nbt);
                    }
                }
            }
            Self::StructureSurface { delegate, allow_void_sides } => {
                let inside = |pos: Vector3<i32>| finalize.chunk_box.is_none_or(|bounds| bounds.contains_pos(&pos));
                let by_pos: HashMap<(i32, i32, i32), usize> = finalize
                    .blocks
                    .iter()
                    .enumerate()
                    .filter(|(_, block)| inside(block.pos))
                    .map(|(index, block)| ((block.pos.x, block.pos.y, block.pos.z), index))
                    .collect();
                // shortcut: vanilla shuffles the positions with an unseeded random, so its order
                // is not reproducible; the delegate's result does not depend on it.
                let mut order: Vec<usize> = by_pos.values().copied().collect();
                order.sort_unstable();
                for index in order {
                    let current = &finalize.blocks[index];
                    if current.state.is_air() || fluid(current.state).is_some() {
                        continue;
                    }
                    let (pos, template_pos) = (current.pos, current.template_pos);
                    let below = (pos.x, pos.y - 1, pos.z);
                    let above = (pos.x, pos.y + 1, pos.z);
                    if !(*allow_void_sides || pos.y - 1 >= 0) || !(*allow_void_sides || (by_pos.contains_key(&below) && by_pos.contains_key(&above))) {
                        continue;
                    }
                    let below_state = by_pos.get(&below).map_or(Block::STONE.default_state, |&i| finalize.blocks[i].state);
                    let above_state = by_pos.get(&above).map_or(Block::AIR.default_state, |&i| finalize.blocks[i].state);
                    if below_state.can_occlude()
                        && !is(below_state, &Block::JIGSAW)
                        && (!above_state.can_occlude() || is(above_state, &Block::JIGSAW))
                    {
                        let mut nbt = finalize.blocks[index].nbt.clone();
                        let state = finalize.blocks[index].state;
                        if let Some((new_pos, new_state)) = run(delegate, &mut *finalize.placer, placement, template_pos, pos, state, &mut nbt) {
                            let block = &mut finalize.blocks[index];
                            (block.pos, block.state, block.nbt) = (new_pos, new_state, nbt);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// What a delegate of a finalizing processor sees of the placement.
#[derive(Clone, Copy)]
struct Placement<'a> {
    legacy: bool,
    rotation: pumpkin_data::Rotation,
    chunk_box: Option<&'a pumpkin_util::math::block_box::BlockBox>,
}

/// A delegate processor on one finalized block.
fn run(
    processor: &StructureProcessor,
    placer: &mut dyn BlockPlacer,
    finalize: Placement<'_>,
    template_pos: Vector3<i32>,
    pos: Vector3<i32>,
    state: &'static BlockState,
    nbt: &mut Option<NbtCompound>,
) -> Option<(Vector3<i32>, &'static BlockState)> {
    match processor {
        StructureProcessor::Custom(custom) => {
            let processor = custom.0.downcast_ref::<Processor>()?;
            processor.process(&mut CustomBlock {
                index: usize::MAX,
                legacy: finalize.legacy,
                template_pos,
                pos,
                state,
                nbt,
                rotation: finalize.rotation,
                seed: 0,
                piece_pos: None,
                chunk_box: finalize.chunk_box,
                placer,
            })
        }
        vanilla => process_vanilla(vanilla, placer, template_pos, pos, state, nbt).map(|state| (pos, state)),
    }
}

/// `BlockPos.asLong`.
fn pos_as_long(pos: Vector3<i32>) -> i64 {
    ((i64::from(pos.x) & 0x3FF_FFFF) << 38) | ((i64::from(pos.z) & 0x3FF_FFFF) << 12) | (i64::from(pos.y) & 0xFFF)
}

fn is_bush(state: &BlockState) -> bool {
    // `BushBlock`'s subclasses in 26.3: plants that need dirt below.
    matches!(
        block_of(state).name,
        "short_grass" | "fern" | "dead_bush" | "short_dry_grass" | "tall_dry_grass" | "bush" | "firefly_bush"
    )
}

/// `canSurvive` for the blocks a floating-block pass can meet: those that need support below.
// shortcut: only support from below is checked (plants, carpets, rails, snow, torches standing);
// wall-attached blocks count as surviving. Upgrade with the engine's placement rules.
fn survives(placer: &dyn BlockPlacer, pos: Vector3<i32>) -> bool {
    let state = get(placer, pos);
    let name = block_of(state).name;
    let needs_floor = state.replaceable() && !state.is_air() && fluid(state).is_none()
        || name.ends_with("_carpet")
        || name.ends_with("rail")
        || name == "torch"
        || name.ends_with("_pressure_plate")
        || name.ends_with("_sapling")
        || name.ends_with("_flower") || name.ends_with("_tulip");
    if !needs_floor {
        return true;
    }
    let below = get(placer, Vector3::new(pos.x, pos.y - 1, pos.z));
    below.is_side_solid(pumpkin_data::BlockDirection::Up)
}

fn dead_coral(name: &str) -> Option<&'static str> {
    Some(match name {
        "brain_coral" => "dead_brain_coral",
        "fire_coral" => "dead_fire_coral",
        "bubble_coral" => "dead_bubble_coral",
        "horn_coral" => "dead_horn_coral",
        "tube_coral" => "dead_tube_coral",
        "brain_coral_fan" => "dead_brain_coral_fan",
        "fire_coral_fan" => "dead_fire_coral_fan",
        "bubble_coral_fan" => "dead_bubble_coral_fan",
        "horn_coral_fan" => "dead_horn_coral_fan",
        "tube_coral_fan" => "dead_tube_coral_fan",
        "brain_coral_wall_fan" => "dead_brain_coral_wall_fan",
        "fire_coral_wall_fan" => "dead_fire_coral_wall_fan",
        "bubble_coral_wall_fan" => "dead_bubble_coral_wall_fan",
        "horn_coral_wall_fan" => "dead_horn_coral_wall_fan",
        "tube_coral_wall_fan" => "dead_tube_coral_wall_fan",
        "brain_coral_block" => "dead_brain_coral_block",
        "fire_coral_block" => "dead_fire_coral_block",
        "bubble_coral_block" => "dead_bubble_coral_block",
        "horn_coral_block" => "dead_horn_coral_block",
        "tube_coral_block" => "dead_tube_coral_block",
        _ => return None,
    })
}

impl Spawner {
    /// `SetMobSpawnerEntity`.
    fn nbt(&self, random: &mut LegacyRand) -> Option<NbtCompound> {
        let entity = self.mob(random)?;
        let mut compound = NbtCompound::new();
        #[allow(clippy::cast_possible_truncation)]
        for (key, value) in [
            ("Delay", self.delay),
            ("MinSpawnDelay", self.min_spawn_delay),
            ("MaxSpawnDelay", self.max_spawn_delay),
            ("SpawnCount", self.spawn_count),
            ("MaxNearbyEntities", self.max_nearby_entities),
            ("RequiredPlayerRange", self.required_player_range),
            ("SpawnRange", self.spawn_range),
        ] {
            compound.put_short(key, value as i16);
        }
        let entity_tag = || {
            let mut tag = NbtCompound::new();
            tag.put_string("id", entity.clone());
            tag
        };
        let mut potential = NbtCompound::new();
        potential.put("entity", NbtTag::Compound(entity_tag()));
        let mut spawn_data = NbtCompound::new();
        if self.block_light.is_some() || self.sky_light.is_some() {
            let mut rules = NbtCompound::new();
            if let Some((min, max)) = self.block_light {
                let mut tag = NbtCompound::new();
                tag.put_int("min_inclusive", min);
                tag.put_int("max_inclusive", max);
                rules.put("block_light_limit", NbtTag::Compound(tag));
            }
            if let Some((min, max)) = self.sky_light {
                let mut tag = NbtCompound::new();
                tag.put_int("min_inclusive", min);
                tag.put_int("max_exclusive", max);
                rules.put("sky_light_limit", NbtTag::Compound(tag));
            }
            potential.put("custom_spawn_rules", NbtTag::Compound(rules.clone()));
            spawn_data.put("custom_spawn_rules", NbtTag::Compound(rules));
        }
        let mut entry = NbtCompound::new();
        entry.put("data", NbtTag::Compound(potential));
        entry.put_int("weight", 1);
        compound.put_list("SpawnPotentials", vec![NbtTag::Compound(entry)]);
        spawn_data.put("entity", NbtTag::Compound(entity_tag()));
        compound.put("SpawnData", NbtTag::Compound(spawn_data));
        Some(compound)
    }

    fn mob(&self, random: &mut LegacyRand) -> Option<String> {
        spawner_mob(&self.id, random)
    }
}

/// `MobSpawnerManager.getSpawnerMob`.
pub(super) fn spawner_mob(id: &str, random: &mut impl RandomImpl) -> Option<String> {
    {
        let Some(mobs) = SPAWNERS.get().and_then(|all| all.get(id)) else {
            // The manager logs and picks one of the dungeon's mobs.
            const DUNGEON: [&str; 4] = ["minecraft:skeleton", "minecraft:zombie", "minecraft:zombie", "minecraft:spider"];
            return Some(DUNGEON[random.next_bounded_i32(4) as usize].to_owned());
        };
        let total: f32 = mobs.iter().map(|(_, weight)| weight).sum();
        if total == 0.0 {
            return None;
        }
        let mut picked = random.next_f32() * total;
        for (name, weight) in mobs {
            picked -= weight;
            if picked <= 0.0 {
                return Some(name.clone());
            }
        }
        Some("minecraft:pig".to_owned())
    }
}

/// KdotJPG's OpenSimplex2F, the 3D classic noise Repurposed Structures uses.
pub(super) struct OpenSimplex2F {
    perm: Vec<u16>,
    perm_grad3: Vec<[f64; 3]>,
}

struct Lattice {
    d: [f64; 3],
    v: [i32; 3],
    failure: Option<usize>,
    success: Option<usize>,
}

const N3: f64 = 0.030_485_933_181_293_584;

fn lookup_3d() -> &'static [Vec<Lattice>; 8] {
    static LOOKUP: OnceLock<[Vec<Lattice>; 8]> = OnceLock::new();
    LOOKUP.get_or_init(|| {
        std::array::from_fn(|i| {
            let (i1, j1, k1) = ((i & 1) as i32, ((i >> 1) & 1) as i32, ((i >> 2) & 1) as i32);
            let (i2, j2, k2) = (i1 ^ 1, j1 ^ 1, k1 ^ 1);
            let point = |x: i32, y: i32, z: i32, lattice: i32, failure, success| Lattice {
                d: [
                    f64::from(-x) + f64::from(lattice) * 0.5,
                    f64::from(-y) + f64::from(lattice) * 0.5,
                    f64::from(-z) + f64::from(lattice) * 0.5,
                ],
                v: [x + lattice * 1024, y + lattice * 1024, z + lattice * 1024],
                failure,
                success,
            };
            vec![
                point(i1, j1, k1, 0, Some(1), Some(1)),
                point(i1 + i2, j1 + j2, k1 + k2, 1, Some(2), Some(2)),
                point(i1 ^ 1, j1, k1, 0, Some(3), Some(6)),
                point(i1, j1 ^ 1, k1, 0, Some(4), Some(5)),
                point(i1, j1, k1 ^ 1, 0, Some(5), Some(5)),
                point(i1 + (i2 ^ 1), j1 + j2, k1 + k2, 1, Some(6), None),
                point(i1 + i2, j1 + (j2 ^ 1), k1 + k2, 1, Some(7), None),
                point(i1 + i2, j1 + j2, k1 + (k2 ^ 1), 1, None, None),
            ]
        })
    })
}

const GRAD3: [[f64; 3]; 48] = {
    const A: f64 = 2.224_744_871_39;
    const B: f64 = 3.086_266_468_797_201_7;
    const C: f64 = 1.172_151_342_246_497_8;
    [
        [-A, -A, -1.0], [-A, -A, 1.0], [-B, -C, 0.0], [-C, -B, 0.0],
        [-A, -1.0, -A], [-A, 1.0, -A], [-C, 0.0, -B], [-B, 0.0, -C],
        [-A, -1.0, A], [-A, 1.0, A], [-B, 0.0, C], [-C, 0.0, B],
        [-A, A, -1.0], [-A, A, 1.0], [-C, B, 0.0], [-B, C, 0.0],
        [-1.0, -A, -A], [1.0, -A, -A], [0.0, -B, -C], [0.0, -C, -B],
        [-1.0, -A, A], [1.0, -A, A], [0.0, -C, B], [0.0, -B, C],
        [-1.0, A, -A], [1.0, A, -A], [0.0, C, -B], [0.0, B, -C],
        [-1.0, A, A], [1.0, A, A], [0.0, B, C], [0.0, C, B],
        [A, -A, -1.0], [A, -A, 1.0], [C, -B, 0.0], [B, -C, 0.0],
        [A, -1.0, -A], [A, 1.0, -A], [B, 0.0, -C], [C, 0.0, -B],
        [A, -1.0, A], [A, 1.0, A], [C, 0.0, B], [B, 0.0, C],
        [A, A, -1.0], [A, A, 1.0], [B, C, 0.0], [C, B, 0.0],
    ]
};

impl OpenSimplex2F {
    pub(super) fn new(mut seed: i64) -> Self {
        let mut source: Vec<u16> = (0..2048).collect();
        let mut perm = vec![0_u16; 2048];
        let mut perm_grad3 = vec![[0.0; 3]; 2048];
        for ix in (0..2048_i64).rev() {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let mut r = (seed.wrapping_add(31) % (ix + 1)) as i32;
            if r < 0 {
                r += (ix + 1) as i32;
            }
            let r = r as usize;
            perm[ix as usize] = source[r];
            let grad = GRAD3[usize::from(perm[ix as usize]) % GRAD3.len()];
            perm_grad3[ix as usize] = grad.map(|component| component / N3);
            source[r] = source[ix as usize];
        }
        Self { perm, perm_grad3 }
    }

    pub(super) fn noise3_classic(&self, x: f64, y: f64, z: f64) -> f64 {
        let r = 0.666_666_666_666_666_6 * (x + y + z);
        self.noise3_bcc(r - x, r - y, r - z)
    }

    fn noise3_bcc(&self, xr: f64, yr: f64, zr: f64) -> f64 {
        let floor = |value: f64| {
            let truncated = value as i32;
            if value < f64::from(truncated) { truncated - 1 } else { truncated }
        };
        let (xrb, yrb, zrb) = (floor(xr), floor(yr), floor(zr));
        let (xri, yri, zri) = (xr - f64::from(xrb), yr - f64::from(yrb), zr - f64::from(zrb));
        let index = ((xri + 0.5) as i32) | (((yri + 0.5) as i32) << 1) | (((zri + 0.5) as i32) << 2);
        let points = &lookup_3d()[index as usize];
        let mut value = 0.0;
        let mut current = Some(0);
        while let Some(at) = current {
            let point = &points[at];
            let (dxr, dyr, dzr) = (xri + point.d[0], yri + point.d[1], zri + point.d[2]);
            let mut attn = 0.5 - dxr * dxr - dyr * dyr - dzr * dzr;
            if attn < 0.0 {
                current = point.failure;
            } else {
                let pxm = ((xrb + point.v[0]) & 2047) as usize;
                let pym = ((yrb + point.v[1]) & 2047) as usize;
                let pzm = ((zrb + point.v[2]) & 2047) as usize;
                let grad = self.perm_grad3[usize::from(self.perm[usize::from(self.perm[pxm]) ^ pym]) ^ pzm];
                let extrapolation = grad[0] * dxr + grad[1] * dyr + grad[2] * dzr;
                attn *= attn;
                value += attn * attn * extrapolation;
                current = point.success;
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bits of Repurposed Structures' own `OpenSimplex2F.noise3_Classic`, run on JDK 25.
    #[test]
    fn noise_matches_the_mods_class() {
        let points = [(0.0, 0.0, 0.0), (1.5, -2.25, 3.75), (100.1, 64.0, -200.7), (-0.3, 0.7, 12.9)];
        let expected: [(i64, [i64; 4]); 3] = [
            (0, [0, 4_604_834_980_483_269_660, -4_622_222_102_048_998_958, -4_618_223_266_012_170_788]),
            (20_261_119, [0, -4_642_181_770_697_661_352, -4_620_078_339_564_853_915, -4_637_061_838_164_199_523]),
            (-7, [0, -4_627_260_921_303_211_932, -4_624_309_650_176_567_309, -4_628_277_793_140_547_807]),
        ];
        for (seed, bits) in expected {
            let noise = OpenSimplex2F::new(seed);
            for ((x, y, z), bits) in points.into_iter().zip(bits) {
                assert_eq!(noise.noise3_classic(x, y, z).to_bits() as i64, bits, "seed {seed} at {x},{y},{z}");
            }
        }
    }

    #[test]
    fn positions_pack_as_block_pos() {
        assert_eq!(pos_as_long(Vector3::new(0, 0, 0)), 0);
        assert_eq!(pos_as_long(Vector3::new(1, 2, 3)), (1 << 38) | (3 << 12) | 2);
        assert_eq!(pos_as_long(Vector3::new(-1, -1, -1)), -1);
    }
}
