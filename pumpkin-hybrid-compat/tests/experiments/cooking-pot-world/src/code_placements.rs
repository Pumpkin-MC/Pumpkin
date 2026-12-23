//! The placement modifiers and block predicates a code mod registers, which run on the
//! generation's workers without the module's lock.
//!
//! shortcut: Cobblemon's, by their ids, as its classes do; give them the mod's compiled classes
//! when another mod has its own.

use super::Result;
use pumpkin_data::{Block, BlockState, BlockStateId};
use pumpkin_hybrid_compat::worldgen::FeaturePredicate;
use pumpkin_util::{HeightMap, math::{position::BlockPos, vector3::Vector3}, random::{RandomGenerator, RandomImpl}};
use pumpkin_world::{generation::{block_predicate::BlockPredicate, feature::configured_features::FeatureView}, world::BlockAccessor};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

/// A block predicate with a mod's among its parts, or one of the engine's.
pub(super) enum Check {
    Altitude(i32, i32),
    Biome(Option<Vec<String>>, Vec<String>),
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
    Engine(BlockPredicate),
}

pub(super) enum CodePlacement {
    Filter(Check),
    ConditionalRarity(Check, f32),
    Locate { check: Check, tries: i32, xz: i32, y: i32 },
    Beneath { heightmap: HeightMap, offset: i32, reach: Option<i32> },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Altitude {
    min: Option<i32>,
    max: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Biomes {
    included_biomes: Option<Vec<String>>,
    excluded_biomes: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConditionalRarity {
    predicate: FeaturePredicate,
    chance: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Locate {
    predicate: FeaturePredicate,
    max_tries: i32,
    xz_range: i32,
    y_range: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Beneath {
    heightmap: HeightMap,
    offset: i32,
    reach: Option<i32>,
}

fn read<T: DeserializeOwned>(id: &str, config: &Value) -> Result<T> {
    serde_json::from_value(config.clone()).map_err(|error| format!("{id}: {error}").into())
}

/// Whether a mod's predicate is in `predicate`, which then no engine predicate says.
pub(super) fn has_code(predicate: &FeaturePredicate) -> bool {
    match predicate {
        FeaturePredicate::Code { .. } => true,
        FeaturePredicate::AllOf { predicates } | FeaturePredicate::AnyOf { predicates } => predicates.iter().any(has_code),
        FeaturePredicate::Not { predicate } => has_code(predicate),
        _ => false,
    }
}

type Engine<'a> = dyn FnMut(&FeaturePredicate) -> Result<BlockPredicate> + 'a;

/// `predicate`, its parts that are the engine's made by `engine`.
pub(super) fn check(predicate: &FeaturePredicate, engine: &mut Engine) -> Result<Check> {
    if !has_code(predicate) {
        return Ok(Check::Engine(engine(predicate)?));
    }
    let mut all = |parts: &[FeaturePredicate]| parts.iter().map(|part| check(part, engine)).collect::<Result<Vec<_>>>();
    Ok(match predicate {
        FeaturePredicate::AllOf { predicates } => Check::All(all(predicates)?),
        FeaturePredicate::AnyOf { predicates } => Check::Any(all(predicates)?),
        FeaturePredicate::Not { predicate } => Check::Not(Box::new(check(predicate, engine)?)),
        FeaturePredicate::Code { predicate: id, config } => match id.as_str() {
            "cobblemon:altitude" => {
                let Altitude { min, max } = read(id, config)?;
                Check::Altitude(min.unwrap_or(i32::MIN), max.unwrap_or(i32::MAX))
            }
            "cobblemon:biome" => {
                let Biomes { included_biomes, excluded_biomes } = read(id, config)?;
                let tags = |list: Vec<String>| list.iter().map(|tag| tag.trim_start_matches('#').to_owned()).collect();
                Check::Biome(included_biomes.map(tags), excluded_biomes.map(tags).unwrap_or_default())
            }
            _ => return Err(format!("predicado {id} sin traducir").into()),
        },
        _ => unreachable!("has_code"),
    })
}

/// The modifier `id` of a mod, or `None` for one not known here.
pub(super) fn placement(id: &str, config: &Value, engine: &mut Engine) -> Result<Option<CodePlacement>> {
    Ok(Some(match id {
        "cobblemon:conditional_rarity_filter" => {
            let ConditionalRarity { predicate, chance } = read(id, config)?;
            CodePlacement::ConditionalRarity(check(&predicate, engine)?, 1.0 / chance as f32)
        }
        "cobblemon:locate_predicate" => {
            let Locate { predicate, max_tries, xz_range, y_range } = read(id, config)?;
            CodePlacement::Locate { check: check(&predicate, engine)?, tries: max_tries, xz: xz_range, y: y_range }
        }
        "cobblemon:beneath_heightmap" => {
            let Beneath { heightmap, offset, reach } = read(id, config)?;
            CodePlacement::Beneath { heightmap, offset, reach }
        }
        _ => return Ok(None),
    }))
}

/// A generation region as the engine's predicates read blocks.
struct Blocks<'a>(&'a dyn FeatureView);

// SAFETY: `BlockAccessor` asks for both, but a predicate reads its accessor on the thread that
// calls it, and this one lives only for that call.
unsafe impl Send for Blocks<'_> {}
unsafe impl Sync for Blocks<'_> {}

impl BlockAccessor for Blocks<'_> {
    fn get_block(&self, pos: &BlockPos) -> &'static Block {
        Block::from_state_id(self.get_block_state_id(pos))
    }
    fn get_block_state(&self, pos: &BlockPos) -> &'static BlockState {
        BlockState::from_id(self.get_block_state_id(pos))
    }
    fn get_block_state_id(&self, pos: &BlockPos) -> BlockStateId {
        self.0.block_state(&pos.0)
    }
    fn get_block_and_state(&self, pos: &BlockPos) -> (&'static Block, &'static BlockState) {
        (self.get_block(pos), self.get_block_state(pos))
    }
}

fn in_tag(biome: u8, tag: &str) -> bool {
    pumpkin_data::biome_tags::get(tag).is_some_and(|found| found.ids.iter().any(|&id| u8::try_from(id).ok() == Some(biome)))
}

impl Check {
    fn test(&self, view: &dyn FeatureView, pos: Vector3<i32>) -> bool {
        match self {
            Self::Altitude(min, max) => (*min..=*max).contains(&pos.y),
            Self::Biome(included, excluded) => {
                let biome = view.biome(&pos).id;
                included.as_ref().is_none_or(|tags| tags.iter().any(|tag| in_tag(biome, tag)))
                    && !excluded.iter().any(|tag| in_tag(biome, tag))
            }
            Self::All(parts) => parts.iter().all(|part| part.test(view, pos)),
            Self::Any(parts) => parts.iter().any(|part| part.test(view, pos)),
            Self::Not(part) => !part.test(view, pos),
            // Without the blocks' placement rules, which `would_survive` alone asks for.
            Self::Engine(predicate) => predicate.test_world(&Blocks(view), None, &BlockPos(pos)),
        }
    }
}

impl CodePlacement {
    pub(super) fn positions(&self, view: &dyn FeatureView, random: &mut RandomGenerator, pos: BlockPos) -> Vec<BlockPos> {
        let keep = |keep: bool| if keep { vec![pos] } else { Vec::new() };
        match self {
            Self::Filter(check) => keep(check.test(view, pos.0)),
            Self::ConditionalRarity(check, chance) => keep(!check.test(view, pos.0) || random.next_f32() < *chance),
            Self::Locate { check, tries, xz, y } => {
                for _ in 0..=*tries {
                    let x = pos.0.x + random.next_bounded_i32(xz + 1);
                    let up = pos.0.y + random.next_bounded_i32(2 * y + 1) - y;
                    let at = Vector3::new(x, up, pos.0.z + random.next_bounded_i32(xz + 1));
                    if check.test(view, at) {
                        return vec![BlockPos(at)];
                    }
                }
                Vec::new()
            }
            Self::Beneath { heightmap, offset, reach } => {
                let top = view.top_y(heightmap, pos.0.x, pos.0.z) + offset;
                let floor = reach.map_or(i32::MIN, |reach| top - reach).max(view.y_range().0);
                (floor + 1..=top).rev().map(|y| BlockPos::new(pos.0.x, y, pos.0.z)).collect()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_util::random::{get_seed, xoroshiro128::Xoroshiro};
    use serde_json::json;

    /// Air over stone from y = 64, everything in one biome.
    struct Flat;

    impl FeatureView for Flat {
        fn block_state(&self, pos: &Vector3<i32>) -> BlockStateId {
            if pos.y < 64 { Block::STONE.default_state.id } else { Block::AIR.default_state.id }
        }
        fn top_y(&self, _: &HeightMap, _: i32, _: i32) -> i32 {
            64
        }
        fn biome(&self, _: &Vector3<i32>) -> &'static pumpkin_data::chunk::Biome {
            &pumpkin_data::chunk::Biome::PLAINS
        }
        fn y_range(&self) -> (i32, i32) {
            (-64, 320)
        }
        fn center_chunk(&self) -> (i32, i32) {
            (0, 0)
        }
    }

    fn positions(id: &str, config: Value, y: i32) -> Vec<i32> {
        let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(get_seed()));
        let mut engine = |_: &FeaturePredicate| Ok(BlockPredicate::AlwaysTrue);
        let made = placement(id, &config, &mut engine).unwrap().unwrap();
        made.positions(&Flat, &mut random, BlockPos::new(0, y, 0)).iter().map(|pos| pos.0.y).collect()
    }

    #[test]
    fn places_as_the_mods_modifiers_do() {
        let beneath = |reach: Value| json!({"heightmap": "MOTION_BLOCKING_NO_LEAVES", "offset": -1, "reach": reach});
        assert_eq!(positions("cobblemon:beneath_heightmap", beneath(json!(3)), 0), [63, 62, 61]);
        // Down to the block above the lowest, as `y > getMinBuildHeight()`.
        assert_eq!(positions("cobblemon:beneath_heightmap", beneath(Value::Null), 0).last(), Some(&-63));
        let altitude = json!({"type": "pumpkin:code_predicate", "predicate": "cobblemon:altitude", "config": {"min": 70, "max": 79}});
        // Outside the range nothing is asked of the random.
        let rarity = json!({"chance": i32::MAX, "predicate": altitude});
        assert_eq!(positions("cobblemon:conditional_rarity_filter", rarity.clone(), 80), [80]);
        assert!(positions("cobblemon:conditional_rarity_filter", rarity, 79).is_empty());
        let locate = json!({"maxTries": 64, "xzRange": 8, "yRange": 1, "predicate": altitude});
        assert_eq!(positions("cobblemon:locate_predicate", locate.clone(), 69), [70]);
        assert!(positions("cobblemon:locate_predicate", locate, 60).is_empty());
    }
}
