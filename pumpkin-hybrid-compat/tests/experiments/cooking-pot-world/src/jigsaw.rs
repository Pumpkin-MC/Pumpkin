use super::formations_processors::Processor as Formations;
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::Arc,
};

use pumpkin_data::{Block, processor_list::StaticProcessorList};
use pumpkin_hybrid_compat::{
    Result,
    worldgen::{
        jigsaw_resources::{
            BlockEntityModifier as EntityModifier, BlockList, FabricProcessor, FabricProcessorList,
            FabricTemplatePool, PoolElement as Definition, PositionPredicate, ProcessorListSource,
            ProcessorPredicate, Projection, TemplateElement,
        },
        jigsaw_structure::LiquidSettings,
    },
};
use pumpkin_world::generation::structure::{
    structures::{
        jigsaw::{JigsawProjection, PoolElement, PoolElementKind, ProcessorListRef, TemplatePool},
        jigsaw_placement::LiquidSettings as EngineLiquidSettings,
    },
    template::{
        StructureProcessor, StructureTemplate, all_template_names,
        processor::{
            Axis, BlockEntityModifier, BlockStateMatch, BlockTagFilter,
            IgnoredBlock, PosRuleTest, ProcessorRule, RottableBlocks, RuleTest,
        },
    },
};

type ProcessorLists = HashMap<String, Arc<[StructureProcessor]>>;

pub(super) fn processors(
    jars: Vec<(PathBuf, BTreeMap<String, FabricProcessorList>)>,
) -> Result<ProcessorLists> {
    let mut lists = HashMap::new();
    for (jar, definitions) in jars {
        for (id, definition) in definitions {
            let list = compile_processors(definition)
                .map_err(|error| format!("{}: processor_list {id}: {error}", jar.display()))?;
            if lists.insert(id.clone(), list).is_some() {
                return Err(format!("{}: processor_list {id} duplicada", jar.display()).into());
            }
        }
    }
    Ok(lists)
}

fn compile_processors(definition: FabricProcessorList) -> Result<Arc<[StructureProcessor]>> {
    definition
        .processors
        .into_iter()
        .map(compile_processor)
        .collect::<Result<Arc<[_]>>>()
}

fn formations(processor: Formations) -> Result<StructureProcessor> {
    Ok(StructureProcessor::Custom(processor.custom()?))
}

fn compile_processor(processor: FabricProcessor) -> Result<StructureProcessor> {
    let block_id = |name: &str| {
        super::material::block_by_name(name)
            .map(|block| block.id)
            .ok_or_else(|| format!("bloque {name} desconocido"))
    };
    match processor {
        FabricProcessor::Rule { rules, .. } => {
            let rules = rules
                    .into_iter()
                    .map(|rule| {
                        Ok(ProcessorRule {
                            input_predicate: predicate(rule.input_predicate)?,
                            location_predicate: predicate(rule.location_predicate)?,
                            position_predicate: match rule.position_predicate {
                                PositionPredicate::AlwaysTrue => PosRuleTest::AlwaysTrue,
                                PositionPredicate::LinearPos {
                                    min_chance,
                                    max_chance,
                                    min_dist,
                                    max_dist,
                                } => PosRuleTest::LinearPos {
                                    min_dist,
                                    max_dist,
                                    min_chance,
                                    max_chance,
                                },
                                PositionPredicate::AxisAlignedLinearPos {
                                    axis,
                                    min_chance,
                                    max_chance,
                                    min_dist,
                                    max_dist,
                                } => PosRuleTest::AxisAlignedLinearPos {
                                    axis: match axis.as_str() {
                                        "x" => Axis::X,
                                        "z" => Axis::Z,
                                        _ => Axis::Y,
                                    },
                                    min_dist,
                                    max_dist,
                                    min_chance,
                                    max_chance,
                                },
                                PositionPredicate::PieceOriginAxisAlignedLinearPos {
                                    axis,
                                    min_chance,
                                    max_chance,
                                    min_dist,
                                    max_dist,
                                } => PosRuleTest::PieceOriginAxisAlignedLinearPos {
                                    axis: match axis.as_str() {
                                        "x" => Axis::X,
                                        "z" => Axis::Z,
                                        _ => Axis::Y,
                                    },
                                    min_dist,
                                    max_dist,
                                    min_chance,
                                    max_chance,
                                },
                                PositionPredicate::YValue {
                                    min_y_value,
                                    max_y_value,
                                } => PosRuleTest::YValue {
                                    min: min_y_value,
                                    max: max_y_value,
                                },
                            },
                            output_state: super::material::block_state(rule.output_state)?,
                            block_entity_modifier: match rule.block_entity_modifier {
                                None | Some(EntityModifier::Passthrough {}) => None,
                                Some(EntityModifier::Clear {}) => Some(BlockEntityModifier::Clear),
                                // shortcut: the engine merges the top-level keys; vanilla
                                // `CompoundTag.merge` also merges nested compounds.
                                Some(EntityModifier::AppendStatic { data }) => {
                                    let pumpkin_nbt::tag::NbtTag::Compound(data) =
                                        pumpkin_core::data::datapack::dynamic_registry_loader::json_to_nbt_tag(
                                            &serde_json::Value::Object(data),
                                        )
                                    else {
                                        unreachable!("a JSON object becomes a compound");
                                    };
                                    Some(BlockEntityModifier::AppendStatic { data })
                                }
                                Some(EntityModifier::AppendLoot { loot_table }) => {
                                    Some(BlockEntityModifier::AppendLoot { loot_table })
                                }
                            },
                        })
                    })
                    .collect::<Result<_>>()?;
            Ok(StructureProcessor::Rule(rules))
        }
        FabricProcessor::Gravity { heightmap, offset } => Ok(StructureProcessor::Gravity {
            heightmap: match heightmap.as_str() {
                "WORLD_SURFACE" => pumpkin_util::HeightMap::WorldSurface,
                "OCEAN_FLOOR_WG" => pumpkin_util::HeightMap::OceanFloorWg,
                "OCEAN_FLOOR" => pumpkin_util::HeightMap::OceanFloor,
                "MOTION_BLOCKING" => pumpkin_util::HeightMap::MotionBlocking,
                "MOTION_BLOCKING_NO_LEAVES" => pumpkin_util::HeightMap::MotionBlockingNoLeaves,
                // The reader rejects any other name.
                _ => pumpkin_util::HeightMap::WorldSurfaceWg,
            },
            offset,
        }),
        FabricProcessor::BlockRot {
            integrity,
            rottable_blocks,
        } => Ok(StructureProcessor::BlockRot {
            integrity,
            rottable_blocks: match rottable_blocks {
                None => None,
                Some(BlockList::One(tag)) if tag.starts_with('#') => {
                    Some(RottableBlocks::Tag(BlockTagFilter::from_tag_str(&tag)))
                }
                Some(BlockList::One(block)) => Some(RottableBlocks::Block(block_id(&block)?)),
                Some(BlockList::Many(blocks)) => Some(RottableBlocks::List(
                    blocks
                        .iter()
                        .map(|block| block_id(block))
                        .collect::<std::result::Result<_, _>>()?,
                )),
            },
        }),
        FabricProcessor::BlockAge { mossiness } => Ok(StructureProcessor::BlockAge { mossiness }),
        FabricProcessor::BlockIgnore { blocks } => Ok(StructureProcessor::BlockIgnore(
            blocks
                .into_iter()
                .map(|block| {
                    // `BlockIgnoreProcessor` compares blocks, not states.
                    Ok(IgnoredBlock {
                        block_id: super::material::block_state(block)?.id.to_block_id(),
                        properties: None,
                    })
                })
                .collect::<Result<_>>()?,
        )),
        FabricProcessor::ProtectedBlocks { value } => Ok(StructureProcessor::ProtectedBlocks(
            BlockTagFilter::from_tag_str(&value),
        )),
        FabricProcessor::BlackstoneReplace {} => Ok(StructureProcessor::BlackstoneReplace),
        FabricProcessor::JigsawReplacement {} => Ok(StructureProcessor::JigsawReplacement),
        FabricProcessor::LavaSubmergedBlock {} => Ok(StructureProcessor::LavaSubmergedBlock),
        FabricProcessor::Capped { limit, delegate } => Ok(StructureProcessor::Capped {
            limit,
            delegate: Box::new(compile_processor(*delegate)?),
        }),
        FabricProcessor::Nop {} => Ok(StructureProcessor::Nop),
        FabricProcessor::Code { processor, config } => super::code_structures::compile(&processor, config),
        FabricProcessor::Repurposed { rs } => super::repurposed_processors::compile(rs, &compile_processor),
        FabricProcessor::FormationsBiomeReplacements {} => {
            formations(Formations::BiomeReplacements)
        }
        FabricProcessor::FormationsBlockAge {
            mossy_chance,
            degradation_chance,
            disintegration_chance,
        } => formations(Formations::BlockAge {
            mossiness: mossy_chance,
            degradation: degradation_chance,
            disintegration: disintegration_chance,
        }),
        FabricProcessor::FormationsBedColor {} => formations(Formations::BedColor),
        FabricProcessor::FormationsPlantGrowth {
            min_growth,
            max_growth,
        } => formations(Formations::PlantGrowth {
            min: min_growth,
            max: max_growth,
        }),
        FabricProcessor::FormationsBookshelves {
            slot_fill_chance,
            levels,
            min_levels,
            max_levels,
            allow_curses,
        } => {
            // As the codec: both bounds, or `levels` (10 by default) for both.
            let (min_levels, max_levels) = match (min_levels, max_levels) {
                (Some(min), Some(max)) => (min, max),
                _ => (levels.unwrap_or(10), levels.unwrap_or(10)),
            };
            formations(Formations::Bookshelves {
                chance: slot_fill_chance,
                min_levels,
                max_levels,
                allow_curses,
            })
        }
        FabricProcessor::FormationsBrewingStands {
            slot_fill_chance, ..
        } => formations(Formations::BrewingStands {
            chance: slot_fill_chance,
        }),
        FabricProcessor::FormationsRespawnAnchors {
            min_charges,
            max_charges,
        } => formations(Formations::RespawnAnchors {
            min: min_charges,
            max: max_charges,
        }),
    }
}

pub(super) fn predicate(definition: ProcessorPredicate) -> Result<RuleTest> {
    let block_id = |name: &str| {
        super::material::block_by_name(name)
            .map(|block| block.id)
            .ok_or_else(|| format!("bloque {name} desconocido"))
    };
    Ok(match definition {
        ProcessorPredicate::AlwaysTrue {} => RuleTest::AlwaysTrue,
        ProcessorPredicate::MatterPhase {
            phase_to_test_for,
            invert_condition,
        } => {
            use pumpkin_world::generation::structure::template::processor::MatterPhase;
            RuleTest::MatterPhase {
                phase: match phase_to_test_for.as_str() {
                    "SOLID" => MatterPhase::Solid,
                    "LIQUID" => MatterPhase::Liquid,
                    "AIR" => MatterPhase::Air,
                    "AIR_RAIL_OR_CHAIN" => MatterPhase::AirRailOrChain,
                    _ => MatterPhase::LiquidRailOrChain,
                },
                invert: invert_condition,
            }
        }
        ProcessorPredicate::BlockMatch { block } => RuleTest::BlockMatch(block_id(&block)?),
        ProcessorPredicate::RandomBlockMatch { block, probability } => RuleTest::RandomBlockMatch {
            block: block_id(&block)?,
            probability,
        },
        ProcessorPredicate::HeightMatch {
            min_inclusive,
            max_inclusive,
        } => RuleTest::HeightMatch {
            min_inclusive,
            max_inclusive,
        },
        ProcessorPredicate::TagMatch { tag } => {
            RuleTest::TagMatch(BlockTagFilter::from_tag_str(&tag))
        }
        ProcessorPredicate::BlockStateMatch { block_state } => {
            RuleTest::BlockStateMatch(exact_state(block_state)?)
        }
        ProcessorPredicate::RandomBlockStateMatch {
            block_state,
            probability,
        } => RuleTest::RandomBlockStateMatch {
            match_state: exact_state(block_state)?,
            probability,
        },
    })
}

/// `BlockStateMatchTest` compares whole states, so every property of the decoded state is kept,
/// defaults included.
fn exact_state(
    block_state: pumpkin_hybrid_compat::worldgen::MaterialBlock,
) -> Result<BlockStateMatch> {
    let state = super::material::block_state(block_state)?;
    let block_id = state.id.to_block_id();
    let properties = Block::from_id(block_id)
        .properties(state.id)
        .map(|properties| properties.to_props())
        .unwrap_or_default();
    Ok(BlockStateMatch {
        block_id,
        properties,
    })
}

pub(super) fn pools(
    jars: Vec<(PathBuf, BTreeMap<String, FabricTemplatePool>)>,
    templates: &HashMap<String, Arc<[u8]>>,
    processors: &ProcessorLists,
) -> Result<HashMap<String, Arc<TemplatePool>>> {
    let mut pools = HashMap::new();
    for (jar, definitions) in jars {
        for (id, definition) in definitions {
            let elements = definition
                .elements
                .into_iter()
                .map(|entry| {
                    let ground_level_delta = match &entry.element {
                        Definition::Single(element) => element
                            .ground_level
                            .map(|delta| i32::try_from(delta).unwrap_or(i32::MAX)),
                        _ => None,
                    };
                    let (kind, projection) = element_kind(entry.element, templates, processors)?;
                    Ok(Arc::new(PoolElement {
                        kind,
                        projection,
                        weight: entry.weight,
                        ground_level_delta,
                    }))
                })
                .collect::<Result<_>>()
                .map_err(|error| format!("{}: template_pool {id}: {error}", jar.display()))?;
            let pool = TemplatePool::new(id.clone(), definition.fallback, elements);
            if pools.insert(id.clone(), Arc::new(pool)).is_some() {
                return Err(format!("{}: template_pool {id} duplicado", jar.display()).into());
            }
        }
    }
    for (id, pool) in &pools {
        if !pools.contains_key(&pool.fallback) && TemplatePool::discover(&pool.fallback).is_none() {
            return Err(
                format!("template_pool {id}: fallback {} desconocido", pool.fallback).into(),
            );
        }
    }
    Ok(pools)
}

fn element_kind(
    element: Definition,
    templates: &HashMap<String, Arc<[u8]>>,
    processors: &ProcessorLists,
) -> Result<(PoolElementKind, JigsawProjection)> {
    Ok(match element {
        Definition::Empty { .. } => (PoolElementKind::Empty, JigsawProjection::Rigid),
        Definition::Single(element) => single(element, false, templates, processors)?,
        Definition::FormationsSingle(_) => unreachable!("validate turns it into Single"),
        Definition::LegacySingle(element) => single(element, true, templates, processors)?,
        Definition::LegacyOceanBottom(element) => {
            super::repurposed::mark_ocean_bottom(&element.location);
            single(element, true, templates, processors)?
        }
        Definition::List {
            elements,
            projection,
        } => (
            PoolElementKind::List(
                elements
                    .into_iter()
                    .map(|element| Ok(element_kind(element, templates, processors)?.0))
                    .collect::<Result<_>>()?,
            ),
            projection_of(projection),
        ),
        Definition::Feature {
            feature,
            projection,
        } => {
            let name = feature
                .as_str()
                .ok_or("feature_pool_element: placed_feature en línea sin extraer")?;
            // Same key choice as the placed feature installer, so the lookup finds it.
            let key = pumpkin_data::placed_feature::PlacedFeature::from_name(name)
                .filter(|_| name.starts_with("minecraft:"))
                .unwrap_or_else(|| {
                    pumpkin_data::placed_feature::PlacedFeature::Dynamic(name.to_owned().leak())
                });
            (PoolElementKind::Feature(key), projection_of(projection))
        }
    })
}

fn single(
    element: TemplateElement,
    legacy: bool,
    templates: &HashMap<String, Arc<[u8]>>,
    processors: &ProcessorLists,
) -> Result<(PoolElementKind, JigsawProjection)> {
    // Vanilla `getOrCreate` turns a missing template into an empty one instead of failing.
    let resolved_template = (!templates.contains_key(&element.location)
        && !all_template_names().contains(&element.location.as_str()))
    .then(|| Arc::new(StructureTemplate::default()));
    let processors = match element.processors {
        ProcessorListSource::Named(name) => {
            if !processors.contains_key(&name) && StaticProcessorList::get(&name).is_none() {
                return Err(format!("processor_list {name} desconocida").into());
            }
            ProcessorListRef::Named(name)
        }
        ProcessorListSource::Inline(list) => ProcessorListRef::Inline(compile_processors(list)?),
    };
    Ok((
        PoolElementKind::Single {
            template: element.location,
            resolved_template,
            processors,
            legacy,
            liquid_override: element
                .override_liquid_settings
                .map(|settings| match settings {
                    LiquidSettings::ApplyWaterlogging => EngineLiquidSettings::ApplyWaterlog,
                    LiquidSettings::IgnoreWaterlogging => EngineLiquidSettings::IgnoreWaterlogDone,
                }),
        },
        projection_of(element.projection),
    ))
}

const fn projection_of(projection: Projection) -> JigsawProjection {
    match projection {
        Projection::Rigid => JigsawProjection::Rigid,
        Projection::TerrainMatching => JigsawProjection::TerrainMatching,
    }
}

#[cfg(test)]
mod tests {
    use super::StructureTemplate;
    use pumpkin_hybrid_compat::worldgen::fabric_worldgen;
    use std::path::PathBuf;

    #[test]
    #[ignore = "set PUMPKIN_FABRIC_FIELDS_JAR to the published Fields 1.1.0 JAR"]
    fn preserves_block_states_in_the_published_field_template() {
        let jar = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_FIELDS_JAR").unwrap());
        let data = fabric_worldgen(&jar).unwrap().unwrap();
        let template =
            StructureTemplate::from_nbt_bytes(&data.structure_templates["fields:field_e"]).unwrap();
        assert_eq!(
            (template.size.x, template.size.y, template.size.z),
            (45, 11, 33)
        );
        let palette = template.palettes()[0].blocks();
        for (name, expected) in [("minecraft:beetroots", 163), ("minecraft:farmland", 180)] {
            assert_eq!(
                palette
                    .iter()
                    .filter(|block| block.state.name == name)
                    .count(),
                expected
            );
        }
        assert!(palette.iter().any(|block| {
            block.state.name == "minecraft:farmland"
                && block
                    .state
                    .properties
                    .iter()
                    .any(|property| property.key_str() == "moisture" && property.value_str() == "7")
        }));
    }
}
