//! What a code mod does to jigsaw structures: its structure processors, and the buildings it adds
//! to template pools as the server starts. It runs on the generation's workers without the
//! module's lock.
//!
//! shortcut: Cobblemon's processors by their ids, and its limits of buildings by its templates'
//! names, as its classes and its `StructurePoolGeneratorMixin` have them; give them the mod's
//! compiled classes when another mod has its own.

use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

use super::{Result, jigsaw, material, repurposed_processors};
use pumpkin_data::{Block, BlockState, structures::Structure};
use pumpkin_hybrid_compat::worldgen::jigsaw_resources::ProcessorPredicate;
use pumpkin_util::{
    math::vector3::Vector3,
    random::{RandomImpl, hash_block_pos, legacy_rand::LegacyRand},
};
use pumpkin_world::generation::structure::{
    CustomGenerator,
    structures::{
        StructureGeneratorContext, StructurePieceBase, StructurePosition,
        jigsaw::{
            JigsawGenerator, JigsawProjection, PoolElement, PoolElementKind, PoolElementStructurePiece, ProcessorListRef,
            TemplatePool, register_dynamic_template_pool,
        },
        jigsaw_placement::install_element_filter,
    },
    template::{CustomBlock, StructureProcessor, processor::{CustomProcessor, RuleTest}},
};
use serde::Deserialize;

/// Whether a processor list has a height range, which the structures' generators check.
static HEIGHT_RANGES: AtomicBool = AtomicBool::new(false);

/// `HeightRangeStructureProcessor`: a start is valid with its piece's bottom in the range.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeightRange {
    min_offset: i32,
    max_offset: i32,
    #[serde(default = "sea_level")]
    reference: String,
}

fn sea_level() -> String {
    "sea_level".to_owned()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockPair {
    first: String,
    second: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase", deny_unknown_fields)]
enum Transformer {
    #[serde(rename = "NONE")]
    None {},
    #[serde(rename = "BERRY_TRANSFORM")]
    Berry { min_age: i32, max_age: i32, is_wild: bool },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PooledStates {
    target_block_pairs: Vec<BlockPair>,
    transformer: Transformer,
    rules: Vec<ProcessorPredicate>,
    probability: f32,
}

enum Processor {
    Height(HeightRange),
    /// `RandomizedStructureMappedBlockStatePairProcessor`.
    Pooled { pairs: Vec<[&'static Block; 2]>, transformer: Transformer, rules: Vec<RuleTest>, probability: f32 },
}

/// A processor of a code mod; one the host does not know changes nothing.
pub(super) fn compile(processor: &str, config: serde_json::Value) -> Result<StructureProcessor> {
    let compiled = match processor {
        "cobblemon:height_range" => {
            HEIGHT_RANGES.store(true, Ordering::Relaxed);
            Processor::Height(serde_json::from_value(config)?)
        }
        "cobblemon:random_pooled_states" => {
            let read: PooledStates = serde_json::from_value(config)?;
            let block = |name: &str| material::block_by_name(name).ok_or_else(|| format!("bloque {name} desconocido"));
            Processor::Pooled {
                pairs: read
                    .target_block_pairs
                    .iter()
                    .map(|pair| Ok([block(&pair.first)?, block(&pair.second)?]))
                    .collect::<Result<_>>()?,
                transformer: read.transformer,
                rules: read.rules.into_iter().map(jigsaw::predicate).collect::<Result<_>>()?,
                probability: read.probability,
            }
        }
        _ => {
            println!("Generación Fabric: procesador {processor} sin efecto");
            return Ok(StructureProcessor::Nop);
        }
    };
    repurposed_processors::ensure_installed()?;
    Ok(StructureProcessor::Custom(CustomProcessor(Arc::new(compiled))))
}

/// `processBlock` of a code mod's processor.
pub(super) fn process(custom: &CustomProcessor, block: &CustomBlock<'_>) -> (Vector3<i32>, &'static BlockState) {
    let kept = (block.pos, block.state);
    let Some(Processor::Pooled { pairs, transformer, rules, probability }) = custom.0.downcast_ref::<Processor>() else {
        return kept;
    };
    // shortcut: seeded by the piece, not by its start as vanilla's pivot, so the farms of a village
    // differ; the mod then draws from the pair without a seed, so no block is the same twice there.
    let pivot = block.piece_pos.unwrap_or(block.pos);
    let hash = pivot.y.wrapping_add(pivot.z.wrapping_mul(31)).wrapping_mul(31).wrapping_add(pivot.x);
    let mut random = LegacyRand::from_seed(i64::from(hash) as u64);
    if random.next_f32() >= *probability {
        return kept;
    }
    let mut own = LegacyRand::from_seed(hash_block_pos(block.pos.x, block.pos.y, block.pos.z) as u64);
    if pairs.is_empty() || !rules.iter().any(|rule| rule.test(block.state, block.pos, &mut own)) {
        return kept;
    }
    let pair = pairs[random.next_bounded_i32(pairs.len() as i32) as usize];
    let chosen = pair[usize::from(rand::random::<bool>())].default_state.id;
    let made = match *transformer {
        Transformer::None {} => chosen,
        Transformer::Berry { min_age, max_age, is_wild } => {
            let age = rand::random_range(min_age..=max_age.max(min_age)).to_string();
            let aged = super::server_mixins::with_property(chosen, "age", &age).unwrap_or(chosen);
            super::server_mixins::with_property(aged, "generated", if is_wild { "true" } else { "false" }).unwrap_or(aged)
        }
    };
    (block.pos, made.to_state())
}

/// The generator of a jigsaw structure whose pieces may have a height range: vanilla's, whose
/// start is none with a piece out of its range.
pub(super) fn generator(structure: &Structure) -> Option<CustomGenerator> {
    if !HEIGHT_RANGES.load(Ordering::Relaxed) {
        return None;
    }
    let mut generator = JigsawGenerator::new(structure.start_pool?, structure.size?)
        .with_pool_aliases(structure.pool_aliases)
        .with_expansion_hack(structure.use_expansion_hack.unwrap_or(false));
    if let Some(start) = structure.start_jigsaw_name {
        generator = generator.with_start_jigsaw(start);
    }
    Some(Box::new(move |mut context, valid_biome| {
        let start = generator.get_structure_position_checked(
            StructureGeneratorContext {
                random: context.random,
                height_sampler: context.height_sampler.as_deref_mut().map(|sampler| sampler as _),
                ..context
            },
            valid_biome,
        )?;
        in_range(&start, context.sea_level, &mut |x, z, floor| {
            context.height_sampler.as_deref_mut().map_or(context.sea_level, |sampler| {
                if floor { sampler.estimate_ocean_floor_height(x, z) } else { sampler.estimate_height(x, z) }
            })
        })
        .then_some(start)
    }))
}

fn in_range(start: &StructurePosition, sea_level: i32, height: &mut dyn FnMut(i32, i32, bool) -> i32) -> bool {
    let collector = start.collector.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    collector.pieces.iter().all(|piece| {
        let Some(own) = piece.as_any().downcast_ref::<PoolElementStructurePiece>() else { return true };
        let PoolElementKind::Single { processors, .. } = &own.element.kind else { return true };
        let list = processors.resolve();
        // The first of the list, as the mod reads it.
        let Some(range) = list.iter().find_map(|processor| match processor {
            StructureProcessor::Custom(custom) => match custom.0.downcast_ref::<Processor>() {
                Some(Processor::Height(range)) => Some(range),
                _ => None,
            },
            _ => None,
        }) else {
            return true;
        };
        let bounds = own.piece.bounding_box;
        let reference = if range.reference == "sea_level" {
            sea_level
        } else {
            let center = |min: i32, max: i32| min + (max - min + 1) / 2;
            height(
                center(bounds.min.x, bounds.max.x),
                center(bounds.min.z, bounds.max.z),
                range.reference.starts_with("ocean_floor"),
            )
        };
        (reference + range.min_offset..=reference + range.max_offset).contains(&bounds.min.y)
    })
}

/// A building a mod adds to a pool: `SinglePoolElement.single(template, processors)` with its
/// projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Building {
    pub template: String,
    pub processors: String,
    pub rigid: bool,
}

impl Building {
    fn element(&self, weight: u32) -> Arc<PoolElement> {
        Arc::new(PoolElement {
            weight,
            projection: if self.rigid { JigsawProjection::Rigid } else { JigsawProjection::TerrainMatching },
            kind: PoolElementKind::Single {
                template: self.template.clone(),
                resolved_template: None,
                processors: ProcessorListRef::Named(self.processors.clone()),
                legacy: false,
                liquid_override: None,
            },
            ground_level_delta: None,
        })
    }
}

/// `pool.templates.add(building)`: once more in the pool's list, which is its weight.
pub(super) fn add_building(pool: &str, building: &Building) -> Option<()> {
    let old = TemplatePool::discover(pool)?;
    let mut elements = old.elements().to_vec();
    let known = elements.iter_mut().rfind(|element| template_of(element) == Some(building.template.as_str()));
    match known {
        Some(known) => *known = building.element(known.weight + 1),
        None => elements.push(building.element(1)),
    }
    register_dynamic_template_pool(pool, Arc::new(TemplatePool::new(old.id.clone(), old.fallback.clone(), elements)));
    install_element_filter(|element, pieces| {
        limit_of(element).is_none_or(|(group, most)| {
            pieces.iter().filter(|piece| limit_of(&piece.element).is_some_and(|(other, _)| other == group)).count() < most
        })
    });
    Some(())
}

fn template_of(element: &PoolElement) -> Option<&str> {
    match &element.kind {
        PoolElementKind::Single { template, .. } => Some(template),
        _ => None,
    }
}

/// The group a building is of, and how many of the group a structure may have.
fn limit_of(element: &PoolElement) -> Option<(&'static str, usize)> {
    let name = template_of(element)?.strip_prefix("cobblemon:village_")?;
    if name.ends_with("_pokecenter") {
        Some(("pokecenter", 1))
    } else if name.ends_with("_berry_small") || name.ends_with("_berry_large") {
        Some(("berry_farm", 2))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_building_added_again_weighs_more_and_is_limited() {
        let pool = "minecraft:village/plains/houses";
        let before: u32 = TemplatePool::discover(pool).unwrap().elements().iter().map(|element| element.weight).sum();
        let building = Building {
            template: "cobblemon:village_plains/village_plains_pokecenter".to_owned(),
            processors: "minecraft:empty".to_owned(),
            rigid: true,
        };
        for _ in 0..36 {
            add_building(pool, &building).unwrap();
        }
        let after = TemplatePool::discover(pool).unwrap();
        assert_eq!(after.elements().iter().map(|element| element.weight).sum::<u32>(), before + 36);
        assert_eq!(after.elements().last().unwrap().weight, 36);
        assert_eq!(limit_of(after.elements().last().unwrap()), Some(("pokecenter", 1)));
        assert_eq!(limit_of(&after.elements()[0]), None);
    }

    #[test]
    fn reads_the_mods_processors() {
        let range: HeightRange = serde_json::from_str(r#"{"max_offset":250,"min_offset":-7}"#).unwrap();
        assert_eq!((range.min_offset, range.max_offset, range.reference.as_str()), (-7, 250, "sea_level"));
        let berries: Transformer =
            serde_json::from_str(r#"{"isWild":false,"maxAge":3,"minAge":1,"type":"BERRY_TRANSFORM"}"#).unwrap();
        assert!(matches!(berries, Transformer::Berry { min_age: 1, max_age: 3, is_wild: false }));
    }
}
