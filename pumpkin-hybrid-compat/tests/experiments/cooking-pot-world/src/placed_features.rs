use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::Arc,
};

use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, Property, PropertyKey,
    configured_feature::ConfiguredFeature as ConfiguredKey,
    dynamic_tag,
    fluid::Fluid,
    placed_feature::PlacedFeature as Key,
    tag::{RegistryKey, Tag, get_tag_ids, get_tag_values},
};
use pumpkin_hybrid_compat::worldgen::jigsaw_resources::ProcessorListSource;
use pumpkin_hybrid_compat::{
    Result,
    checksum::digest,
    worldgen::{
        BlockSet, ColumnDirection, FabricConfiguredFeature, FabricPlacedFeature, FeatureDefinition,
        FeaturePredicate, FeatureSource, GeodeDefinition, HeightRange, MaterialBlock,
        MultifaceGrowth, NoiseNormalization, NoiseParameters, PlacedDefinition, PlacedSource,
        Placement, ScanDirection, StateProvider,
    },
};
use pumpkin_util::{
    math::{int_provider::IntProvider, pool::Weighted, vector3::Vector3},
    noise::perlin::{NoiseNormalization as EngineNormalization, NormalNoise, NormalNoiseOptions},
    random::legacy_rand::LegacyRand,
};
use pumpkin_world::generation::structure::structures::jigsaw::ProcessorListRef;
use pumpkin_world::{
    block::BlockStateCodec,
    generation::{
        block_predicate::{
            AllOfBlockPredicate, AnyOfBlockPredicate, BlockPredicate,
            InsideWorldBoundsBlockPredicate, MatchingBlockTagPredicate,
            MatchingBlocksBlockPredicate, MatchingBlocksWrapper, MatchingFluidsBlockPredicate,
            NotBlockPredicate, OffsetBlocksBlockPredicate, ReplaceableBlockPredicate,
            SolidBlockPredicate, UnobstructedBlockPredicate, VolumeMatchBlockPredicate,
            WouldSurviveBlockPredicate,
        },
        block_state_provider::{
            BlockStateProvider, BlockStateRule, DatapackNoiseBlockStateProvider,
            DatapackSlowPalette, RandomBlockStateProvider, RandomizedIntBlockStateProvider,
            RuleBasedBlockStateProvider, SimpleStateProvider, WeightedBlockStateProvider,
        },
        feature::{
            configured_features::{
                CONFIGURED_FEATURES, ConfiguredFeature, ConfiguredFeatureRegistry,
                default_configured_features, install_configured_features,
            },
            features::{
                block_column::{BlockColumnFeature, Layer},
                chorus_plant::ChorusPlantFeature,
                datapack_huge_mushroom::{DatapackHugeMushroomFeature, MushroomShape},
                disk::DiskFeature,
                fossil::FossilFeature,
                geode::GeodeFeature,
                multiface_growth::MultifaceGrowthFeature,
                netherrack_replace_blobs::ReplaceBlobsFeature,
                overlay::OverlayFeature,
                random_neighbor_spread::RandomNeighborSpreadFeature,
                random_patch::RandomPatchFeature,
                random_selector::{RandomFeature, RandomFeatureEntry},
                replace_single_block::ReplaceSingleBlockFeature,
                root_system::RootSystemFeature,
                sequence::SequenceFeature,
                simple_block::SimpleBlockFeature,
                simple_random_selector::SimpleRandomFeature,
                spring_feature::{BlockWrapper, SpringFeatureFeature},
                template::{TemplateBlocks, TemplateFeature},
                vegetation_patch::VegetationPatchFeature,
            },
            placed_features::{
                BiomePlacementModifier, BlockFilterPlacementModifier,
                CountOnEveryLayerPlacementModifier, CountPlacementModifier,
                EnvironmentScanPlacementModifier, Feature, HeightRangePlacementModifier,
                HeightmapPlacementModifier, NoiseBasedCountPlacementModifier,
                OffsetPlacementModifier, PlacedFeature, PlacedFeatureWrapper, PlacementModifier,
                RandomOffsetPlacementModifier, RarityFilterPlacementModifier, SquarePlacementModifier,
                SurfaceWaterDepthFilterPlacementModifier, install_placed_feature_overrides,
            },
        },
        height_provider::{
            BiasedToBottomHeightProvider, HeightProvider, TrapezoidHeightProvider,
            UniformHeightProvider, VeryBiasedToBottomHeightProvider,
        },
    },
};

mod ore;
mod template;
mod tree;

fn modifier(placement: Placement, sources: &mut String) -> Result<PlacementModifier> {
    Ok(match placement {
        Placement::Count { count } => PlacementModifier::Count(CountPlacementModifier { count }),
        Placement::Repurposed { rs } => super::repurposed_features::placement(rs)?,
        Placement::CountOnEveryLayer { count } => {
            PlacementModifier::CountOnEveryLayer(CountOnEveryLayerPlacementModifier {
                count: IntProvider::Constant(i32::from(count)),
            })
        }
        Placement::NoiseThresholdCount {
            noise_level,
            below_noise,
            above_noise,
        } => PlacementModifier::NoiseThresholdCount(
            pumpkin_world::generation::feature::placed_features::NoiseThresholdCountPlacementModifier {
                noise_level,
                below_noise,
                above_noise,
            },
        ),
        Placement::NoiseBasedCount {
            noise_to_count_ratio,
            noise_factor,
            noise_offset,
        } => PlacementModifier::NoiseBasedCount(NoiseBasedCountPlacementModifier {
            to_count_ratio: noise_to_count_ratio,
            factor: noise_factor,
            offset: noise_offset,
        }),
        Placement::InSquare {} => PlacementModifier::InSquare(SquarePlacementModifier),
        Placement::Biome {} => PlacementModifier::Biome(BiomePlacementModifier),
        Placement::Heightmap { heightmap } => {
            PlacementModifier::Heightmap(HeightmapPlacementModifier { heightmap })
        }
        Placement::SurfaceWaterDepthFilter { max_water_depth } => {
            PlacementModifier::SurfaceWaterDepthFilter(SurfaceWaterDepthFilterPlacementModifier {
                max_water_depth,
            })
        }
        Placement::RarityFilter { chance } => {
            PlacementModifier::RarityFilter(RarityFilterPlacementModifier { chance })
        }
        Placement::RandomChance { chance } => PlacementModifier::RandomChance(chance),
        Placement::RandomlySelected { placements } => PlacementModifier::RandomlySelected(
            placements
                .into_iter()
                .map(|placement| modifier(placement, sources))
                .collect::<Result<_>>()?,
        ),
        Placement::HeightRange { height } => {
            let height = match height {
                HeightRange::Constant { value } => HeightProvider::Constant(value.into()),
                HeightRange::Uniform {
                    min_inclusive,
                    max_inclusive,
                } => HeightProvider::Uniform(UniformHeightProvider {
                    min_inclusive: min_inclusive.into(),
                    max_inclusive: max_inclusive.into(),
                }),
                HeightRange::Trapezoid {
                    min_inclusive,
                    max_inclusive,
                    plateau,
                } => HeightProvider::Trapezoid(TrapezoidHeightProvider {
                    min_inclusive: min_inclusive.into(),
                    max_inclusive: max_inclusive.into(),
                    plateau: plateau.map(i32::from),
                }),
                HeightRange::BiasedToBottom {
                    min_inclusive,
                    max_inclusive,
                    inner,
                } => HeightProvider::BiasedToBottom(BiasedToBottomHeightProvider {
                    min_inclusive: min_inclusive.into(),
                    max_inclusive: max_inclusive.into(),
                    inner: inner.unwrap_or(std::num::NonZeroU32::MIN),
                }),
                HeightRange::VeryBiasedToBottom {
                    min_inclusive,
                    max_inclusive,
                    inner,
                } => HeightProvider::VeryBiasedToBottom(VeryBiasedToBottomHeightProvider {
                    min_inclusive: min_inclusive.into(),
                    max_inclusive: max_inclusive.into(),
                    inner,
                }),
            };
            PlacementModifier::HeightRange(HeightRangePlacementModifier { height })
        }
        Placement::BlockPredicateFilter { predicate } if super::code_placements::has_code(&predicate) => {
            let check = super::code_placements::check(&predicate, &mut |part| block_predicate(part, sources))?;
            super::repurposed_features::code_placement(super::code_placements::CodePlacement::Filter(check))?
        }
        Placement::BlockPredicateFilter { predicate } => {
            PlacementModifier::BlockPredicateFilter(BlockFilterPlacementModifier {
                predicate: block_predicate(&predicate, sources)?,
            })
        }
        Placement::EnvironmentScan {
            direction_of_search,
            max_steps,
            target_condition,
            allowed_search_condition,
        } => PlacementModifier::EnvironmentScan(EnvironmentScanPlacementModifier {
            direction_of_search: match direction_of_search {
                ScanDirection::Down => BlockDirection::Down,
                ScanDirection::Up => BlockDirection::Up,
            },
            max_steps: i32::from(max_steps),
            target_condition: block_predicate(&target_condition, sources)?,
            allowed_search_condition: allowed_search_condition
                .as_ref()
                .map(|condition| block_predicate(condition, sources))
                .transpose()?,
        }),
        Placement::Offset { x, y, z } => {
            PlacementModifier::Offset(OffsetPlacementModifier { x, y, z })
        }
        Placement::RandomOffset {
            xz_spread,
            y_spread,
        } => PlacementModifier::RandomOffset(RandomOffsetPlacementModifier {
            xz_spread,
            y_spread,
        }),
        Placement::Code { placement, config } => {
            match super::code_placements::placement(&placement, &config, &mut |part| block_predicate(part, sources))? {
                Some(made) => super::repurposed_features::code_placement(made)?,
                None => PlacementModifier::Offset(OffsetPlacementModifier {
                    x: IntProvider::Constant(0),
                    y: IntProvider::Constant(0),
                    z: IntProvider::Constant(0),
                }),
            }
        }
    })
}

fn tag_members(tag: &str, sources: &mut String) -> Result<(&'static [u16], Vec<u16>)> {
    let ids = get_tag_ids(RegistryKey::Block, tag);
    let dynamic = dynamic_tag::with_ids(RegistryKey::Block, tag, <[u16]>::to_vec);
    if ids.is_none() && dynamic.is_none() {
        return Err(format!("etiqueta de bloques #{tag} desconocida").into());
    }
    let ids = ids.unwrap_or_default();
    let mut members: Vec<_> = ids
        .iter()
        .copied()
        .chain(dynamic.into_iter().flatten())
        .collect();
    members.sort_unstable();
    members.dedup();
    let bytes = serde_json::to_vec(&members)?;
    sources.push_str(&digest(bytes.as_slice())?);
    Ok((ids, members))
}

fn block_id(name: &str) -> Result<BlockId> {
    super::material::block_by_name(name)
        .map(|block| block.id)
        .ok_or_else(|| format!("bloque {name} desconocido").into())
}

fn tag_predicate(
    tag: &str,
    offset: OffsetBlocksBlockPredicate,
    sources: &mut String,
) -> Result<BlockPredicate> {
    Ok(BlockPredicate::MatchingBlockTag(
        MatchingBlockTagPredicate {
            offset,
            tag: block_tag(tag, sources)?,
        },
    ))
}

fn block_tag(tag: &str, sources: &mut String) -> Result<Tag> {
    let (ids, _) = tag_members(tag, sources)?;
    let names = get_tag_values(RegistryKey::Block, tag).unwrap_or_default();
    Ok((names, ids, tag.to_owned().leak()))
}

fn block_set(
    blocks: &BlockSet,
    offset: OffsetBlocksBlockPredicate,
    sources: &mut String,
) -> Result<BlockPredicate> {
    let validate = |id: &str| {
        super::material::block_by_name(id)
            .map(|block| block.name.to_owned())
            .ok_or_else(|| format!("bloque {id} desconocido"))
    };
    let blocks = match blocks {
        BlockSet::One(id) if id.starts_with('#') => {
            return tag_predicate(&id[1..], offset, sources);
        }
        BlockSet::One(id) => MatchingBlocksWrapper::Single(validate(id)?),
        BlockSet::Many(ids) => MatchingBlocksWrapper::Multiple(
            ids.iter()
                .map(|id| validate(id))
                .collect::<std::result::Result<_, _>>()?,
        ),
    };
    Ok(BlockPredicate::MatchingBlocks(
        MatchingBlocksBlockPredicate { offset, blocks },
    ))
}

fn block_predicate(predicate: &FeaturePredicate, sources: &mut String) -> Result<BlockPredicate> {
    let offset = |[x, y, z]: [i32; 3]| OffsetBlocksBlockPredicate {
        offset: Some(Vector3::new(x, y, z)),
    };
    match predicate {
        FeaturePredicate::True {} | FeaturePredicate::Code { .. } => Ok(BlockPredicate::AlwaysTrue),
        FeaturePredicate::Solid { offset: relative } => {
            Ok(BlockPredicate::Solid(SolidBlockPredicate {
                offset: offset(*relative),
            }))
        }
        FeaturePredicate::Replaceable { offset: relative } => {
            Ok(BlockPredicate::Replaceable(ReplaceableBlockPredicate {
                offset: offset(*relative),
            }))
        }
        FeaturePredicate::HasSturdyFace {
            offset: relative,
            direction,
        } => {
            use pumpkin_data::BlockDirection;
            use pumpkin_hybrid_compat::worldgen::FaceDirection;
            Ok(BlockPredicate::HasSturdyFace(
                pumpkin_world::generation::block_predicate::HasSturdyFacePredicate {
                    offset: offset(*relative),
                    direction: match direction {
                        FaceDirection::Down => BlockDirection::Down,
                        FaceDirection::Up => BlockDirection::Up,
                        FaceDirection::North => BlockDirection::North,
                        FaceDirection::South => BlockDirection::South,
                        FaceDirection::West => BlockDirection::West,
                        FaceDirection::East => BlockDirection::East,
                    },
                },
            ))
        }
        FeaturePredicate::Unobstructed { offset: relative } => {
            Ok(BlockPredicate::Unobstructed(UnobstructedBlockPredicate {
                offset: offset(*relative).offset,
            }))
        }
        FeaturePredicate::WouldSurvive {
            offset: relative,
            state,
        } => Ok(BlockPredicate::WouldSurvive(WouldSurviveBlockPredicate {
            offset: offset(*relative),
            state: block_state_codec(state.clone())?,
        })),
        FeaturePredicate::InsideWorldBounds { offset: [x, y, z] } => Ok(
            BlockPredicate::InsideWorldBounds(InsideWorldBoundsBlockPredicate {
                offset: Vector3::new(*x, *y, *z),
            }),
        ),
        FeaturePredicate::Not { predicate } => Ok(BlockPredicate::Not(NotBlockPredicate {
            predicate: Box::new(block_predicate(predicate, sources)?),
        })),
        FeaturePredicate::VolumeMatch {
            min,
            max,
            predicate,
        } => Ok(BlockPredicate::VolumeMatch(VolumeMatchBlockPredicate {
            min: Vector3::new(min[0], min[1], min[2]),
            max: Vector3::new(max[0], max[1], max[2]),
            predicate: Box::new(block_predicate(predicate, sources)?),
        })),
        FeaturePredicate::AllOf { predicates } => Ok(BlockPredicate::AllOf(AllOfBlockPredicate {
            predicates: predicates
                .iter()
                .map(|predicate| block_predicate(predicate, sources))
                .collect::<Result<_>>()?,
        })),
        FeaturePredicate::AnyOf { predicates } => Ok(BlockPredicate::AnyOf(AnyOfBlockPredicate {
            predicates: predicates
                .iter()
                .map(|predicate| block_predicate(predicate, sources))
                .collect::<Result<_>>()?,
        })),
        FeaturePredicate::MatchingBlocks {
            offset: relative,
            blocks,
        } => block_set(blocks, offset(*relative), sources),
        FeaturePredicate::MatchingFluids {
            offset: relative,
            fluids,
        } => {
            let name = |id: &str| -> Result<String> {
                Fluid::from_registry_key(id.strip_prefix("minecraft:").unwrap_or(id))
                    .map(|fluid| fluid.name.to_owned())
                    .ok_or_else(|| format!("fluido {id} desconocido").into())
            };
            let fluids = match fluids {
                BlockSet::One(id) if id.starts_with('#') => {
                    let tag = &id[1..];
                    let members = get_tag_values(RegistryKey::Fluid, tag)
                        .ok_or_else(|| format!("etiqueta de fluidos #{tag} desconocida"))?;
                    sources.push_str(&digest(serde_json::to_vec(members)?.as_slice())?);
                    MatchingBlocksWrapper::Multiple(
                        members.iter().map(|member| (*member).to_owned()).collect(),
                    )
                }
                BlockSet::One(id) => MatchingBlocksWrapper::Single(name(id)?),
                BlockSet::Many(ids) => MatchingBlocksWrapper::Multiple(
                    ids.iter().map(|id| name(id)).collect::<Result<Vec<_>>>()?,
                ),
            };
            Ok(BlockPredicate::MatchingFluids(
                MatchingFluidsBlockPredicate {
                    offset: offset(*relative),
                    fluids,
                },
            ))
        }
        FeaturePredicate::MatchingBlockTag {
            offset: relative,
            tag,
        } => tag_predicate(tag, offset(*relative), sources),
    }
}

fn state_provider(provider: &StateProvider, sources: &mut String) -> Result<BlockStateProvider> {
    let block_state = super::material::block_state;
    Ok(match provider {
        StateProvider::Simple { state } => BlockStateProvider::Simple(SimpleStateProvider {
            state: block_state(state.clone())?,
        }),
        StateProvider::Weighted { entries } => {
            BlockStateProvider::Weighted(WeightedBlockStateProvider {
                entries: entries
                    .iter()
                    .map(|entry| {
                        Ok(Weighted {
                            data: block_state(entry.data.clone())?,
                            weight: entry.weight,
                        })
                    })
                    .collect::<Result<_>>()?,
            })
        }
        StateProvider::RandomBlock { blocks } => {
            BlockStateProvider::RandomBlock(RandomBlockStateProvider {
                blocks: block_ids(blocks, sources)?
                    .into_iter()
                    .map(|id| id.to_block().default_state)
                    .collect(),
            })
        }
        StateProvider::RuleBased { fallback, rules } => {
            BlockStateProvider::Rule(RuleBasedBlockStateProvider {
                fallback: fallback
                    .as_ref()
                    .map(|provider| state_provider(provider, sources).map(Box::new))
                    .transpose()?,
                rules: rules
                    .iter()
                    .map(|rule| {
                        Ok(BlockStateRule {
                            if_true: block_predicate(&rule.if_true, sources)?,
                            then: state_provider(&rule.then, sources)?,
                        })
                    })
                    .collect::<Result<_>>()?,
            })
        }
        StateProvider::RandomizedInt {
            property,
            source,
            values,
        } => {
            let source = state_provider(source, sources)?;
            let property = PropertyKey::from_str(property)
                .filter(|key| Property::from_key_and_int(*key, 0).is_some())
                .ok_or_else(|| {
                    format!("randomized_int: propiedad entera desconocida {property}")
                })?;
            let states: Box<dyn Iterator<Item = &'static BlockState>> = match &source {
                BlockStateProvider::Simple(provider) => Box::new(std::iter::once(provider.state)),
                BlockStateProvider::Weighted(provider) => {
                    Box::new(provider.entries.iter().map(|entry| entry.data))
                }
                BlockStateProvider::DatapackNoise(provider) => {
                    Box::new(provider.states.iter().copied())
                }
                _ => {
                    return Err(
                        "randomized_int requiere una fuente simple, ponderada o de ruido".into(),
                    );
                }
            };
            let mut checked = std::collections::HashSet::new();
            for state in states {
                let block = Block::from_state_id(state.id);
                if checked.insert(block.id) {
                    validate_randomized_property(block, property, values)?;
                }
            }
            BlockStateProvider::RandomizedInt(RandomizedIntBlockStateProvider {
                source: Box::new(source),
                property,
                values: values.clone(),
            })
        }
        StateProvider::Noise {
            seed,
            noise,
            scale,
            states,
        } => cached_noise_provider(*seed, noise, *scale, states, None)?,
        StateProvider::NoiseThreshold {
            seed,
            noise,
            scale,
            threshold,
            high_chance,
            default_state,
            low_states,
            high_states,
        } => {
            let states = |states: &[MaterialBlock]| {
                states
                    .iter()
                    .cloned()
                    .map(super::material::block_state)
                    .collect::<Result<Vec<_>>>()
            };
            BlockStateProvider::DatapackNoiseThreshold(Box::new(
                pumpkin_world::generation::block_state_provider::DatapackNoiseThresholdBlockStateProvider {
                    noise: seed_noise(*seed, noise),
                    scale: *scale,
                    threshold: *threshold,
                    high_chance: *high_chance,
                    default_state: super::material::block_state(default_state.clone())?,
                    low_states: states(low_states)?,
                    high_states: states(high_states)?,
                },
            ))
        }
        StateProvider::DualNoise {
            seed,
            noise,
            scale,
            states,
            variety,
            slow_noise,
            slow_scale,
        } => cached_noise_provider(
            *seed,
            noise,
            *scale,
            states,
            Some(DatapackSlowPalette {
                noise: seed_noise(*seed, slow_noise),
                scale: *slow_scale,
                min: variety.min_inclusive,
                max: variety.max_inclusive,
            }),
        )?,
    })
}

fn validate_randomized_property(
    block: &Block,
    key: PropertyKey,
    values: &IntProvider,
) -> Result<()> {
    let mut properties = block
        .properties(block.default_state.id)
        .map(|values| values.to_props())
        .unwrap_or_default();
    let position = properties
        .iter()
        .position(|property| property.key() == key)
        .ok_or_else(|| format!("randomized_int: {} carece de {}", block.name, key.to_str()))?;
    for value in values.get_min()..=values.get_max() {
        let property = u8::try_from(value)
            .ok()
            .and_then(|value| Property::from_key_and_int(key, value))
            .ok_or_else(|| format!("randomized_int: valor inválido {}={value}", key.to_str()))?;
        properties[position] = property;
        let id = block.from_properties(&properties).to_state_id(block);
        if !block
            .properties(id)
            .is_some_and(|resolved| resolved.to_props().contains(&property))
        {
            return Err(format!(
                "randomized_int: {} no admite {}={value}",
                block.name,
                key.to_str()
            )
            .into());
        }
    }
    Ok(())
}

fn seed_noise(seed: i64, settings: &NoiseParameters) -> NormalNoise {
    let amplitudes;
    let modifiers = if settings.amplitude_modifiers.is_empty() {
        amplitudes = vec![1.0; usize::from(settings.octave_count)];
        amplitudes.as_slice()
    } else {
        &settings.amplitude_modifiers
    };
    NormalNoise::with_options(
        &mut LegacyRand::from_seed(seed as u64),
        settings.base_octave,
        modifiers,
        NormalNoiseOptions {
            base_amplitude: settings.base_amplitude,
            normalization: match settings.normalize {
                NoiseNormalization::Enabled(true) => EngineNormalization::Enabled,
                NoiseNormalization::Enabled(false) => EngineNormalization::Disabled,
                NoiseNormalization::Mode(_) => EngineNormalization::Legacy,
            },
        },
    )
}

fn cached_noise_provider(
    seed: i64,
    noise: &NoiseParameters,
    scale: f32,
    states: &[MaterialBlock],
    palette: Option<DatapackSlowPalette>,
) -> Result<BlockStateProvider> {
    Ok(BlockStateProvider::DatapackNoise(Box::new(
        DatapackNoiseBlockStateProvider {
            fast: seed_noise(seed, noise),
            scale,
            states: states
                .iter()
                .cloned()
                .map(super::material::block_state)
                .collect::<Result<_>>()?,
            palette,
        },
    )))
}

fn block_wrapper(blocks: &BlockSet, sources: &mut String) -> Result<BlockWrapper> {
    let block = |id: &str| {
        super::material::block_by_name(id)
            .map(|entry| entry.name.to_owned())
            .ok_or_else(|| format!("bloque {id} desconocido"))
    };
    Ok(match blocks {
        BlockSet::One(id) if id.starts_with('#') => {
            let (_, members) = tag_members(&id[1..], sources)?;
            BlockWrapper::Multi(
                members
                    .into_iter()
                    .map(|id| {
                        BlockId::from_raw(id)
                            .map(|entry| entry.to_block().name.to_owned())
                            .ok_or("ID inválido en etiqueta de bloques")
                    })
                    .collect::<std::result::Result<_, _>>()?,
            )
        }
        BlockSet::One(id) => BlockWrapper::Single(block(id)?),
        BlockSet::Many(ids) => BlockWrapper::Multi(
            ids.iter()
                .map(|id| block(id))
                .collect::<std::result::Result<_, _>>()?,
        ),
    })
}

fn block_state_codec(value: MaterialBlock) -> Result<BlockStateCodec> {
    let state = super::material::block_state(value)?;
    let block = Block::from_state_id(state.id);
    // Every property of the resolved state: the engine's `from_properties` needs the full set,
    // while a pack may list only some, as vanilla `BlockState.CODEC` allows.
    let properties = block.properties(state.id).map(|properties| {
        properties
            .to_props()
            .into_iter()
            .map(|property| (property.key_str().to_owned(), property.value_str().to_owned()))
            .collect()
    });
    Ok(BlockStateCodec {
        name: block,
        properties,
    })
}

fn geode(definition: &GeodeDefinition, sources: &mut String) -> Result<GeodeFeature> {
    let blocks = &definition.blocks;
    let inner_placements = blocks
        .inner_placements
        .iter()
        .cloned()
        .map(block_state_codec)
        .collect::<Result<_>>()?;
    Ok(GeodeFeature {
        filling_provider: state_provider(&blocks.filling_provider, sources)?,
        inner_layer_provider: state_provider(&blocks.inner_layer_provider, sources)?,
        alternate_inner_layer_provider: state_provider(
            &blocks.alternate_inner_layer_provider,
            sources,
        )?,
        middle_layer_provider: state_provider(&blocks.middle_layer_provider, sources)?,
        outer_layer_provider: state_provider(&blocks.outer_layer_provider, sources)?,
        inner_placements,
        cannot_replace: block_wrapper(&blocks.cannot_replace, sources)?,
        invalid_blocks: block_wrapper(&blocks.invalid_blocks, sources)?,
        filling: definition.layers.filling,
        inner_layer: definition.layers.inner_layer,
        middle_layer: definition.layers.middle_layer,
        outer_layer: definition.layers.outer_layer,
        generate_crack_chance: definition.crack.generate_crack_chance,
        base_crack_size: definition.crack.base_crack_size,
        crack_point_offset: definition.crack.crack_point_offset,
        use_potential_placements_chance: definition.use_potential_placements_chance,
        use_alternate_layer0_chance: definition.use_alternate_layer0_chance,
        placements_require_layer0_alternate: definition.placements_require_layer0_alternate,
        outer_wall_distance: definition.outer_wall_distance.clone(),
        distribution_points: definition.distribution_points.clone(),
        point_offset: definition.point_offset.clone(),
        min_gen_offset: definition.min_gen_offset,
        max_gen_offset: definition.max_gen_offset,
        noise_multiplier: definition.noise_multiplier,
        invalid_blocks_threshold: definition.invalid_blocks_threshold,
    })
}

fn block_ids(blocks: &BlockSet, sources: &mut String) -> Result<Vec<BlockId>> {
    Ok(match blocks {
        BlockSet::One(tag) if tag.starts_with('#') => tag_members(&tag[1..], sources)?
            .1
            .into_iter()
            .map(|id| {
                BlockId::from_raw(id).ok_or_else(|| format!("ID de bloque {id} desconocido").into())
            })
            .collect::<Result<_>>()?,
        BlockSet::One(block) => vec![block_id(block)?],
        BlockSet::Many(blocks) => blocks
            .iter()
            .map(|block| block_id(block))
            .collect::<Result<_>>()?,
    })
}

fn multiface_growth(
    definition: &MultifaceGrowth,
    sources: &mut String,
) -> Result<MultifaceGrowthFeature> {
    let place_block = block_id(&definition.block)?;
    if ![Block::GLOW_LICHEN.id, Block::SCULK_VEIN.id].contains(&place_block) {
        return Err(format!(
            "multiface_growth: bloque {} fuera del contrato",
            definition.block
        )
        .into());
    }
    Ok(MultifaceGrowthFeature {
        place_block,
        search_range: i32::from(definition.search_range),
        can_place_on_floor: definition.can_place_on_floor,
        can_place_on_ceiling: definition.can_place_on_ceiling,
        can_place_on_wall: definition.can_place_on_wall,
        chance_of_spreading: definition.chance_of_spreading,
        can_be_placed_on: block_ids(&definition.can_be_placed_on, sources)?,
    })
}

const MAX_PLACED_DEPTH: usize = 24;

struct FeatureSources {
    hash: String,
    depth: usize,
    links: Vec<(Key, usize)>,
    standalone: bool,
    uses_minecraft_definition: bool,
}

impl FeatureSources {
    fn new(hash: String, standalone: bool) -> Self {
        Self {
            hash,
            depth: 0,
            links: Vec::new(),
            standalone,
            uses_minecraft_definition: false,
        }
    }
}

struct Compiler<'a> {
    definitions: BTreeMap<&'a str, &'a FabricConfiguredFeature>,
    keys: BTreeMap<&'a str, Key>,
    /// Compiled for `minecraft:template`; fossils read the engine cache, so a template
    /// outside this contract only fails when a template feature uses it.
    templates: BTreeMap<String, std::result::Result<(String, Arc<TemplateBlocks>), String>>,
    vanilla: Option<&'a ConfiguredFeatureRegistry>,
}

impl Compiler<'_> {
    fn placed(
        &self,
        definition: &PlacedDefinition,
        sources: &mut FeatureSources,
        depth: usize,
    ) -> Result<PlacedFeature> {
        if depth > MAX_PLACED_DEPTH {
            return Err("ciclo o demasiados niveles de decoraciones anidadas".into());
        }
        sources.depth = sources.depth.max(depth);
        let feature = match &definition.feature {
            FeatureSource::Named(id) => {
                if let Some(entry) = self.definitions.get(id.as_str()) {
                    let minecraft = id.starts_with("minecraft:");
                    sources.uses_minecraft_definition |= minecraft;
                    if minecraft || !matches!(entry.definition, FeatureDefinition::ChorusPlant {}) {
                        // Older saves fingerprinted named chorus using only its placement.
                        sources.hash.push_str(&entry.fingerprint);
                    }
                    Feature::Inlined(Box::new(self.feature(&entry.definition, sources, depth)?))
                } else if let Some(name) = id.strip_prefix("minecraft:") {
                    if sources.standalone {
                        return Err(format!(
                            "el reemplazo requiere una definición explícita de feature {id}"
                        )
                        .into());
                    }
                    let key = ConfiguredKey::from_name(name)
                        .filter(|key| {
                            self.vanilla
                                .unwrap_or_else(|| &CONFIGURED_FEATURES)
                                .get(key)
                                .is_some_and(|feature| {
                                    !matches!(feature, ConfiguredFeature::SculkPatch(_))
                                })
                        })
                        .ok_or_else(|| format!("feature {id} no implementada"))?;
                    Feature::Named(key)
                } else {
                    return Err(format!("feature {id} desconocida").into());
                }
            }
            FeatureSource::Inline(feature) => {
                Feature::Inlined(Box::new(self.feature(feature, sources, depth)?))
            }
        };
        let placement = definition
            .placement
            .iter()
            .cloned()
            .map(|entry| modifier(entry, &mut sources.hash))
            .collect::<Result<_>>()?;
        Ok(PlacedFeature { feature, placement })
    }

    fn placed_source(
        &self,
        source: &PlacedSource,
        sources: &mut FeatureSources,
        depth: usize,
    ) -> Result<PlacedFeatureWrapper> {
        Ok(match source {
            PlacedSource::Inline(definition) => {
                PlacedFeatureWrapper::Direct(self.placed(definition, sources, depth)?)
            }
            PlacedSource::Named(id) => {
                if sources.standalone {
                    return Err(format!("el reemplazo requiere colocación inline para {id}").into());
                }
                let key = if let Some(&key) = self.keys.get(id.as_str()) {
                    sources.links.push((key, depth));
                    key
                } else {
                    id.strip_prefix("minecraft:")
                        .and_then(Key::from_name)
                        .ok_or_else(|| format!("placed_feature {id} desconocida"))?
                };
                PlacedFeatureWrapper::Named(key)
            }
        })
    }

    fn feature(
        &self,
        definition: &FeatureDefinition,
        sources: &mut FeatureSources,
        depth: usize,
    ) -> Result<ConfiguredFeature> {
        Ok(match definition {
            FeatureDefinition::ChorusPlant {} => ConfiguredFeature::ChorusPlant(ChorusPlantFeature),
            // A code mod's feature: its compiled `Feature.place`, with the generation region as
            // the `WorldGenLevel`.
            FeatureDefinition::Code { feature, config } => {
                return super::repurposed_features::code(feature.clone(), config);
            }
            FeatureDefinition::Repurposed { rs } => {
                use pumpkin_hybrid_compat::worldgen::repurposed_features::RepurposedFeature;
                match rs {
                    RepurposedFeature::UnderwaterBlockPile { state_provider: provider } => {
                        let provider: StateProvider = serde_json::from_value(provider.clone())
                            .map_err(|error| format!("underwater_block_pile: {error}"))?;
                        super::repurposed_features::extra(super::repurposed_decor::Extra::UnderwaterBlockPile(
                            state_provider(&provider, &mut sources.hash)?,
                        ))?
                    }
                    RepurposedFeature::OceanTemperatureRandomSelector { warm_features, cold_features } => {
                        let mut set = |value: &serde_json::Value| -> Result<Vec<PlacedFeatureWrapper>> {
                            let entries: Vec<PlacedSource> = match value {
                                serde_json::Value::Array(_) => serde_json::from_value(value.clone()),
                                _ => serde_json::from_value(value.clone()).map(|one| vec![one]),
                            }
                            .map_err(|error| format!("ocean_temperature_random_selector: {error}"))?;
                            entries.iter().map(|entry| self.placed_source(entry, sources, depth + 1)).collect()
                        };
                        let warm = set(warm_features)?;
                        let cold = set(cold_features)?;
                        super::repurposed_features::extra(super::repurposed_decor::Extra::OceanTemperature { warm, cold })?
                    }
                    _ => super::repurposed_features::feature(rs.clone())?,
                }
            }
            FeatureDefinition::Disk {
                state_provider: provider,
                target,
                radius,
                half_height,
            } => ConfiguredFeature::Disk(DiskFeature {
                state_provider: state_provider(provider, &mut sources.hash)?,
                target: block_predicate(target, &mut sources.hash)?,
                radius: radius.clone(),
                half_height: i32::from(*half_height),
            }),
            FeatureDefinition::Geode(definition) => {
                ConfiguredFeature::Geode(Box::new(geode(definition, &mut sources.hash)?))
            }
            FeatureDefinition::HugeRedMushroom(settings)
            | FeatureDefinition::HugeBrownMushroom(settings) => {
                let shape = match definition {
                    FeatureDefinition::HugeRedMushroom(_) => MushroomShape::Red,
                    _ => MushroomShape::Brown,
                };
                ConfiguredFeature::DatapackHugeMushroom(Box::new(DatapackHugeMushroomFeature {
                    shape,
                    foliage_radius: settings.foliage_radius,
                    can_place_on: block_predicate(&settings.can_place_on, &mut sources.hash)?,
                    cap_provider: state_provider(&settings.cap_provider, &mut sources.hash)?,
                    stem_provider: state_provider(&settings.stem_provider, &mut sources.hash)?,
                }))
            }
            FeatureDefinition::HugeFungus(fungus) => {
                ConfiguredFeature::HugeFungus(pumpkin_world::generation::feature::features::huge_fungus::HugeFungusFeature {
                    valid_base_block: super::material::block_state(fungus.valid_base_block.clone())?,
                    stem_state: super::material::block_state(fungus.stem_state.clone())?,
                    hat_state: super::material::block_state(fungus.hat_state.clone())?,
                    decor_state: super::material::block_state(fungus.decor_state.clone())?,
                    replaceable_blocks: block_predicate(&fungus.replaceable_blocks, &mut sources.hash)?,
                    planted: fungus.planted,
                })
            }
            FeatureDefinition::MultifaceGrowth(definition) => {
                ConfiguredFeature::MultifaceGrowth(multiface_growth(definition, &mut sources.hash)?)
            }
            FeatureDefinition::ReplaceBlobs {
                target,
                state,
                radius,
            } => ConfiguredFeature::NetherrackReplaceBlobs(ReplaceBlobsFeature {
                target: super::material::block_state(target.clone())?,
                state: super::material::block_state(state.clone())?,
                radius: radius.clone(),
            }),
            FeatureDefinition::ReplaceSingleBlock { targets } => {
                ConfiguredFeature::ReplaceSingleBlock(ReplaceSingleBlockFeature {
                    targets: ore::compile_targets(targets, &mut sources.hash)?,
                })
            }
            FeatureDefinition::RandomNeighborSpread {
                block,
                accepted_neighbors,
                can_replace,
                attempts,
                xz_offset,
                y_offset,
            } => ConfiguredFeature::RandomNeighborSpread(RandomNeighborSpreadFeature {
                block: state_provider(block, &mut sources.hash)?,
                accepted_neighbors: block_ids(accepted_neighbors, &mut sources.hash)?,
                can_replace: block_predicate(can_replace, &mut sources.hash)?,
                attempts: attempts.clone(),
                xz_offset: xz_offset.clone(),
                y_offset: y_offset.clone(),
            }),
            FeatureDefinition::BlockBlob {
                state,
                can_place_on,
            } => ConfiguredFeature::ForestRock(
                pumpkin_world::generation::feature::features::forest_rock::ForestRockFeature {
                    state: super::material::block_state(state.clone())?,
                    can_place_on: block_predicate(can_place_on, &mut sources.hash)?,
                },
            ),
            FeatureDefinition::Spring {
                state,
                requires_block_below,
                rock_count,
                hole_count,
                valid_blocks,
            } => {
                let block = super::material::block_state(state.legacy_block()?)?;
                let fluid = state.id.strip_prefix("minecraft:").unwrap_or(&state.id);
                let fluid = Fluid::from_registry_key(fluid)
                    .ok_or_else(|| format!("spring_feature: fluido {} desconocido", state.id))?;
                ConfiguredFeature::SpringWithFluid(
                    SpringFeatureFeature {
                        state: block,
                        requires_block_below: *requires_block_below,
                        rock_count: *rock_count,
                        hole_count: *hole_count,
                        valid_blocks: block_wrapper(valid_blocks, &mut sources.hash)?,
                    },
                    fluid,
                )
            }
            FeatureDefinition::NoOp(_) => ConfiguredFeature::NoOp,
            FeatureDefinition::Ore(definition) => {
                ConfiguredFeature::Ore(ore::compile(definition, &mut sources.hash)?)
            }
            FeatureDefinition::Tree(definition) => {
                ConfiguredFeature::Tree(Box::new(tree::compile(definition, &mut sources.hash)?))
            }
            FeatureDefinition::RandomSelector { features, default } => {
                ConfiguredFeature::RandomSelector(RandomFeature {
                    features: features
                        .iter()
                        .map(|entry| {
                            Ok(RandomFeatureEntry {
                                chance: entry.chance,
                                feature: self.placed_source(&entry.feature, sources, depth + 1)?,
                            })
                        })
                        .collect::<Result<_>>()?,
                    default: Box::new(self.placed_source(default, sources, depth + 1)?),
                })
            }
            FeatureDefinition::SimpleRandomSelector { features } => {
                ConfiguredFeature::SimpleRandomSelector(SimpleRandomFeature {
                    features: features
                        .iter()
                        .map(|entry| self.placed_source(entry, sources, depth + 1))
                        .collect::<Result<_>>()?,
                })
            }
            FeatureDefinition::Sequence { features } => {
                ConfiguredFeature::Sequence(SequenceFeature {
                    features: features
                        .iter()
                        .map(|entry| self.placed_source(entry, sources, depth + 1))
                        .collect::<Result<_>>()?,
                })
            }
            FeatureDefinition::Overlay { features } => ConfiguredFeature::Overlay(OverlayFeature {
                features: features
                    .iter()
                    .map(|entry| self.placed_source(entry, sources, depth + 1))
                    .collect::<Result<_>>()?,
            }),
            FeatureDefinition::Template { templates } => {
                ConfiguredFeature::Template(TemplateFeature {
                    templates: templates
                        .iter()
                        .map(|entry| {
                            let (fingerprint, blocks) =
                                self.templates[&entry.data.id].as_ref().map_err(|error| {
                                    format!("structure_template {}: {error}", entry.data.id)
                                })?;
                            sources.hash.push_str(fingerprint);
                            Ok(Weighted {
                                data: template::entry(&entry.data, blocks.clone()),
                                weight: entry.weight,
                            })
                        })
                        .collect::<Result<_>>()?,
                })
            }
            FeatureDefinition::SimpleBlock {
                to_place,
                schedule_tick,
            } => ConfiguredFeature::SimpleBlock(SimpleBlockFeature {
                to_place: state_provider(to_place, &mut sources.hash)?,
                schedule_tick: *schedule_tick,
            }),
            FeatureDefinition::BlockColumn {
                direction,
                layers,
                allowed_placement,
                prioritize_tip,
            } => {
                let direction = match direction {
                    ColumnDirection::Up => BlockDirection::Up,
                    ColumnDirection::Down => BlockDirection::Down,
                    ColumnDirection::North => BlockDirection::North,
                    ColumnDirection::South => BlockDirection::South,
                    ColumnDirection::East => BlockDirection::East,
                    ColumnDirection::West => BlockDirection::West,
                };
                ConfiguredFeature::BlockColumn(BlockColumnFeature {
                    direction,
                    layers: layers
                        .iter()
                        .map(|layer| {
                            Ok(Layer {
                                height: layer.height.clone(),
                                provider: state_provider(&layer.provider, &mut sources.hash)?,
                            })
                        })
                        .collect::<Result<_>>()?,
                    allowed_placement: block_predicate(allowed_placement, &mut sources.hash)?,
                    prioritize_tip: *prioritize_tip,
                })
            }
            FeatureDefinition::Fossil {
                fossil_structures,
                overlay_structures,
                fossil_processors,
                overlay_processors,
                max_empty_corners_allowed,
            } => {
                let processors = |source: &ProcessorListSource| -> Result<ProcessorListRef> {
                    match source {
                        ProcessorListSource::Named(name) => {
                            Ok(ProcessorListRef::Named(name.clone()))
                        }
                        ProcessorListSource::Inline(_) => {
                            Err("fossil: lista de procesadores en línea".into())
                        }
                    }
                };
                let leak = |ids: &[String]| ids.iter().map(|id| &*id.clone().leak()).collect();
                ConfiguredFeature::Fossil(FossilFeature {
                    fossil_structures: leak(fossil_structures),
                    overlay_structures: leak(overlay_structures),
                    fossil_processors: processors(fossil_processors)?,
                    overlay_processors: processors(overlay_processors)?,
                    max_empty_corners_allowed: *max_empty_corners_allowed,
                })
            }
            FeatureDefinition::RootSystem(root) => {
                // The engine keeps the tree as a placed feature, so a named one is placed
                // through a one-element sequence, which draws no random of its own.
                let feature = match self.placed_source(&root.feature, sources, depth + 1)? {
                    PlacedFeatureWrapper::Direct(feature) => feature,
                    named @ PlacedFeatureWrapper::Named(_) => PlacedFeature {
                        feature: Feature::Inlined(Box::new(ConfiguredFeature::Sequence(
                            SequenceFeature {
                                features: vec![named],
                            },
                        ))),
                        placement: Vec::new(),
                    },
                };
                ConfiguredFeature::RootSystem(RootSystemFeature {
                    feature: Box::new(feature),
                    required_vertical_space_for_tree: root.required_vertical_space_for_tree,
                    root_radius: root.root_radius,
                    root_replaceable: block_set(
                        &root.root_replaceable,
                        OffsetBlocksBlockPredicate { offset: None },
                        &mut sources.hash,
                    )?,
                    root_state_provider: state_provider(
                        &root.root_state_provider,
                        &mut sources.hash,
                    )?,
                    root_placement_attempts: root.root_placement_attempts,
                    root_column_max_height: root.root_column_max_height,
                    hanging_root_radius: root.hanging_root_radius,
                    hanging_roots_vertical_span: root.hanging_roots_vertical_span,
                    hanging_root_state_provider: state_provider(
                        &root.hanging_root_state_provider,
                        &mut sources.hash,
                    )?,
                    hanging_root_placement_attempts: root.hanging_root_placement_attempts,
                    allowed_vertical_water_for_tree: root.allowed_vertical_water_for_tree,
                    allowed_tree_position: block_predicate(
                        &root.allowed_tree_position,
                        &mut sources.hash,
                    )?,
                })
            }
            FeatureDefinition::Delta {
                contents,
                rim,
                size,
                rim_size,
            } => ConfiguredFeature::DeltaFeature(
                pumpkin_world::generation::feature::features::delta_feature::DeltaFeatureFeature {
                    contents: super::material::block_state(contents.clone())?,
                    rim: super::material::block_state(rim.clone())?,
                    size: size.clone(),
                    rim_size: rim_size.clone(),
                },
            ),
            FeatureDefinition::FallenTree {
                trunk_provider,
                log_length,
                stump_decorators,
                log_decorators,
            } => ConfiguredFeature::FallenTree(
                pumpkin_world::generation::feature::features::fallen_tree::FallenTreeFeature {
                    trunk_provider: state_provider(trunk_provider, &mut sources.hash)?,
                    log_length: log_length.clone(),
                    stump_decorators: stump_decorators
                        .iter()
                        .map(|decorator| tree::compile_decorator(decorator, &mut sources.hash))
                        .collect::<Result<_>>()?,
                    log_decorators: log_decorators
                        .iter()
                        .map(|decorator| tree::compile_decorator(decorator, &mut sources.hash))
                        .collect::<Result<_>>()?,
                },
            ),
            FeatureDefinition::Lake {
                fluid,
                barrier,
                can_place_feature,
                can_replace_with_air_or_fluid,
                can_replace_with_barrier,
            } => ConfiguredFeature::Lake(
                pumpkin_world::generation::feature::features::lake::LakeFeature {
                    fluid: state_provider(fluid, &mut sources.hash)?,
                    barrier: state_provider(barrier, &mut sources.hash)?,
                    can_place_feature: block_predicate(can_place_feature, &mut sources.hash)?,
                    can_replace_with_air_or_fluid: block_predicate(
                        can_replace_with_air_or_fluid,
                        &mut sources.hash,
                    )?,
                    can_replace_with_barrier: block_predicate(
                        can_replace_with_barrier,
                        &mut sources.hash,
                    )?,
                },
            ),
            FeatureDefinition::BlockPile {
                state_provider: provider,
            } => ConfiguredFeature::BlockPile(
                pumpkin_world::generation::feature::features::block_pile::BlockPileFeature {
                    state_provider: state_provider(provider, &mut sources.hash)?,
                },
            ),
            FeatureDefinition::Bamboo { probability } => ConfiguredFeature::Bamboo(
                pumpkin_world::generation::feature::features::bamboo::BambooFeature {
                    probability: *probability,
                },
            ),
            FeatureDefinition::VegetationPatch(patch)
            | FeatureDefinition::WaterloggedVegetationPatch(patch) => {
                let pumpkin_hybrid_compat::worldgen::VegetationPatchConfig {
                    replaceable,
                    ground_state,
                    vegetation_feature,
                    surface,
                    depth: patch_depth,
                    extra_bottom_block_chance,
                    vertical_range,
                    vegetation_chance,
                    xz_radius,
                    extra_edge_column_chance,
                } = patch;
                use pumpkin_util::math::vertical_surface_type::VerticalSurfaceType;
                let feature = VegetationPatchFeature {
                    replaceable: block_set(
                        replaceable,
                        OffsetBlocksBlockPredicate { offset: None },
                        &mut sources.hash,
                    )?,
                    ground_state: state_provider(ground_state, &mut sources.hash)?,
                    vegetation_feature: Box::new(self.placed_source(
                        vegetation_feature,
                        sources,
                        depth + 1,
                    )?),
                    surface: match surface {
                        VerticalSurfaceType::Floor => VerticalSurfaceType::Floor,
                        VerticalSurfaceType::Ceiling => VerticalSurfaceType::Ceiling,
                    },
                    depth: patch_depth.clone(),
                    extra_bottom_block_chance: *extra_bottom_block_chance,
                    vertical_range: i32::from(*vertical_range),
                    vegetation_chance: *vegetation_chance,
                    xz_radius: xz_radius.clone(),
                    extra_edge_column_chance: *extra_edge_column_chance,
                };
                if matches!(definition, FeatureDefinition::WaterloggedVegetationPatch(_)) {
                    ConfiguredFeature::WaterloggedVegetationPatch(
                        pumpkin_world::generation::feature::features::waterlogged_vegetation_patch::WaterloggedVegetationPatchFeature {
                            base: feature,
                        },
                    )
                } else {
                    ConfiguredFeature::VegetationPatch(feature)
                }
            }
            FeatureDefinition::RandomPatch {
                tries,
                xz_spread,
                y_spread,
                feature,
            } => {
                let placed = match self.placed_source(feature, sources, depth + 1)? {
                    PlacedFeatureWrapper::Direct(placed) => placed,
                    named @ PlacedFeatureWrapper::Named(_) => PlacedFeature {
                        feature: Feature::Inlined(Box::new(ConfiguredFeature::SimpleRandomSelector(
                            SimpleRandomFeature {
                                features: vec![named],
                            },
                        ))),
                        placement: Vec::new(),
                    },
                };
                ConfiguredFeature::RandomPatch(RandomPatchFeature {
                    tries: *tries,
                    xz_spread: *xz_spread,
                    y_spread: *y_spread,
                    feature: Box::new(placed),
                })
            }
        })
    }
}

struct PlacementFingerprint {
    hash: String,
    height: usize,
    uses_minecraft_definition: bool,
}

fn resolve_fingerprint(
    key: Key,
    sources: &HashMap<Key, FeatureSources>,
    resolved: &mut HashMap<Key, PlacementFingerprint>,
    depth: usize,
) -> Result<()> {
    // Limit both the active traversal and the full path through already resolved nodes.
    let overflow = || format!("ciclo o demasiados niveles de placed_feature cerca de {key:?}");
    if depth > MAX_PLACED_DEPTH {
        return Err(overflow().into());
    }
    if resolved.contains_key(&key) {
        return Ok(());
    }
    let entry = &sources[&key];
    let mut height = entry.depth;
    let mut hash = entry.hash.clone();
    let mut uses_minecraft_definition = entry.uses_minecraft_definition;
    for &(target, levels) in &entry.links {
        resolve_fingerprint(target, sources, resolved, depth + levels)?;
        let target = &resolved[&target];
        height = height.max(levels + target.height);
        if height > MAX_PLACED_DEPTH {
            return Err(overflow().into());
        }
        hash.push_str(&target.hash);
        uses_minecraft_definition |= target.uses_minecraft_definition;
    }
    if !entry.links.is_empty() {
        hash = digest(hash.as_bytes())?;
    }
    resolved.insert(
        key,
        PlacementFingerprint {
            hash,
            height,
            uses_minecraft_definition,
        },
    );
    Ok(())
}

pub(super) struct InstalledFeatures {
    pub biome_placements: BTreeMap<String, (Key, String)>,
    pub configured: HashMap<ConfiguredKey, String>,
}

pub(super) fn install(
    jars: Vec<(
        PathBuf,
        Vec<FabricPlacedFeature>,
        BTreeMap<String, FabricConfiguredFeature>,
    )>,
    structure_templates: &HashMap<String, Arc<[u8]>>,
) -> Result<InstalledFeatures> {
    let mut template_ids = BTreeSet::new();
    let mut record = |kind, id: &str| {
        if kind == "structure_template" {
            template_ids.insert(id.to_owned());
        }
    };
    for (_, entries, definitions) in &jars {
        for entry in entries {
            entry.definition.visit_references(&mut record);
        }
        for entry in definitions.values() {
            entry.definition.visit_references(&mut record);
        }
    }
    let templates = template_ids
        .into_iter()
        .map(|id| {
            let bytes = structure_templates.get(&id).map(Arc::as_ref);
            let compiled = template::compile(&id, bytes).map_err(|error| error.to_string());
            (id, compiled)
        })
        .collect();
    let configured_registry = jars
        .iter()
        .any(|(_, _, definitions)| {
            definitions
                .keys()
                .any(|id| ConfiguredKey::from_name(id).is_some())
        })
        .then(default_configured_features);
    let mut compiler = Compiler {
        definitions: BTreeMap::new(),
        keys: BTreeMap::new(),
        templates,
        vanilla: configured_registry.as_ref(),
    };
    for (jar, entries, definitions) in &jars {
        for (id, definition) in definitions {
            if compiler
                .definitions
                .insert(id.as_str(), definition)
                .is_some()
            {
                return Err(format!("{}: feature {id} duplicada", jar.display()).into());
            }
        }
        for entry in entries {
            // A pack may add new placed features in the `minecraft` namespace too.
            let placed = Key::from_name(&entry.name)
                .filter(|_| entry.name.starts_with("minecraft:"))
                .unwrap_or_else(|| Key::Dynamic(entry.name.clone().leak()));
            if compiler.keys.insert(&entry.name, placed).is_some() {
                return Err(
                    format!("{}: placed_feature {} duplicada", jar.display(), entry.name).into(),
                );
            }
        }
    }
    let mut overrides = HashMap::new();
    let mut sources = HashMap::new();
    let mut configured = HashMap::new();
    let mut configured_replacements = Vec::new();
    for (jar, entries, definitions) in &jars {
        for (id, entry) in definitions {
            let Some(key) = ConfiguredKey::from_name(id) else {
                continue;
            };
            let mut dependencies = FeatureSources::new(entry.fingerprint.clone(), true);
            let replacement = compiler
                .feature(&entry.definition, &mut dependencies, 0)
                .map_err(|error| format!("{}: feature {id}: {error}", jar.display()))?;
            configured.insert(key, digest(dependencies.hash.as_bytes())?);
            configured_replacements.push((key, replacement));
        }
        for entry in entries {
            let key = compiler.keys[entry.name.as_str()];
            let mut dependencies = FeatureSources::new(entry.fingerprint.clone(), false);
            let replacement = compiler
                .placed(&entry.definition, &mut dependencies, 0)
                .map_err(|error| {
                    format!("{}: placed_feature {}: {error}", jar.display(), entry.name)
                })?;
            if dependencies.hash.len() != entry.fingerprint.len() {
                dependencies.hash = digest(dependencies.hash.as_bytes())?;
            }
            overrides.insert(key, replacement);
            sources.insert(key, dependencies);
        }
    }
    let mut placed_features = BTreeMap::new();
    let mut resolved = HashMap::new();
    for (name, key) in compiler.keys {
        resolve_fingerprint(key, &sources, &mut resolved, 0)
            .map_err(|error| format!("placed_feature {name}: {error}"))?;
        let fingerprint = &resolved[&key];
        if matches!(key, Key::Dynamic(_)) || fingerprint.uses_minecraft_definition {
            placed_features.insert(name.to_owned(), (key, fingerprint.hash.clone()));
        }
    }
    if !overrides.is_empty() {
        let count = overrides.len();
        install_placed_feature_overrides(overrides)?;
        println!("Generación Fabric: {count} placed_feature");
    }
    if let Some(mut registry) = configured_registry {
        registry.extend(configured_replacements);
        install_configured_features(registry)?;
        println!(
            "Generación Fabric: {} feature vanilla reemplazadas",
            configured.len()
        );
    }
    Ok(InstalledFeatures {
        biome_placements: placed_features,
        configured,
    })
}

#[cfg(test)]
mod height_tests {
    use super::*;
    use pumpkin_util::{
        random::{RandomGenerator, RandomImpl},
        y_offset::{AboveBottom, BelowTop, YOffset},
    };
    use std::num::NonZeroU32;

    #[test]
    fn configured_override_cannot_link_back_through_its_builtin_placement() {
        let compiler = Compiler {
            definitions: BTreeMap::new(),
            keys: BTreeMap::new(),
            templates: BTreeMap::new(),
            vanilla: None,
        };
        let definition = serde_json::from_value(serde_json::json!({
            "type": "minecraft:simple_random_selector",
            "features": ["minecraft:ore_quartz_nether"],
        }))
        .unwrap();
        let mut sources = FeatureSources::new(String::new(), true);
        let error = compiler
            .feature(&definition, &mut sources, 0)
            .err()
            .unwrap();
        assert!(
            error
                .to_string()
                .contains("colocación inline para minecraft:ore_quartz_nether")
        );
    }

    #[test]
    fn biased_height_sampling_preserves_java_random_draws() {
        for (inner, expected) in [
            (1, [39, 24, 30, 35, 28, 17, 20, 18, 54, 54, 39, 44]),
            (5, [21, 31, 48, 20, 25, 29, 52, 24, 19, 20, 22, 48]),
        ] {
            let provider = BiasedToBottomHeightProvider {
                min_inclusive: YOffset::AboveBottom(AboveBottom { above_bottom: 16 }),
                max_inclusive: YOffset::BelowTop(BelowTop { below_top: 64 }),
                inner: NonZeroU32::new(inner).unwrap(),
            };
            let mut random = RandomGenerator::Legacy(LegacyRand::from_seed(881));
            let samples = std::array::from_fn(|_| provider.get(&mut random, 0, 128, 63));
            assert_eq!(samples, expected);
            assert_eq!(random.next_i32(), -691_208_758);

            let mut random = RandomGenerator::Legacy(LegacyRand::from_seed(881));
            let mut initial = RandomGenerator::Legacy(LegacyRand::from_seed(881));
            assert_eq!(provider.get(&mut random, 0, 64, 63), 16);
            assert_eq!(random.next_i32(), initial.next_i32());
        }
    }
}
