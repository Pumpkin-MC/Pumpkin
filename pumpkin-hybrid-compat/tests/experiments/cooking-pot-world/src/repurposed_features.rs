//! Repurposed Structures 7.8.4's features and placement modifiers, which the host places
//! natively through the engine's custom feature and placement hooks. Ported from its sources
//! (LGPL-3.0). Its templates go in as vanilla's `StructureTemplate.placeInWorld` places them:
//! turned about the settings' pivot, through `processBlockInfos`, with a loot seed from the
//! feature's random for each container.
// shortcut: vanilla's neighbour shape updates after a template (`knownShape` false) are not
// done, and only the template's first palette is used; upgrade when a pinned template needs it.

use std::sync::{Arc, OnceLock};

use pumpkin_data::{Block, BlockState, tag::Taggable};
use pumpkin_hybrid_compat::{
    Result,
    worldgen::repurposed_features::{RepurposedFeature, RepurposedPlacement, WeightedId},
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{
    HeightMap,
    math::{block_box::BlockBox, int_provider::IntProvider, position::BlockPos, vector3::Vector3},
    random::{RandomGenerator, RandomImpl},
};
use pumpkin_world::generation::{
    feature::{
        configured_features::{
            ConfiguredFeature, CustomFeature, FeatureView, FeatureWorld, install_custom_features,
        },
        placed_features::{CustomPlacement, PlacementModifier, install_custom_placements},
    },
    structure::template::{
        BlockPlacer, BlockStateResolver, FinalBlock, StructureProcessor, get_block_entity_id,
        get_template, load_processor_list,
        processor::IgnoredBlock,
    },
};

use super::formations_processors::{block_of, pairs, with};
use super::repurposed_processors::{process_infos, spawner_mob};

enum Feature {
    NbtFeature {
        allow_liquid: bool,
        height_offset: i32,
        entries: Vec<(String, i32)>,
        processors: Option<String>,
    },
    NbtDungeon(Box<Dungeon>),
    /// The decorations its pools place in its structures.
    Decorator(Decorator),
    Support(Box<Support>),
    Minecart { template: String, water: bool },
    /// Its mobs, corals, piles, selector, connected blocks and breakage.
    Extra(Box<super::repurposed_decor::Extra>),
    /// A feature of a type a code mod registers, by the type's id: its compiled `Feature`.
    /// A code mod's feature: its type and its configuration, as JSON.
    Code(String, String),
}

struct Support {
    arch: Vec<u16>,
    pillar: &'static BlockState,
    fence: &'static BlockState,
    floor: &'static Block,
    water: bool,
    arch_only: bool,
}

/// `RepurposedFeature`'s decorations, with the codecs' values.
enum Decorator {
    Vines { attempts: i32, length: i32, xz_range: i32, height_range: i32 },
    HangingMoss { attempts: i32, length: i32, xz_range: i32, height_range: i32 },
    ShelfMushroom { attempts: i32, xz_range: i32, height_range: i32 },
    Fire(i32),
    Seagrass(i32),
    Netherwart(i32),
    Chains(i32),
    EndRodChains(i32),
    Chorus(i32),
    Grass(i32, i32),
    Flowers(i32, i32),
    CrimsonPlants(i32, i32),
    WarpedPlants(i32, i32),
    VineBreakage(i32, i32),
    VinesAndLeaves(i32, i32),
    PowderSnow(i32),
}

struct Dungeon {
    min_air_space: i32,
    max_air_space: i32,
    max_loot_blocks: i32,
    water: bool,
    y_offset: i32,
    loot_block: &'static Block,
    loot_table: String,
    spawner: String,
    processors: String,
    entries: Vec<(String, i32)>,
    chance: Option<f32>,
}

enum Placement {
    UnlimitedCount(IntProvider),
    MinDistance(i32),
    SnapToLowerNonAir,
    MinusEight,
}

fn entries(list: Vec<WeightedId>) -> Vec<(String, i32)> {
    list.into_iter().map(|entry| (entry.identifier, entry.weight)).collect()
}

/// One of the features the feature builder reads the parts of, as the engine's custom one.
/// A code mod's feature, by its type's id, which its compiled `Feature.place` places.
pub(super) fn code(feature: String, config: &serde_json::Value) -> Result<ConfiguredFeature> {
    ensure_installed()?;
    Ok(ConfiguredFeature::Custom(CustomFeature(Arc::new(Feature::Code(feature, config.to_string())))))
}

pub(super) fn extra(extra: super::repurposed_decor::Extra) -> Result<ConfiguredFeature> {
    ensure_installed()?;
    Ok(ConfiguredFeature::Custom(CustomFeature(Arc::new(Feature::Extra(Box::new(extra))))))
}

fn skeleton(skeleton: pumpkin_hybrid_compat::worldgen::repurposed_features::Skeleton) -> super::repurposed_decor::Skeleton {
    super::repurposed_decor::Skeleton {
        held: skeleton.held_item.map(|item| resource(&item)),
        armor: [skeleton.helmet, skeleton.chestplate, skeleton.leggings, skeleton.boots].map(|item| item.map(|item| resource(&item))),
        speed: skeleton.speed_modifier,
        health: skeleton.health,
    }
}

fn resource(id: &str) -> String {
    if id.contains(':') { id.to_owned() } else { format!("minecraft:{id}") }
}

fn corals(
    shape: super::repurposed_decor::CoralShape,
    corals: &pumpkin_hybrid_compat::worldgen::repurposed_features::Corals,
) -> super::repurposed_decor::Extra {
    use pumpkin_hybrid_compat::worldgen::repurposed_features::BlockList;
    let list = |set: &BlockList| match set {
        BlockList::One(name) => super::repurposed_decor::block_list(std::slice::from_ref(name)),
        BlockList::Many(names) => super::repurposed_decor::block_list(names),
    };
    super::repurposed_decor::Extra::Coral(
        shape,
        super::repurposed_decor::Corals {
            main: list(&corals.main_blocks),
            wall: list(&corals.wall_blocks),
            floor: list(&corals.floor_blocks),
        },
    )
}

/// The feature as the engine's custom one.
pub(super) fn feature(rs: RepurposedFeature) -> Result<ConfiguredFeature> {
    use super::repurposed_decor::{CoralShape, Extra};
    let compiled = match rs {
        RepurposedFeature::Skeleton(definition) => Feature::Extra(Box::new(Extra::Skeleton(skeleton(definition)))),
        RepurposedFeature::SkeletonHorseman(definition) => Feature::Extra(Box::new(Extra::SkeletonHorseman(skeleton(definition)))),
        RepurposedFeature::WitherSkeletonWithBow {} => Feature::Extra(Box::new(Extra::WitherSkeletonWithBow)),
        RepurposedFeature::ShulkerMob {} => Feature::Extra(Box::new(Extra::ShulkerMob)),
        RepurposedFeature::DrownedWithArmor {} => Feature::Extra(Box::new(Extra::DrownedWithArmor)),
        RepurposedFeature::PostProcessConnectingBlocks {} => Feature::Extra(Box::new(Extra::PostProcessConnectingBlocks)),
        RepurposedFeature::Breakage { chance } => Feature::Extra(Box::new(Extra::Breakage(chance))),
        RepurposedFeature::CoralTree(set) => Feature::Extra(Box::new(corals(CoralShape::Tree, &set))),
        RepurposedFeature::CoralMushroom(set) => Feature::Extra(Box::new(corals(CoralShape::Mushroom, &set))),
        RepurposedFeature::CoralClaw(set) => Feature::Extra(Box::new(corals(CoralShape::Claw, &set))),
        RepurposedFeature::UnderwaterBlockPile { .. } | RepurposedFeature::OceanTemperatureRandomSelector { .. } => {
            return Err("repurposed_structures: rasgo que lee el constructor de rasgos".into());
        }
        RepurposedFeature::Vines { attempts, length, xz_range, height_range } => {
            Feature::Decorator(Decorator::Vines { attempts, length, xz_range, height_range })
        }
        RepurposedFeature::HangingMoss { attempts, length, xz_range, height_range } => {
            Feature::Decorator(Decorator::HangingMoss { attempts, length, xz_range, height_range })
        }
        RepurposedFeature::ShelfMushroom { attempts, xz_range, height_range } => {
            Feature::Decorator(Decorator::ShelfMushroom { attempts, xz_range, height_range })
        }
        RepurposedFeature::Fire { attempts } => Feature::Decorator(Decorator::Fire(attempts)),
        RepurposedFeature::Seagrass { attempts } => Feature::Decorator(Decorator::Seagrass(attempts)),
        RepurposedFeature::Netherwart { attempts } => Feature::Decorator(Decorator::Netherwart(attempts)),
        RepurposedFeature::Chains { attempts } => Feature::Decorator(Decorator::Chains(attempts)),
        RepurposedFeature::EndRodChains { attempts } => Feature::Decorator(Decorator::EndRodChains(attempts)),
        RepurposedFeature::Chorus { attempts } => Feature::Decorator(Decorator::Chorus(attempts)),
        RepurposedFeature::Grass { attempts, range } => Feature::Decorator(Decorator::Grass(attempts, range)),
        RepurposedFeature::Flowers { attempts, range } => Feature::Decorator(Decorator::Flowers(attempts, range)),
        RepurposedFeature::CrimsonPlants { attempts, length } => Feature::Decorator(Decorator::CrimsonPlants(attempts, length)),
        RepurposedFeature::WarpedPlants { attempts, length } => Feature::Decorator(Decorator::WarpedPlants(attempts, length)),
        RepurposedFeature::VineBreakage { attempts, length } => Feature::Decorator(Decorator::VineBreakage(attempts, length)),
        RepurposedFeature::VinesAndLeaves { attempts, length } => Feature::Decorator(Decorator::VinesAndLeaves(attempts, length)),
        RepurposedFeature::PowderSnow { range } => Feature::Decorator(Decorator::PowderSnow(range)),
        RepurposedFeature::MineshaftSupports {
            arch_blocks,
            pillar_state,
            fence_state,
            target_floor_block,
            is_water_based,
            arch_only,
        } => {
            let block = |name: &str| Block::from_name(name).ok_or_else(|| format!("mineshaft_supports: bloque {name} desconocido"));
            Feature::Support(Box::new(Support {
                arch: arch_blocks.iter().map(|name| Ok(block(name)?.id.as_u16())).collect::<Result<_>>()?,
                pillar: super::material::block_state(pillar_state)?,
                fence: super::material::block_state(fence_state)?,
                floor: block(&target_floor_block)?,
                water: is_water_based,
                arch_only,
            }))
        }
        RepurposedFeature::MineshaftMinecarts {
            minecart_nbt_file,
            is_water_based,
        } => Feature::Minecart {
            template: minecart_nbt_file,
            water: is_water_based,
        },
        RepurposedFeature::NbtFeature {
            allow_liquid,
            height_offset,
            nbt_entries,
            processors,
        } => Feature::NbtFeature {
            allow_liquid,
            height_offset,
            entries: entries(nbt_entries),
            processors,
        },
        RepurposedFeature::NbtDungeon {
            min_air_space,
            max_air_space,
            max_num_of_loot_blocks,
            air_requirement_is_now_water,
            structure_y_offset,
            loot_block,
            loot_block_loottable_identifier,
            rs_spawner_identifier,
            processors,
            dungeon_nbt_entries,
            chance_of_spawning_loot_block_at_spot,
            ..
        } => Feature::NbtDungeon(Box::new(Dungeon {
            min_air_space,
            max_air_space,
            max_loot_blocks: max_num_of_loot_blocks,
            water: air_requirement_is_now_water,
            y_offset: structure_y_offset,
            loot_block: Block::from_name(&loot_block).ok_or_else(|| format!("nbt_dungeon: bloque {loot_block} desconocido"))?,
            loot_table: loot_block_loottable_identifier,
            spawner: rs_spawner_identifier,
            // `post_processors` is read, but the post pass uses `processors` again.
            processors,
            entries: entries(dungeon_nbt_entries),
            chance: chance_of_spawning_loot_block_at_spot,
        })),
    };
    ensure_installed()?;
    Ok(ConfiguredFeature::Custom(CustomFeature(Arc::new(compiled))))
}

/// The placement modifier as the engine's custom one.
pub(super) fn placement(rs: RepurposedPlacement) -> Result<PlacementModifier> {
    let compiled = match rs {
        RepurposedPlacement::UnlimitedCount { count } => Placement::UnlimitedCount(count),
        RepurposedPlacement::MinDistanceFromWorldOrigin {
            min_distance_from_world_origin,
        } => Placement::MinDistance(min_distance_from_world_origin),
        RepurposedPlacement::SnapToLowerNonAir {} => Placement::SnapToLowerNonAir,
        RepurposedPlacement::MinusEight {} => Placement::MinusEight,
    };
    ensure_installed()?;
    Ok(PlacementModifier::Custom(CustomPlacement(Arc::new(compiled))))
}

pub(super) fn code_placement(placement: super::code_placements::CodePlacement) -> Result<PlacementModifier> {
    ensure_installed()?;
    Ok(PlacementModifier::Custom(CustomPlacement(Arc::new(placement))))
}

static INSTALLED: OnceLock<()> = OnceLock::new();

fn ensure_installed() -> Result<()> {
    if INSTALLED.get().is_some() {
        return Ok(());
    }
    install_custom_features(Box::new(|custom, world, random, pos| {
        custom
            .0
            .downcast_ref::<Feature>()
            .is_some_and(|feature| feature.place(world, random, pos))
    }))?;
    install_custom_placements(Box::new(|custom, view, random, pos| {
        if let Some(placement) = custom.0.downcast_ref::<super::code_placements::CodePlacement>() {
            return placement.positions(view, random, pos);
        }
        custom
            .0
            .downcast_ref::<Placement>()
            .map_or_else(Vec::new, |placement| placement.positions(view, random, pos))
    }))?;
    INSTALLED.set(()).ok();
    Ok(())
}

impl Placement {
    fn positions(&self, view: &dyn FeatureView, random: &mut RandomGenerator, pos: BlockPos) -> Vec<BlockPos> {
        match self {
            Self::UnlimitedCount(count) => {
                let count = count.get(random);
                (0..count).map(|_| pos).collect()
            }
            Self::MinDistance(min) => {
                let distance = pos.0.x.abs() + pos.0.y.abs() + pos.0.z.abs();
                if distance > *min { vec![pos] } else { Vec::new() }
            }
            Self::SnapToLowerNonAir => {
                let (min_y, _) = view.y_range();
                let mut at = pos.0;
                while state(view, at).is_air() && at.y > min_y {
                    at.y -= 1;
                }
                vec![BlockPos(at)]
            }
            Self::MinusEight => vec![BlockPos::new(pos.0.x - 8, pos.0.y, pos.0.z - 8)],
        }
    }
}

pub(super) fn state(view: &dyn FeatureView, pos: Vector3<i32>) -> &'static BlockState {
    BlockState::from_id(view.block_state(&pos))
}

pub(super) fn has_fluid(state: &BlockState) -> bool {
    let block = block_of(state);
    state.is_waterlogged()
        || [Block::WATER.id, Block::LAVA.id, Block::BUBBLE_COLUMN.id, Block::KELP.id, Block::KELP_PLANT.id, Block::SEAGRASS.id, Block::TALL_SEAGRASS.id]
            .contains(&block.id)
}

pub(super) fn is_water(state: &BlockState) -> bool {
    let block = block_of(state).id;
    block == Block::WATER.id
        || state.is_waterlogged()
        || [Block::BUBBLE_COLUMN.id, Block::KELP.id, Block::KELP_PLANT.id, Block::SEAGRASS.id, Block::TALL_SEAGRASS.id].contains(&block)
}

/// `GeneralUtils.getRandomEntry`.
fn random_entry<'a>(list: &'a [(String, i32)], random: &mut impl RandomImpl) -> &'a str {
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
    &list[index].0
}

/// `Rotation.getRandom`.
fn random_rotation(random: &mut impl RandomImpl) -> pumpkin_data::Rotation {
    pumpkin_data::Rotation::from_index(random.next_bounded_i32(4) as u8)
}

/// `StructureTemplate.transform` without mirror: `pos` turned about `pivot`.
fn transform(pos: Vector3<i32>, rotation: pumpkin_data::Rotation, pivot: Vector3<i32>) -> Vector3<i32> {
    use pumpkin_data::Rotation;
    match rotation {
        Rotation::None => pos,
        Rotation::Clockwise90 => Vector3::new(pivot.x + pivot.z - pos.z, pos.y, pivot.z - pivot.x + pos.x),
        Rotation::CounterClockwise90 => Vector3::new(pivot.x - pivot.z + pos.z, pos.y, pivot.x + pivot.z - pos.x),
        Rotation::Rotate180 => Vector3::new(pivot.x + pivot.x - pos.x, pos.y, pivot.z + pivot.z - pos.z),
    }
}

/// A feature's world as a template placer.
struct WorldPlacer<'a>(&'a mut dyn FeatureWorld);

impl BlockPlacer for WorldPlacer<'_> {
    fn get_block_state(&self, pos: &Vector3<i32>) -> pumpkin_data::BlockStateId {
        self.0.block_state(pos)
    }
    fn set_block_state(&mut self, pos: &Vector3<i32>, state: &BlockState) {
        self.0.set_block_state(pos, state);
    }
    fn add_block_entity(&mut self, nbt: NbtCompound) {
        if let (Some(x), Some(y), Some(z)) = (nbt.get_int("x"), nbt.get_int("y"), nbt.get_int("z")) {
            self.0.add_block_entity(&Vector3::new(x, y, z), nbt);
        }
    }
    fn get_height(&self, heightmap: HeightMap, x: i32, z: i32) -> Option<i32> {
        Some(self.0.top_y(&heightmap, x, z))
    }
    fn biome_at(&self, pos: &Vector3<i32>) -> Option<u8> {
        Some(self.0.biome(pos).id)
    }
    fn y_range(&self) -> Option<(i32, i32)> {
        Some(self.0.y_range())
    }
}

/// The center chunk's box, which the processors' `WorldGenRegion.getCenter` checks read.
fn center_box(world: &dyn FeatureView) -> BlockBox {
    let (x, z) = world.center_chunk();
    let (min, max) = world.y_range();
    BlockBox::new(x << 4, min, z << 4, (x << 4) + 15, max - 1, (z << 4) + 15)
}

/// The template's blocks at their world positions, through the processors, as
/// `processBlockInfos` gives them.
fn processed(
    world: &mut dyn FeatureWorld,
    template: &pumpkin_world::generation::structure::template::StructureTemplate,
    position: Vector3<i32>,
    pivot: Vector3<i32>,
    rotation: pumpkin_data::Rotation,
    processors: &[StructureProcessor],
    index_base: i64,
) -> Vec<FinalBlock> {
    let blocks: Vec<FinalBlock> = template
        .blocks
        .iter()
        .filter_map(|block| {
            let state = BlockStateResolver::resolve_simple(&template.palette[block.state as usize])?;
            let at = transform(block.pos, rotation, pivot);
            Some(FinalBlock {
                template_pos: block.pos,
                pos: Vector3::new(at.x + position.x, at.y + position.y, at.z + position.z),
                state,
                nbt: block.nbt.as_deref().cloned(),
            })
        })
        .collect();
    let center = center_box(world);
    process_infos(processors, &mut WorldPlacer(world), blocks, rotation, Some(&center), index_base, None)
}

/// `placeInWorld`'s placement: each processed block mirrored and turned, with its block entity
/// and a loot seed from `random` for a container; with `waterlog`, a waterloggable block put
/// in a water source takes the water.
pub(super) fn place_blocks(
    placer: &mut dyn BlockPlacer,
    blocks: Vec<FinalBlock>,
    mirror: pumpkin_data::Mirror,
    rotation: pumpkin_data::Rotation,
    random: &mut RandomGenerator,
    waterlog: bool,
) {
    for block in blocks {
        let mut state = block.state.mirror(mirror).rotate(rotation);
        let pos = block.pos;
        let previous = BlockState::from_id(placer.get_block_state(&pos));
        if waterlog
            && is_water(previous)
            && is_source(previous)
            && !state.is_waterlogged()
            && let Some(waterlogged) = state.set_waterlogged(true)
        {
            state = waterlogged;
        }
        placer.set_block_state(&pos, state);
        if let Some(mut nbt) = block.nbt {
            let name = block_of(state).name;
            if let Some(id) = get_block_entity_id(name) {
                if nbt.get_string("LootTable").is_some() || is_container(name) {
                    nbt.put_long("LootTableSeed", random.next_i64());
                }
                nbt.put_string("id", id.to_owned());
                nbt.put_int("x", pos.x);
                nbt.put_int("y", pos.y);
                nbt.put_int("z", pos.z);
                placer.add_block_entity(nbt);
            }
        }
    }
}

/// `placeEntities`: the template's entities turned about the pivot, without their UUID.
fn place_entities(
    world: &mut dyn FeatureWorld,
    template: &pumpkin_world::generation::structure::template::StructureTemplate,
    position: Vector3<i32>,
    pivot: Vector3<i32>,
    rotation: pumpkin_data::Rotation,
) {
    use pumpkin_data::Rotation;
    use pumpkin_nbt::tag::NbtTag;
    let (px, pz) = (f64::from(pivot.x), f64::from(pivot.z));
    for entity in &template.entities {
        let (x, y, z) = (entity.pos.x, entity.pos.y, entity.pos.z);
        let (x, z) = match rotation {
            Rotation::None => (x, z),
            Rotation::CounterClockwise90 => (px - pz + z, px + pz + 1.0 - x),
            Rotation::Clockwise90 => (px + pz + 1.0 - z, pz - px + x),
            Rotation::Rotate180 => (px + px + 1.0 - x, pz + pz + 1.0 - z),
        };
        let mut nbt = entity.nbt.clone();
        nbt.child_tags.remove("UUID");
        nbt.put(
            "Pos",
            NbtTag::List(vec![
                (x + f64::from(position.x)).into(),
                (y + f64::from(position.y)).into(),
                (z + f64::from(position.z)).into(),
            ]),
        );
        if let Some(angles) = nbt.get_list("Rotation")
            && angles.len() == 2
        {
            let turn = match rotation {
                Rotation::None => 0.0,
                Rotation::Clockwise90 => 90.0,
                Rotation::Rotate180 => 180.0,
                Rotation::CounterClockwise90 => 270.0,
            };
            let yaw = angles[0].extract_float().unwrap_or_default() + turn;
            let pitch = angles[1].extract_float().unwrap_or_default();
            nbt.put("Rotation", NbtTag::List(vec![yaw.into(), pitch.into()]));
        }
        world.add_entity(nbt);
    }
}

fn is_source(state: &BlockState) -> bool {
    state.is_waterlogged() || pairs(state).iter().any(|(key, value)| *key == "level" && *value == "0")
}

/// `RandomizableContainer` block entities, whose loot seed vanilla draws at placement.
fn is_container(name: &str) -> bool {
    matches!(name, "chest" | "trapped_chest" | "barrel" | "dispenser" | "dropper" | "hopper" | "crafter" | "decorated_pot")
        || name.ends_with("shulker_box")
}

impl Feature {
    fn place(&self, world: &mut dyn FeatureWorld, random: &mut RandomGenerator, origin: BlockPos) -> bool {
        match self {
            Self::NbtFeature { allow_liquid, height_offset, entries, processors } => {
                nbt_feature(world, random, origin.0, *allow_liquid, *height_offset, entries, processors.as_deref())
            }
            Self::NbtDungeon(dungeon) => dungeon.place(world, random, origin.0),
            Self::Decorator(decorator) => {
                decorator.place(world, random, origin.0);
                true
            }
            Self::Support(support) => support.place(world, random, origin.0),
            Self::Minecart { template, water } => minecart(world, random, origin.0, template, *water),
            Self::Extra(extra) => extra.place(world, random, origin),
            Self::Code(id, config) => super::server_mixins::place_code_feature(id, config, world, random, origin),
        }
    }
}

fn nbt_feature(
    world: &mut dyn FeatureWorld,
    random: &mut RandomGenerator,
    origin: Vector3<i32>,
    allow_liquid: bool,
    height_offset: i32,
    entries: &[(String, i32)],
    processors: Option<&str>,
) -> bool {
    let mut cursor = Vector3::new(origin.x, origin.y + 1, origin.z);
    while state(world, cursor).is_air() && cursor.y > 2 {
        cursor.y -= 1;
    }
    let below = |y: i32| state(world, Vector3::new(cursor.x, y, cursor.z));
    if state(world, cursor).is_air() || below(cursor.y - 1).is_air() || below(cursor.y - 2).is_air() {
        return false;
    }
    if entries.is_empty() {
        return false;
    }
    let id = random_entry(entries, random);
    let Some(template) = get_template(id) else {
        tracing::warn!("{entries:?} NTB does not exist!");
        return false;
    };
    let radius = template.size.x / 2;
    for x in -radius..=radius {
        for z in -radius..=radius {
            if x * x + z * z < radius * radius + 1 {
                let at = Vector3::new(origin.x + x, origin.y, origin.z + z);
                if !allow_liquid && has_fluid(state(world, at)) {
                    return false;
                }
                if state(world, Vector3::new(at.x, at.y + 1, at.z)).can_occlude()
                    || !state(world, Vector3::new(at.x, at.y - 2, at.z)).can_occlude()
                {
                    return false;
                }
            }
        }
    }
    let pivot = Vector3::new(template.size.x / 2, 0, template.size.z / 2);
    let rotation = random_rotation(random);
    // shortcut: Repurposed Structures adds the list to static settings on every call, so in
    // Fabric a run's later wells get it several times over; it is applied once here.
    let mut list = vec![StructureProcessor::BlockIgnore(vec![IgnoredBlock {
        block_id: Block::STRUCTURE_VOID.id,
        properties: None,
    }])];
    if let Some(name) = processors {
        list.extend(load_processor_list(name).iter().cloned());
    }
    let position = Vector3::new(origin.x - template.size.x / 2, origin.y + height_offset, origin.z - template.size.z / 2);
    let blocks = processed(world, &template, position, pivot, rotation, &list, 1);
    place_blocks(&mut WorldPlacer(world), blocks, pumpkin_data::Mirror::None, rotation, random, true);
    place_entities(world, &template, position, pivot, rotation);
    true
}

/// `StructureTemplate.placeInWorld` at `position`, turned about its corner, through the
/// processor lists named.
pub(super) fn place_template(
    world: &mut dyn FeatureWorld,
    random: &mut RandomGenerator,
    template: &pumpkin_world::generation::structure::template::StructureTemplate,
    position: Vector3<i32>,
    rotation: pumpkin_data::Rotation,
    lists: &[String],
) {
    let list: Vec<StructureProcessor> = lists.iter().flat_map(|name| load_processor_list(name).to_vec()).collect();
    let pivot = Vector3::new(0, 0, 0);
    let blocks = processed(world, template, position, pivot, rotation, &list, 1);
    place_blocks(&mut WorldPlacer(world), blocks, pumpkin_data::Mirror::None, rotation, random, true);
    place_entities(world, template, position, pivot, rotation);
}

/// `MinecartFeature`: a minecart template over a solid block, in water or dry as it says.
// shortcut: the static settings it reuses keep the last call's rotation only, which a fresh
// rotation per call gives as well.
fn minecart(world: &mut dyn FeatureWorld, random: &mut RandomGenerator, origin: Vector3<i32>, id: &str, water: bool) -> bool {
    if !state(world, at(origin, 0, -1, 0)).can_occlude() {
        return false;
    }
    let here = state(world, origin);
    if !(if water { is_water(here) } else { !has_fluid(here) }) {
        return false;
    }
    let Some(template) = get_template(id) else {
        tracing::warn!("{id} NTB does not exist!");
        return false;
    };
    let pivot = Vector3::new(template.size.x / 2, 0, template.size.z / 2);
    let rotation = random_rotation(random);
    let position = Vector3::new(origin.x - template.size.x / 2, origin.y, origin.z - template.size.z / 2);
    let list = vec![StructureProcessor::BlockIgnore(vec![IgnoredBlock {
        block_id: Block::STRUCTURE_VOID.id,
        properties: None,
    }])];
    let blocks = processed(world, &template, position, pivot, rotation, &list, 1);
    place_blocks(&mut WorldPlacer(world), blocks, pumpkin_data::Mirror::None, rotation, random, true);
    place_entities(world, &template, position, pivot, rotation);
    true
}

impl Support {
    fn removal(&self) -> &'static BlockState {
        default_of(if self.water { &Block::WATER } else { &Block::CAVE_AIR })
    }

    /// `canReplace`.
    fn replaceable(state: &BlockState) -> bool {
        state.is_air() || (has_fluid(state) && block_of(state).id != Block::LAVA.id) || tagged(state, "repurposed_structures:mineshaft_support_replaceables")
    }

    fn block_off(&self, world: &mut dyn FeatureWorld, pos: Vector3<i32>) {
        if !self.water {
            return;
        }
        for (dx, dy, dz) in [(0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)] {
            let side = at(pos, dx, dy, dz);
            if state(world, side).is_air() {
                world.set_block_state(&side, self.floor.default_state);
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn place(&self, world: &mut dyn FeatureWorld, random: &mut RandomGenerator, origin: Vector3<i32>) -> bool {
        let _ = random;
        let jigsaw = at(origin, 0, -1, 0);
        let chunk = (jigsaw.x >> 4, jigsaw.z >> 4);
        let in_chunk = |pos: Vector3<i32>| (pos.x >> 4, pos.z >> 4) == chunk;
        if self.arch.contains(&id_of(state(world, at(jigsaw, 0, 3, 0)))) {
            let mut pos = jigsaw;
            for _ in 0..=1 {
                pos.y += 1;
                if block_of(state(world, pos)).id != block_of(self.fence).id {
                    connect_block(world, pos, chunk, self.fence);
                    self.block_off(world, pos);
                }
            }
            return true;
        }
        let mut pos = jigsaw;
        for i in 0..=2 {
            pos.y += 1;
            let arch_state = state(world, pos);
            let matched = if i < 2 { block_of(arch_state).id == block_of(self.fence).id } else { self.arch.contains(&id_of(arch_state)) };
            if matched {
                world.set_block_state(&pos, self.removal());
                self.block_off(world, pos);
            }
        }
        for (direction, _, _) in HORIZONTAL {
            let side = offset(pos, direction, 1);
            if in_chunk(side) && self.arch.contains(&id_of(state(world, side))) {
                world.set_block_state(&side, self.removal());
                self.block_off(world, side);
            }
        }
        if self.arch_only {
            return true;
        }
        if block_of(state(world, jigsaw)).id != self.floor.id {
            return true;
        }
        if sees_sky_from_below_water(world, at(jigsaw, 0, 1, 0)) {
            return false;
        }
        let (min_y, max_y) = world.y_range();
        let mut cursor = at(jigsaw, 0, -1, 0);
        let mut pillar = false;
        while cursor.y > min_y {
            let below = state(world, cursor);
            if !Self::replaceable(below) {
                let id = block_of(below).id;
                if jigsaw.y - cursor.y <= 20 && id != Block::LAVA.id && id != Block::RAIL.id {
                    pillar = true;
                }
                break;
            }
            cursor.y -= 1;
        }
        if pillar {
            let mut at_pillar = at(jigsaw, 0, -1, 0);
            let mut placed = self.pillar;
            while at_pillar.y > cursor.y {
                if pairs(placed).iter().any(|(key, _)| *key == "waterlogged") {
                    let water = is_water(state(world, at_pillar));
                    placed = with(placed, "waterlogged", if water { "true" } else { "false" });
                }
                world.set_block_state(&at_pillar, placed);
                at_pillar.y -= 1;
            }
            return true;
        }
        if state(world, at(jigsaw, 0, if self.water { 4 } else { 3 }, 0)).can_occlude() {
            return true;
        }
        let mut cursor = at(jigsaw, 0, 1, 0);
        let mut chain = false;
        while cursor.y < max_y - 1 {
            let above = state(world, cursor);
            if !Self::replaceable(above) {
                if cursor.y - jigsaw.y <= 50 && above.is_center_solid(pumpkin_data::BlockDirection::Down) && !falls(above) {
                    chain = true;
                }
                break;
            }
            cursor.y += 1;
        }
        if chain {
            let mut link = at(jigsaw, 0, 1, 0);
            let mut fence = self.fence;
            if pairs(fence).iter().any(|(key, _)| *key == "waterlogged") {
                fence = with(fence, "waterlogged", if is_water(state(world, link)) { "true" } else { "false" });
            }
            world.set_block_state(&link, fence);
            link.y += 1;
            while link.y < cursor.y {
                let water = is_water(state(world, link));
                world.set_block_state(&link, with(default_of(&Block::IRON_CHAIN), "waterlogged", if water { "true" } else { "false" }));
                link.y += 1;
            }
        }
        true
    }
}

fn id_of(state: &BlockState) -> u16 {
    block_of(state).id.as_u16()
}

/// `FallingBlock` subclasses.
fn falls(state: &BlockState) -> bool {
    let name = block_of(state).name;
    matches!(name, "sand" | "red_sand" | "gravel" | "suspicious_sand" | "suspicious_gravel" | "dragon_egg" | "anvil" | "chipped_anvil" | "damaged_anvil")
        || name.ends_with("_concrete_powder")
}

/// `canSeeSkyFromBelowWater`, with the world surface as the sky test and sea level 63.
// shortcut: the generation region's sky test is the world-surface heightmap, the sea level the
// Overworld's, and a light-blocking block one that occludes; RS's mineshafts are in dimensions
// where that holds for the blocks they meet.
fn sees_sky_from_below_water(world: &dyn FeatureWorld, pos: Vector3<i32>) -> bool {
    const SEA_LEVEL: i32 = 63;
    let sky = |pos: Vector3<i32>| pos.y >= world.top_y(&HeightMap::WorldSurface, pos.x, pos.z);
    if pos.y >= SEA_LEVEL {
        return sky(pos);
    }
    let above = Vector3::new(pos.x, SEA_LEVEL, pos.z);
    if !sky(above) {
        return false;
    }
    let mut cursor = Vector3::new(pos.x, SEA_LEVEL - 1, pos.z);
    while cursor.y > pos.y {
        let current = state(world, cursor);
        if current.can_occlude() && !has_fluid(current) {
            return false;
        }
        cursor.y -= 1;
    }
    true
}

/// `StructurePostProcessConnectiveBlocks.placeConnectBlock` for a fence: its default state
/// joined to its sides as `updateShape` does, never across the chunk, with its water kept.
// shortcut: a wall is placed as it comes; RS's supports only use fences.
pub(super) fn connect_block(world: &mut dyn FeatureWorld, pos: Vector3<i32>, chunk: (i32, i32), incoming: &'static BlockState) {
    let block = block_of(incoming);
    if !tagged(incoming, "minecraft:fences") {
        world.set_block_state(&pos, incoming);
        return;
    }
    let wooden = tagged(incoming, "minecraft:wooden_fences");
    let mut placed = block.default_state;
    for (direction, _, _) in HORIZONTAL {
        let side = offset(pos, direction, 1);
        let neighbour = state(world, side);
        let across = (side.x >> 4, side.z >> 4) != chunk;
        let connects = !across && fence_connects(neighbour, direction, wooden);
        placed = with(placed, facing_name(direction), if connects { "true" } else { "false" });
    }
    if pairs(placed).iter().any(|(key, _)| *key == "waterlogged") {
        let water = pairs(incoming).iter().any(|(key, value)| *key == "waterlogged" && *value == "true");
        placed = with(placed, "waterlogged", if water { "true" } else { "false" });
    }
    world.set_block_state(&pos, placed);
}

/// A horizontal side of a fence, pane or bars after `updateShape` toward `neighbour`.
fn connected_side(state: &'static BlockState, direction: Horizontal, neighbour: &BlockState) -> &'static BlockState {
    let name = block_of(state).name;
    let connects = if tagged(state, "minecraft:fences") {
        fence_connects(neighbour, direction, tagged(state, "minecraft:wooden_fences"))
    } else if name.ends_with("glass_pane") || name == "iron_bars" {
        bars_connect(neighbour, direction)
    } else {
        return state;
    };
    with(state, facing_name(direction), if connects { "true" } else { "false" })
}

/// `IronBarsBlock.attachsTo`: a solid face that is no exception, bars or panes, or a wall.
fn bars_connect(neighbour: &BlockState, direction: Horizontal) -> bool {
    let toward = match direction {
        Horizontal::North => pumpkin_data::BlockDirection::South,
        Horizontal::South => pumpkin_data::BlockDirection::North,
        Horizontal::East => pumpkin_data::BlockDirection::West,
        Horizontal::West => pumpkin_data::BlockDirection::East,
    };
    let name = block_of(neighbour).name;
    let exception = tagged(neighbour, "minecraft:leaves")
        || tagged(neighbour, "minecraft:shulker_boxes")
        || matches!(name, "barrier" | "carved_pumpkin" | "jack_o_lantern" | "melon" | "pumpkin");
    (!exception && neighbour.is_side_solid(toward))
        || name.ends_with("glass_pane")
        || name == "iron_bars"
        || tagged(neighbour, "minecraft:walls")
}

/// `StructureTemplate.updateShapeAtEdge` for the horizontal faces of the placed `shape`: each
/// fence, pane or bars on either side of a face out of the shape takes its connection, inside
/// `bounds`.
// shortcut: only fences, panes and bars; a wall at an edge keeps its template sides.
pub(super) fn update_shape_at_edge(
    placer: &mut dyn BlockPlacer,
    shape: &std::collections::HashSet<Vector3<i32>>,
    bounds: &BlockBox,
) {
    let mut faces: Vec<&Vector3<i32>> = shape.iter().collect();
    faces.sort_by_key(|pos| (pos.x, pos.y, pos.z));
    for &pos in faces {
        for (direction, _, _) in HORIZONTAL {
            let side = offset(pos, direction, 1);
            if shape.contains(&side) || !bounds.contains_pos(&side) {
                continue;
            }
            let state = BlockState::from_id(placer.get_block_state(&pos));
            let neighbour = BlockState::from_id(placer.get_block_state(&side));
            let updated = connected_side(state, direction, neighbour);
            if updated.id != state.id {
                placer.set_block_state(&pos, updated);
            }
            let back = connected_side(neighbour, opposite(direction), updated);
            if back.id != neighbour.id {
                placer.set_block_state(&side, back);
            }
        }
    }
}

/// `FenceBlock.connectsTo`: a solid face that is no exception, a fence of the same kind, or a
/// gate across the direction.
fn fence_connects(neighbour: &BlockState, direction: Horizontal, wooden: bool) -> bool {
    let toward = match direction {
        Horizontal::North => pumpkin_data::BlockDirection::South,
        Horizontal::South => pumpkin_data::BlockDirection::North,
        Horizontal::East => pumpkin_data::BlockDirection::West,
        Horizontal::West => pumpkin_data::BlockDirection::East,
    };
    let name = block_of(neighbour).name;
    let exception = tagged(neighbour, "minecraft:leaves")
        || tagged(neighbour, "minecraft:shulker_boxes")
        || matches!(name, "barrier" | "carved_pumpkin" | "jack_o_lantern" | "melon" | "pumpkin");
    if !exception && neighbour.is_side_solid(toward) {
        return true;
    }
    if tagged(neighbour, "minecraft:fences") && tagged(neighbour, "minecraft:wooden_fences") == wooden {
        return true;
    }
    if tagged(neighbour, "minecraft:fence_gates") {
        let axis_x = facing_axis_x(facing_of(neighbour));
        // The gate's facing axis is the direction's clockwise axis.
        return axis_x == !facing_axis_x(direction);
    }
    false
}

impl Dungeon {
    fn non_solid(&self, state: &BlockState) -> bool {
        if self.water { has_fluid(state) } else { state.is_air() }
    }

    #[allow(clippy::too_many_lines)]
    fn place(&self, world: &mut dyn FeatureWorld, random: &mut RandomGenerator, origin: Vector3<i32>) -> bool {
        let mut position = Vector3::new(origin.x, origin.y - 1, origin.z);
        let id = random_entry(&self.entries, random);
        let Some(template) = get_template(id) else {
            tracing::error!("Identifier to the specified nbt file was not found! : {id}");
            return false;
        };
        let rotation = random_rotation(random);
        let size = template.size;
        let half = Vector3::new(size.x / 2, size.y / 2, size.z / 2);
        let turned = matches!(rotation, pumpkin_data::Rotation::Clockwise90 | pumpkin_data::Rotation::CounterClockwise90);
        let full = if turned { Vector3::new(size.z, size.y, size.x) } else { size };
        let half_rotated = Vector3::new(full.x / 2, full.y / 2, full.z / 2);
        let (x_min, x_max, z_min, z_max) = (-half_rotated.x, half_rotated.x, -half_rotated.z, half_rotated.z);
        let (mut walls, mut ceilings) = (0, 0);
        let ceiling = size.y;
        for x in x_min..=x_max {
            for z in z_min..=z_max {
                for y in 0..=ceiling {
                    let at = Vector3::new(position.x + x, position.y + y, position.z + z);
                    let current = state(world, at);
                    let blocked = if self.water {
                        current.is_air() || is_lava(current)
                    } else {
                        has_fluid(current)
                    };
                    if blocked {
                        return false;
                    }
                    if !current.is_full_cube() {
                        if y == 0 && !current.is_solid() {
                            return false;
                        }
                        if block_of(current).is_tagged_with("minecraft:leaves").unwrap_or(false) {
                            continue;
                        }
                        if y == ceiling {
                            ceilings += 1;
                        }
                    }
                    // It reads the same block again as the one above.
                    if (x == x_min || x == x_max || z == z_min || z == z_max) && y == 1 && self.non_solid(current) {
                        let above = current;
                        if if self.water { has_fluid(above) } else { above.is_air() } {
                            walls += 1;
                        }
                    }
                    if walls > self.max_air_space || ceilings > self.max_air_space {
                        return false;
                    }
                }
            }
        }
        if walls < self.min_air_space {
            return false;
        }
        position.y += self.y_offset;
        let list: Vec<StructureProcessor> = load_processor_list(&self.processors).iter().cloned().collect();
        let start = Vector3::new(position.x - half.x, position.y, position.z - half.z);
        let blocks = processed(world, &template, start, half, rotation, &list, 1);
        place_blocks(&mut WorldPlacer(world), blocks, pumpkin_data::Mirror::None, rotation, random, true);
        // The post pass runs the same list over the template again, for its processors' effects.
        let _ = processed(world, &template, start, half, rotation, &list, 1);
        self.spawn_loot_blocks(world, random, position, full, half_rotated);
        true
    }

    #[allow(clippy::too_many_lines)]
    fn spawn_loot_blocks(&self, world: &mut dyn FeatureWorld, random: &mut RandomGenerator, position: Vector3<i32>, full: Vector3<i32>, half: Vector3<i32>) {
        let chest_like = is_chest(self.loot_block);
        let mut attempt = 0;
        while attempt < self.max_loot_blocks {
            let mut added = false;
            for _ in 0..full.x + full.z + half.y {
                if self.chance.is_some_and(|chance| random.next_f32() >= chance) {
                    continue;
                }
                let at = Vector3::new(
                    position.x + random.next_bounded_i32((full.x - 2).max(1)) - half.x + 1,
                    position.y + random.next_bounded_i32((full.y - 1).max(1)),
                    position.z + random.next_bounded_i32((full.z - 2).max(1)) - half.z + 1,
                );
                let current = state(world, at);
                if !self.non_solid(current) {
                    continue;
                }
                let below_pos = Vector3::new(at.x, at.y - 1, at.z);
                let below = state(world, below_pos);
                if !below.is_side_solid(pumpkin_data::BlockDirection::Up) || block_of(below).id == self.loot_block.id {
                    continue;
                }
                let mut on_wall = false;
                for (direction, axis_x, positive) in HORIZONTAL {
                    let side = offset(at, direction, 1);
                    let neighbour = state(world, side);
                    if chest_like && is_chest(block_of(neighbour)) {
                        if pairs(neighbour).iter().any(|(key, value)| *key == "type" && *value == "single") {
                            let oriented = orientate_chest(world, at, self.loot_block.default_state);
                            let mut facing = facing_of(oriented);
                            if axis_x == facing_axis_x(facing) {
                                facing = clockwise(facing);
                                let check = offset(at, facing, 1);
                                let check2 = offset(check, direction, 1);
                                let (first, second) = (state(world, check), state(world, check2));
                                if (first.is_solid() && !is_spawner(first)) || (second.is_solid() && !is_spawner(second)) {
                                    facing = opposite(facing);
                                }
                            }
                            let mut typing = positive == facing_positive(facing);
                            if !axis_x {
                                typing = !typing;
                            }
                            let placed = with(
                                with(
                                    with(self.loot_block.default_state, "waterlogged", if is_water(current) { "true" } else { "false" }),
                                    "facing",
                                    facing_name(facing),
                                ),
                                "type",
                                if typing { "right" } else { "left" },
                            );
                            world.set_block_state(&at, placed);
                            self.loot_table_at(world, random, at, placed);
                            let other = with(with(neighbour, "facing", facing_name(facing)), "type", if typing { "left" } else { "right" });
                            world.set_block_state(&side, other);
                            self.loot_table_at(world, random, side, other);
                            solidify(world, Vector3::new(side.x, side.y - 1, side.z));
                            on_wall = false;
                            attempt += 1;
                            added = true;
                            if attempt == self.max_loot_blocks {
                                return;
                            }
                            break;
                        }
                    } else if neighbour.is_full_cube() && !is_spawner(neighbour) {
                        on_wall = true;
                    }
                }
                if on_wall {
                    // Its waterlogged value is set on a copy it drops, so the block stays dry.
                    let mut loot_state = self.loot_block.default_state;
                    if pairs(loot_state).iter().any(|(key, _)| *key == "facing") && is_horizontal_facing(loot_state) {
                        loot_state = orientate_chest(world, at, loot_state);
                    }
                    world.set_block_state(&at, loot_state);
                    attempt += 1;
                    added = true;
                    self.loot_table_at(world, random, at, loot_state);
                    let down = Vector3::new(at.x, at.y - 1, at.z);
                    if self.loot_block.id == Block::SHULKER_BOX.id && !state(world, down).has_block_entity() {
                        if let Some(mob) = spawner_mob(&self.spawner, random) {
                            world.set_block_state(&down, Block::SPAWNER.default_state);
                            let mut nbt = NbtCompound::new();
                            nbt.put_string("id", "minecraft:mob_spawner".to_owned());
                            nbt.put_int("x", down.x);
                            nbt.put_int("y", down.y);
                            nbt.put_int("z", down.z);
                            let mut entity = NbtCompound::new();
                            entity.put_string("id", mob);
                            let mut data = NbtCompound::new();
                            data.put("entity", pumpkin_nbt::tag::NbtTag::Compound(entity));
                            nbt.put("SpawnData", pumpkin_nbt::tag::NbtTag::Compound(data));
                            world.add_block_entity(&down, nbt);
                        }
                        break;
                    }
                    solidify(world, down);
                    break;
                }
            }
            if !added {
                attempt += 1;
            }
        }
    }

    /// `RandomizableContainer.setBlockEntityLootTable`: the table and a seed from `random`.
    fn loot_table_at(&self, world: &mut dyn FeatureWorld, random: &mut RandomGenerator, pos: Vector3<i32>, placed: &BlockState) {
        let seed = random.next_i64();
        let Some(id) = get_block_entity_id(block_of(placed).name) else {
            return;
        };
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", id.to_owned());
        nbt.put_int("x", pos.x);
        nbt.put_int("y", pos.y);
        nbt.put_int("z", pos.z);
        nbt.put_string("LootTable", self.loot_table.clone());
        nbt.put_long("LootTableSeed", seed);
        world.add_block_entity(&pos, nbt);
    }
}

fn is_lava(state: &BlockState) -> bool {
    block_of(state).id == Block::LAVA.id
}

fn is_chest(block: &Block) -> bool {
    block.id == Block::CHEST.id || block.id == Block::TRAPPED_CHEST.id
}

fn is_spawner(state: &BlockState) -> bool {
    block_of(state).id == Block::SPAWNER.id
}

/// Whether the block has `HORIZONTAL_FACING`: a `facing` that never points up or down.
fn is_horizontal_facing(state: &BlockState) -> bool {
    block_of(state).states.iter().all(|other| {
        pairs(other)
            .iter()
            .all(|(key, value)| *key != "facing" || matches!(*value, "north" | "south" | "east" | "west"))
    }) && pairs(state).iter().any(|(key, _)| *key == "facing")
}

/// A slab below a loot block made double.
fn solidify(world: &mut dyn FeatureWorld, pos: Vector3<i32>) {
    let below = state(world, pos);
    if pairs(below).iter().any(|(key, _)| *key == "type") && block_of(below).name.ends_with("_slab") {
        world.set_block_state(&pos, with(below, "type", "double"));
    }
}

/// `Direction.Plane.HORIZONTAL`: north, east, south, west, with whether the axis is X and the
/// direction positive.
const HORIZONTAL: [(Horizontal, bool, bool); 4] = [
    (Horizontal::North, false, false),
    (Horizontal::East, true, true),
    (Horizontal::South, false, true),
    (Horizontal::West, true, false),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Horizontal {
    North,
    East,
    South,
    West,
}

fn offset(pos: Vector3<i32>, direction: Horizontal, distance: i32) -> Vector3<i32> {
    match direction {
        Horizontal::North => Vector3::new(pos.x, pos.y, pos.z - distance),
        Horizontal::South => Vector3::new(pos.x, pos.y, pos.z + distance),
        Horizontal::East => Vector3::new(pos.x + distance, pos.y, pos.z),
        Horizontal::West => Vector3::new(pos.x - distance, pos.y, pos.z),
    }
}

fn opposite(direction: Horizontal) -> Horizontal {
    match direction {
        Horizontal::North => Horizontal::South,
        Horizontal::South => Horizontal::North,
        Horizontal::East => Horizontal::West,
        Horizontal::West => Horizontal::East,
    }
}

fn clockwise(direction: Horizontal) -> Horizontal {
    match direction {
        Horizontal::North => Horizontal::East,
        Horizontal::East => Horizontal::South,
        Horizontal::South => Horizontal::West,
        Horizontal::West => Horizontal::North,
    }
}

fn facing_axis_x(direction: Horizontal) -> bool {
    matches!(direction, Horizontal::East | Horizontal::West)
}

fn facing_positive(direction: Horizontal) -> bool {
    matches!(direction, Horizontal::East | Horizontal::South)
}

fn facing_name(direction: Horizontal) -> &'static str {
    match direction {
        Horizontal::North => "north",
        Horizontal::South => "south",
        Horizontal::East => "east",
        Horizontal::West => "west",
    }
}

fn facing_of(state: &BlockState) -> Horizontal {
    match pairs(state).iter().find(|(key, _)| *key == "facing").map(|(_, value)| *value) {
        Some("south") => Horizontal::South,
        Some("east") => Horizontal::East,
        Some("west") => Horizontal::West,
        _ => Horizontal::North,
    }
}

/// `GeneralUtils.orientateChest`: facing away from the last full wall, stopping at one with no
/// solid block across.
fn orientate_chest(world: &dyn FeatureView, pos: Vector3<i32>, chest: &'static BlockState) -> &'static BlockState {
    let mut wall = facing_of(chest);
    for (facing, _, _) in HORIZONTAL {
        if state(world, offset(pos, facing, 1)).is_full_cube() {
            wall = facing;
            if !state(world, offset(pos, opposite(facing), 1)).is_solid() {
                break;
            }
        }
    }
    with(chest, "facing", facing_name(opposite(wall)))
}

type Change = (u8, usize, pumpkin_data::placed_feature::PlacedFeature);

const UNDERGROUND_STRUCTURES: usize = 3;
const SURFACE_STRUCTURES: usize = 4;

/// `BiomeModifier.addFeatures`, when Repurposed Structures is loaded: each feature added to the
/// biomes of its `has_structure` tag (the ocean dungeons by name or temperature), in Fabric
/// API's order of the modification ids, then vanilla's deep monster room removed.
pub(super) fn biome_modifications(placed: &super::placed_features::InstalledFeatures) -> Result<(Vec<Change>, Vec<Change>)> {
    let folder = std::env::current_dir()?.join("mods");
    if !pumpkin_hybrid_compat::jar_reader::fabric_mod_ids(&folder).contains("repurposed_structures") {
        return Ok((Vec::new(), Vec::new()));
    }
    let tagged = |tag: &str| -> Vec<u8> {
        pumpkin_data::biome_tags::get(&format!("repurposed_structures:{tag}"))
            .map(|members| members.ids.iter().filter_map(|id| u8::try_from(*id).ok()).collect())
            .unwrap_or_default()
    };
    let named = |id: u8| -> (String, String, f32) {
        pumpkin_data::biome_registry::by_id(id).map_or((String::new(), String::new(), 0.0), |biome| {
            let (namespace, path) = biome.registry_id.split_once(':').unwrap_or(("minecraft", biome.registry_id));
            (namespace.to_owned(), path.to_owned(), biome.weather.base_temperature())
        })
    };
    // (modification id, step, biomes)
    let mut modifications: Vec<(String, usize, Vec<u8>)> = Vec::new();
    for name in [
        "dungeons/badlands", "dungeons/dark_forest", "dungeons/deep", "dungeons/desert", "dungeons/end", "dungeons/icy",
        "dungeons/jungle", "dungeons/mushroom", "dungeons/nether", "dungeons/snow", "dungeons/swamp",
    ] {
        modifications.push((name.to_owned(), UNDERGROUND_STRUCTURES, tagged(&format!("has_structure/{name}"))));
    }
    for name in ["wells/badlands", "wells/forest", "wells/mossy_stone", "wells/mushroom", "wells/nether", "wells/snow", "wells/cherry"] {
        modifications.push((name.to_owned(), SURFACE_STRUCTURES, tagged(&format!("has_structure/{name}"))));
    }
    let oceans = tagged("has_structure/dungeons/ocean");
    let any = |path: &str, words: &[&str]| words.iter().any(|word| path.contains(word));
    let ocean = |rule: &dyn Fn(&str, &str, f32) -> bool| -> Vec<u8> {
        oceans
            .iter()
            .copied()
            .filter(|id| {
                let (namespace, path, temperature) = named(*id);
                rule(&namespace, &path, temperature)
            })
            .collect()
    };
    let modded = |namespace: &str| namespace != "minecraft";
    modifications.push(("dungeons/ocean_neutral".to_owned(), UNDERGROUND_STRUCTURES, ocean(&|namespace, path, t| {
        !any(path, &["cold", "chilly", "frozen", "snow", "ice", "warm", "hot", "tropic", "lukewarm"]) || modded(namespace) && (0.5..0.9).contains(&t)
    })));
    modifications.push(("dungeons/ocean_cold".to_owned(), UNDERGROUND_STRUCTURES, ocean(&|namespace, path, t| {
        any(path, &["cold", "chilly"]) || modded(namespace) && (0.0..0.5).contains(&t)
    })));
    modifications.push(("dungeons/ocean_frozen".to_owned(), UNDERGROUND_STRUCTURES, ocean(&|namespace, path, t| {
        any(path, &["frozen", "snow", "ice"]) || modded(namespace) && t < 0.0
    })));
    modifications.push(("dungeons/ocean_lukewarm".to_owned(), UNDERGROUND_STRUCTURES, ocean(&|namespace, path, t| {
        any(path, &["lukewarm"]) || modded(namespace) && (0.9..1.5).contains(&t)
    })));
    modifications.push(("dungeons/ocean_warm".to_owned(), UNDERGROUND_STRUCTURES, ocean(&|namespace, path, t| {
        any(path, &["warm", "hot", "tropic"]) || modded(namespace) && t >= 1.5
    })));
    // `Identifier.compareTo`: the path, then the namespace, which is the same here.
    modifications.sort_by(|left, right| left.0.cmp(&right.0));
    let mut additions = Vec::new();
    for (name, step, biomes) in modifications {
        let id = format!("repurposed_structures:{name}");
        let Some((feature, _)) = placed.biome_placements.get(&id) else {
            // The stripped packs of the comparison leave some features out.
            continue;
        };
        additions.extend(biomes.into_iter().map(|biome| (biome, step, *feature)));
    }
    let removals = pumpkin_data::placed_feature::PlacedFeature::from_name("monster_room_deep")
        .map(|feature| {
            tagged("has_structure/dungeons/deep")
                .into_iter()
                .map(|biome| (biome, UNDERGROUND_STRUCTURES, feature))
                .collect()
        })
        .unwrap_or_default();
    Ok((additions, removals))
}

fn at(pos: Vector3<i32>, x: i32, y: i32, z: i32) -> Vector3<i32> {
    Vector3::new(pos.x + x, pos.y + y, pos.z + z)
}

fn default_of(block: &Block) -> &'static BlockState {
    block.default_state
}

/// `canSurvive` with the block's placement rules.
fn survives(world: &dyn FeatureWorld, placed: &'static BlockState, pos: Vector3<i32>) -> bool {
    world.can_place_at(placed, &BlockPos(pos))
}

fn same_chunk(a: Vector3<i32>, b: Vector3<i32>) -> bool {
    a.x >> 4 == b.x >> 4 && a.z >> 4 == b.z >> 4
}

/// `random.nextInt(n)` for a decoration's own draws.
fn below_n(random: &mut RandomGenerator, bound: i32) -> i32 {
    random.next_bounded_i32(bound)
}

/// A hanging column's length: `length - nextInt(nextInt(length) + 1)` above 3, else `nextInt(length)`.
fn column_length(random: &mut RandomGenerator, length: i32) -> i32 {
    if length > 3 {
        let inner = below_n(random, length) + 1;
        length - below_n(random, inner)
    } else {
        below_n(random, length)
    }
}

/// A chain's length check, which redraws on each test: `nextInt(nextInt(nextInt(8) + 1) + 1) + 1`.
fn chain_bound(random: &mut RandomGenerator) -> i32 {
    let first = below_n(random, 8) + 1;
    let second = below_n(random, first) + 1;
    below_n(random, second) + 1
}

/// The dimension's `infiniburn` block tag, read from the biome.
// shortcut: the dimension is told by the biome's `is_nether` / `is_end` tags, not the level key.
fn infiniburn(world: &dyn FeatureWorld, pos: Vector3<i32>) -> &'static str {
    let biome = world.biome(&pos).id;
    let in_tag = |tag: &str| {
        pumpkin_data::biome_tags::get(tag).is_some_and(|members| members.ids.contains(&u16::from(biome)))
    };
    if in_tag("minecraft:is_nether") {
        "minecraft:infiniburn_nether"
    } else if in_tag("minecraft:is_end") {
        "minecraft:infiniburn_end"
    } else {
        "minecraft:infiniburn_overworld"
    }
}

/// `StructureVineBreakage.FORTRESS_BLOCKS`.
fn fortress_block(state: &BlockState) -> bool {
    let id = block_of(state).id;
    tagged(state, "minecraft:base_stone_overworld")
        || tagged(state, "minecraft:stone_bricks")
        || tagged(state, "minecraft:dirt")
        || [
            Block::INFESTED_CHISELED_STONE_BRICKS.id,
            Block::INFESTED_CRACKED_STONE_BRICKS.id,
            Block::INFESTED_STONE_BRICKS.id,
            Block::INFESTED_MOSSY_STONE_BRICKS.id,
            Block::IRON_BARS.id,
        ]
        .contains(&id)
}

/// A vine column down from `start`, as the vine decorations hang it; `leaves` adds jungle
/// leaves beside its top under a ceiling.
fn vine_column(world: &mut dyn FeatureWorld, random: &mut RandomGenerator, start: Vector3<i32>, length: i32, leaves: bool) {
    let mut vine = start;
    let inner = below_n(random, length) + 1;
    let max_length = length - below_n(random, inner);
    let target = vine.y - max_length;
    let mut recorded = 0;
    while vine.y >= target && state(world, vine).is_air() {
        for (direction, _, _) in HORIZONTAL {
            let side = offset(vine, direction, 1);
            if !same_chunk(side, start) {
                continue;
            }
            if leaves
                && recorded == 0
                && state(world, at(vine, 0, 1, 0)).can_occlude()
                && state(world, side).is_air()
                && state(world, at(side, 0, 1, 0)).can_occlude()
            {
                world.set_block_state(&side, default_of(&Block::JUNGLE_LEAVES));
            }
            let current = with(default_of(&Block::VINE), facing_name(direction), "true");
            let above = state(world, at(vine, 0, 1, 0));
            if survives(world, current, vine) && block_of(state(world, side)).id != Block::MOSS_CARPET.id {
                world.set_block_state(&vine, with(current, "up", if above.can_occlude() { "true" } else { "false" }));
                recorded += 1;
                break;
            }
            if block_of(above).id == Block::VINE.id {
                world.set_block_state(&vine, with(above, "up", "false"));
                recorded += 1;
                break;
            }
        }
        vine.y -= 1;
    }
}

/// `StructurePowderSnow`, whose noise is seeded with the world's seed.
#[allow(clippy::cast_possible_truncation)]
fn powder_snow(world: &mut dyn FeatureWorld, origin: Vector3<i32>, range: i32) {
    static NOISE: std::sync::Mutex<Option<(i64, Arc<super::repurposed_processors::OpenSimplex2F>)>> = std::sync::Mutex::new(None);
    let seed = pumpkin_world::generation::structure::template::world_seed();
    let noise = {
        let mut cached = NOISE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match cached.as_ref() {
            Some((known, noise)) if *known == seed => Arc::clone(noise),
            _ => {
                let noise = Arc::new(super::repurposed_processors::OpenSimplex2F::new(seed));
                *cached = Some((seed, Arc::clone(&noise)));
                noise
            }
        }
    };
    let thresholds = f64::from(range) / 9.0;
    let snow = &Block::SNOW;
    for x in -range..=range {
        for z in -range..=range {
            let mut pos = at(origin, x, -1, z);
            let manip = noise.noise3_classic(f64::from(pos.x) / 8.0, 0.0, f64::from(pos.z) / 8.0);
            let distance = f64::from(x * x + z * z).sqrt() + manip;
            if distance >= f64::from(range) - 0.1 {
                continue;
            }
            for _ in 0..2 {
                pos.y -= 1;
                let below = state(world, pos);
                if below.can_occlude() && block_of(below).id != snow.id {
                    pos.y += 1;
                    break;
                }
            }
            let current = state(world, pos);
            let id = block_of(current).id;
            let layer = id == snow.id;
            if !(layer || current.is_air() || id == Block::SNOW_BLOCK.id) {
                continue;
            }
            let mut stage = (9.0 - distance / thresholds).clamp(0.0, 9.0) as i32;
            if layer {
                let layers = pairs(current)
                    .iter()
                    .find(|(key, _)| *key == "layers")
                    .and_then(|(_, value)| value.parse().ok())
                    .unwrap_or(1);
                stage = stage.max(layers);
            } else if id == Block::SNOW_BLOCK.id || id == Block::POWDER_SNOW.id {
                stage = 9;
            }
            let chosen = match stage {
                9 => default_of(&Block::POWDER_SNOW),
                8 => default_of(&Block::SNOW_BLOCK),
                _ => with(default_of(snow), "layers", &stage.clamp(1, 8).to_string()),
            };
            let dirtish = |state: &BlockState| {
                block_of(state).id == Block::DIRT_PATH.id || tagged(state, "minecraft:dirt") || tagged(state, "minecraft:ice")
            };
            if layer && !survives(world, chosen, pos) {
                let below_pos = at(pos, 0, -1, 0);
                let below = state(world, below_pos);
                if dirtish(below) || block_of(below).id == Block::POWDER_SNOW.id {
                    world.set_block_state(&below_pos, default_of(&Block::SNOW_BLOCK));
                }
            }
            if survives(world, default_of(snow), pos) {
                world.set_block_state(&pos, chosen);
            }
            if id == Block::SNOW_BLOCK.id || id == Block::POWDER_SNOW.id {
                let below_pos = at(pos, 0, -1, 0);
                if dirtish(state(world, below_pos)) {
                    world.set_block_state(&below_pos, default_of(&Block::POWDER_SNOW));
                }
            }
        }
    }
}

pub(super) fn tagged(state: &BlockState, tag: &str) -> bool {
    block_of(state).is_tagged_with(tag).unwrap_or(false)
}

impl Decorator {
    #[allow(clippy::too_many_lines)]
    fn place(&self, world: &mut dyn FeatureWorld, random: &mut RandomGenerator, origin: Vector3<i32>) {
        match self {
            Self::VineBreakage(attempts, length) => {
                let (min_y, max_y) = world.y_range();
                let plant = |state: &BlockState| tagged(state, "minecraft:replaceable_by_trees") || tagged(state, "minecraft:flowers");
                for _ in 0..*attempts {
                    let pos = at(origin, below_n(random, 7) - 3, below_n(random, 5) - 1, below_n(random, 7) - 3);
                    if !(fortress_block(state(world, pos)) && state(world, at(pos, 0, -1, 0)).is_air()) {
                        continue;
                    }
                    world.set_block_state(&pos, default_of(&Block::CAVE_AIR));
                    // It starts from the cave air it just set, so these loops find no plant.
                    let mut neighbour = state(world, pos);
                    for (direction, _, _) in HORIZONTAL {
                        let mut side = offset(pos, direction, 1);
                        while pos.y > min_y && pos.y < max_y - 1 && plant(neighbour) {
                            world.set_block_state(&side, default_of(&Block::CAVE_AIR));
                            side.y -= 1;
                            neighbour = state(world, side);
                        }
                    }
                    let mut above = at(pos, 0, 1, 0);
                    while pos.y > min_y && pos.y < max_y - 1 && plant(state(world, above)) {
                        world.set_block_state(&above, default_of(&Block::AIR));
                        above.y += 1;
                    }
                    vine_column(world, random, pos, *length, false);
                }
            }
            Self::VinesAndLeaves(attempts, length) => {
                for _ in 0..*attempts {
                    let pos = at(origin, below_n(random, 7) - 3, below_n(random, 4) - 1, below_n(random, 7) - 3);
                    if state(world, pos).is_air() {
                        vine_column(world, random, pos, *length, true);
                    }
                }
            }
            Self::Vines { attempts, length, xz_range, height_range } => {
                for _ in 0..*attempts {
                    let pos = at(
                        origin,
                        below_n(random, xz_range * 2 + 1) - xz_range,
                        below_n(random, *height_range) - 1,
                        below_n(random, xz_range * 2 + 1) - xz_range,
                    );
                    if !state(world, pos).is_air() {
                        continue;
                    }
                    let mut vine = pos;
                    let inner = below_n(random, *length) + 1;
                    let max_length = length - below_n(random, inner);
                    let target = vine.y - max_length;
                    while vine.y >= target && state(world, vine).is_air() {
                        for (direction, _, _) in HORIZONTAL {
                            let side = offset(vine, direction, 1);
                            if !same_chunk(side, vine) {
                                continue;
                            }
                            let current = with(default_of(&Block::VINE), facing_name(direction), "true");
                            let above = state(world, at(vine, 0, 1, 0));
                            if survives(world, current, vine) && block_of(state(world, side)).id != Block::MOSS_CARPET.id {
                                world.set_block_state(&vine, with(current, "up", if above.can_occlude() { "true" } else { "false" }));
                                break;
                            }
                            if block_of(above).id == Block::VINE.id {
                                world.set_block_state(&vine, with(above, "up", "false"));
                                break;
                            }
                        }
                        vine.y -= 1;
                    }
                }
            }
            Self::HangingMoss { attempts, length, xz_range, height_range } => {
                let moss = default_of(&Block::PALE_HANGING_MOSS);
                for _ in 0..*attempts {
                    let mut pos = at(
                        origin,
                        below_n(random, xz_range * 2 + 1) - xz_range,
                        below_n(random, *height_range) - 1,
                        below_n(random, xz_range * 2 + 1) - xz_range,
                    );
                    if !(state(world, pos).is_air() && survives(world, moss, pos)) {
                        continue;
                    }
                    if block_of(state(world, at(pos, 0, 1, 0))).id == Block::PALE_HANGING_MOSS.id {
                        continue;
                    }
                    let max_length = column_length(random, *length);
                    for current in 0..=max_length {
                        if current == max_length || !state(world, at(pos, 0, -1, 0)).is_air() {
                            world.set_block_state(&pos, with(moss, "tip", "true"));
                            break;
                        }
                        world.set_block_state(&pos, with(moss, "tip", "false"));
                        pos.y -= 1;
                    }
                }
            }
            Self::ShelfMushroom { attempts, xz_range, height_range } => {
                for _ in 0..*attempts {
                    let pos = at(
                        origin,
                        below_n(random, xz_range * 2 + 1) - xz_range,
                        below_n(random, height_range * 2 + 1) - height_range,
                        below_n(random, xz_range * 2 + 1) - xz_range,
                    );
                    if !state(world, pos).is_air() {
                        continue;
                    }
                    for (direction, _, _) in HORIZONTAL {
                        let side = offset(pos, direction, 1);
                        if !same_chunk(side, pos) {
                            continue;
                        }
                        let age = below_n(random, 2);
                        let mushroom = with(
                            with(default_of(&Block::SHELF_MUSHROOM), "age", if age == 0 { "0" } else { "1" }),
                            "facing",
                            facing_name(opposite(direction)),
                        );
                        if survives(world, mushroom, pos) && tagged(state(world, side), "repurposed_structures:shelf_mushroom_base_attachment") {
                            world.set_block_state(&pos, mushroom);
                            break;
                        }
                    }
                }
            }
            Self::Fire(attempts) => {
                let burns = infiniburn(world, origin);
                for _ in 0..*attempts {
                    let pos = at(origin, below_n(random, 7) - 3, -1, below_n(random, 7) - 3);
                    let below_pos = at(pos, 0, -1, 0);
                    let below = state(world, below_pos);
                    let id = block_of(below).id;
                    let soul = id == Block::SOUL_SOIL.id || id == Block::SOUL_SAND.id;
                    let replaceable = [Block::NETHER_BRICKS.id, Block::RED_NETHER_BRICKS.id, Block::CRIMSON_NYLIUM.id, Block::WARPED_NYLIUM.id].contains(&id);
                    if state(world, pos).is_air() && (replaceable || tagged(below, burns) || soul) {
                        if replaceable {
                            world.set_block_state(&below_pos, default_of(&Block::NETHERRACK));
                        }
                        world.set_block_state(&pos, default_of(if soul { &Block::SOUL_FIRE } else { &Block::FIRE }));
                    }
                }
            }
            Self::Seagrass(attempts) => {
                let tall = default_of(&Block::TALL_SEAGRASS);
                for _ in 0..*attempts {
                    let pos = at(origin, below_n(random, 7) - 3, -1, below_n(random, 7) - 3);
                    if block_of(state(world, pos)).id != Block::WATER.id {
                        continue;
                    }
                    let water_above = block_of(state(world, at(pos, 0, 1, 0))).id == Block::WATER.id;
                    if water_above && random.next_f32() < 0.33 && survives(world, tall, pos) {
                        world.set_block_state(&pos, with(tall, "half", "lower"));
                        world.set_block_state(&at(pos, 0, 1, 0), with(tall, "half", "upper"));
                    } else if survives(world, default_of(&Block::SEAGRASS), pos) {
                        world.set_block_state(&pos, default_of(&Block::SEAGRASS));
                    }
                }
            }
            Self::Netherwart(attempts) => {
                let wart = default_of(&Block::NETHER_WART);
                for _ in 0..*attempts {
                    let pos = at(origin, below_n(random, 10) - 5, -1, below_n(random, 10) - 5);
                    if survives(world, wart, pos) {
                        let age = below_n(random, 4).to_string();
                        world.set_block_state(&pos, with(wart, "age", &age));
                    }
                }
            }
            Self::Chains(attempts) => {
                let (min_y, _) = world.y_range();
                for _ in 0..*attempts {
                    let mut pos = at(origin, below_n(random, 11) - 5, below_n(random, 3) - 1, below_n(random, 11) - 5);
                    if !state(world, pos).is_air() {
                        continue;
                    }
                    let mut length = 0;
                    let mut exit_early = false;
                    while pos.y > min_y + 3 && length < chain_bound(random) {
                        if state(world, pos).is_air() {
                            let above = state(world, at(pos, 0, 1, 0));
                            if block_of(above).id == Block::IRON_CHAIN.id || above.is_side_solid(pumpkin_data::BlockDirection::Down) {
                                world.set_block_state(&pos, default_of(&Block::IRON_CHAIN));
                                length += 1;
                            }
                        } else {
                            exit_early = true;
                        }
                        pos.y -= 1;
                    }
                    if !exit_early && pos.y != min_y + 3 && random.next_f32() < 0.075 && state(world, pos).is_air() {
                        let nether = infiniburn(world, pos) == "minecraft:infiniburn_nether";
                        let lantern = default_of(if nether { &Block::SOUL_LANTERN } else { &Block::LANTERN });
                        world.set_block_state(&pos, with(lantern, "hanging", "true"));
                    }
                }
            }
            Self::EndRodChains(attempts) => {
                let (_, max_y) = world.y_range();
                let allowed = [
                    Block::IRON_CHAIN.id, Block::OBSIDIAN.id, Block::CRYING_OBSIDIAN.id, Block::PURPUR_BLOCK.id,
                    Block::PURPUR_PILLAR.id, Block::PURPUR_SLAB.id, Block::PURPUR_STAIRS.id,
                ];
                for _ in 0..*attempts {
                    let mut pos = at(origin, below_n(random, 7) - 3, -1, below_n(random, 7) - 3);
                    if !state(world, pos).is_air() {
                        continue;
                    }
                    let mut length = 0;
                    let mut exit_early = false;
                    while pos.y < max_y - 1 - 3 && length < chain_bound(random) {
                        if state(world, pos).is_air() {
                            let below_pos = at(pos, 0, -1, 0);
                            let below = state(world, below_pos);
                            if allowed.contains(&block_of(below).id) {
                                world.set_block_state(&pos, default_of(&Block::IRON_CHAIN));
                                if block_of(below).id == Block::PURPUR_SLAB.id {
                                    world.set_block_state(&below_pos, with(below, "type", "double"));
                                }
                                length += 1;
                            }
                        } else {
                            exit_early = true;
                        }
                        pos.y += 1;
                    }
                    if !exit_early
                        && pos.y != max_y - 1 - 3
                        && random.next_f32() < 0.475
                        && state(world, at(pos, 0, 1, 0)).is_air()
                        && state(world, pos).is_air()
                    {
                        world.set_block_state(&pos, with(default_of(&Block::END_ROD), "facing", "up"));
                    }
                }
            }
            Self::Chorus(attempts) => self.chorus(world, random, origin, *attempts),
            Self::PowderSnow(range) => powder_snow(world, origin, *range),
            Self::Grass(attempts, range) => {
                for _ in 0..*attempts {
                    let pos = at(origin, below_n(random, range * 2 + 1) - range, below_n(random, 3) - 1, below_n(random, range * 2 + 1) - range);
                    if !state(world, pos).is_air() {
                        continue;
                    }
                    let grass = default_of(&Block::SHORT_GRASS);
                    let tall = default_of(&Block::TALL_GRASS);
                    if (random.next_f32() < 0.45 || !state(world, at(pos, 0, 1, 0)).is_air()) && survives(world, grass, pos) {
                        world.set_block_state(&pos, grass);
                    } else if survives(world, tall, pos) {
                        world.set_block_state(&pos, with(tall, "half", "lower"));
                        world.set_block_state(&at(pos, 0, 1, 0), with(tall, "half", "upper"));
                    }
                }
            }
            Self::Flowers(attempts, range) => {
                let flowers = [
                    &Block::LILY_OF_THE_VALLEY, &Block::POPPY, &Block::DANDELION, &Block::CORNFLOWER, &Block::ORANGE_TULIP,
                    &Block::PINK_TULIP, &Block::RED_TULIP, &Block::WHITE_TULIP, &Block::ROSE_BUSH, &Block::LILAC, &Block::PEONY,
                ];
                for _ in 0..*attempts {
                    let pos = at(origin, below_n(random, range * 2 + 1) - range, below_n(random, 3) - 1, below_n(random, range * 2 + 1) - range);
                    if !state(world, pos).is_air() {
                        continue;
                    }
                    let chosen = flowers[below_n(random, flowers.len() as i32) as usize];
                    let flower = default_of(chosen);
                    if survives(world, flower, pos) {
                        let double = [Block::ROSE_BUSH.id, Block::LILAC.id, Block::PEONY.id].contains(&chosen.id);
                        if double && state(world, at(pos, 0, 1, 0)).is_air() {
                            world.set_block_state(&pos, with(flower, "half", "lower"));
                            world.set_block_state(&at(pos, 0, 1, 0), with(flower, "half", "upper"));
                        } else {
                            world.set_block_state(&pos, flower);
                        }
                    }
                }
            }
            Self::CrimsonPlants(attempts, length) => {
                for _ in 0..*attempts {
                    let mut pos = at(origin, below_n(random, 7) - 3, below_n(random, 4) - 1, below_n(random, 7) - 3);
                    if !state(world, pos).is_air() {
                        continue;
                    }
                    let (roots, fungus, vines, plant) = (
                        default_of(&Block::CRIMSON_ROOTS),
                        default_of(&Block::CRIMSON_FUNGUS),
                        default_of(&Block::WEEPING_VINES),
                        default_of(&Block::WEEPING_VINES_PLANT),
                    );
                    if random.next_f32() < 0.8 && survives(world, roots, pos) {
                        world.set_block_state(&pos, roots);
                    } else if survives(world, fungus, pos) {
                        world.set_block_state(&pos, fungus);
                    } else if survives(world, vines, pos) {
                        let max_length = column_length(random, *length);
                        for current in 0..=max_length {
                            if current == max_length || !state(world, at(pos, 0, -1, 0)).is_air() {
                                world.set_block_state(&pos, vines);
                                break;
                            }
                            world.set_block_state(&pos, plant);
                            pos.y -= 1;
                        }
                    }
                }
            }
            Self::WarpedPlants(attempts, length) => {
                for _ in 0..*attempts {
                    let mut pos = at(origin, below_n(random, 7) - 3, -1, below_n(random, 7) - 3);
                    if !state(world, pos).is_air() {
                        continue;
                    }
                    let (sprouts, roots, fungus, vines, plant) = (
                        default_of(&Block::NETHER_SPROUTS),
                        default_of(&Block::WARPED_ROOTS),
                        default_of(&Block::WARPED_FUNGUS),
                        default_of(&Block::TWISTING_VINES),
                        default_of(&Block::TWISTING_VINES_PLANT),
                    );
                    if random.next_f32() < 0.5 && survives(world, sprouts, pos) {
                        world.set_block_state(&pos, sprouts);
                    } else if random.next_f32() < 0.4 && survives(world, roots, pos) {
                        world.set_block_state(&pos, roots);
                    } else if random.next_f32() < 0.3 && survives(world, fungus, pos) {
                        world.set_block_state(&pos, fungus);
                    } else if survives(world, vines, pos) {
                        let max_length = column_length(random, *length);
                        for current in 0..=max_length {
                            if current == max_length || !state(world, at(pos, 0, 1, 0)).is_air() {
                                world.set_block_state(&pos, vines);
                                break;
                            }
                            world.set_block_state(&pos, plant);
                            pos.y += 1;
                        }
                    }
                }
            }
        }
    }

    fn chorus(&self, world: &mut dyn FeatureWorld, random: &mut RandomGenerator, origin: Vector3<i32>, attempts: i32) {
        let flower = default_of(&Block::CHORUS_FLOWER);
        let age = |value: i32| value.to_string();
        for _ in 0..attempts {
            let mut pos = at(origin, below_n(random, 7) - 3, -1, below_n(random, 7) - 3);
            if !(state(world, pos).is_air() && state(world, at(pos, 0, 1, 0)).is_air()) {
                continue;
            }
            pos.y -= 1;
            if !state(world, pos).can_occlude() {
                continue;
            }
            world.set_block_state(&pos, default_of(&Block::END_STONE));
            if random.next_f32() < 0.33 {
                pos.y += 1;
                let inner = below_n(random, 6) + 1;
                world.set_block_state(&pos, with(flower, "age", &age(5 - below_n(random, inner))));
                continue;
            }
            let mut valid = true;
            for (direction, _, _) in HORIZONTAL {
                if block_of(state(world, offset(pos, direction, 1))).id == Block::CHORUS_PLANT.id {
                    valid = false;
                    break;
                }
            }
            if !valid {
                continue;
            }
            pos.y += 1;
            let plant = with(with(default_of(&Block::CHORUS_PLANT), "down", "true"), "up", "true");
            world.set_block_state(&pos, plant);
            let (direction, _, _) = HORIZONTAL[below_n(random, 4) as usize];
            if !(random.next_f32() < 0.33) && state(world, offset(pos, direction, 1)).is_air() {
                pos.y += 1;
                let branch = with(with(default_of(&Block::CHORUS_PLANT), "down", "true"), facing_name(direction), "true");
                world.set_block_state(&pos, branch);
                let side = offset(pos, direction, 1);
                world.set_block_state(&side, with(flower, "age", &age(below_n(random, 5))));
            } else {
                pos.y += 1;
                let inner = below_n(random, 6) + 1;
                world.set_block_state(&pos, with(flower, "age", &age(5 - below_n(random, inner))));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_turn_about_their_pivot_as_vanilla() {
        let pivot = Vector3::new(2, 0, 3);
        let pos = Vector3::new(1, 4, 0);
        assert_eq!(transform(pos, pumpkin_data::Rotation::None, pivot), pos);
        assert_eq!(transform(pos, pumpkin_data::Rotation::Clockwise90, pivot), Vector3::new(5, 4, 2));
        assert_eq!(transform(pos, pumpkin_data::Rotation::CounterClockwise90, pivot), Vector3::new(-1, 4, 4));
        assert_eq!(transform(pos, pumpkin_data::Rotation::Rotate180, pivot), Vector3::new(3, 4, 6));
    }
}
