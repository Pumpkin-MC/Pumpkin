use std::{fs, io::Cursor};

use proc_macro2::{Literal, TokenStream};
use pumpkin_nbt::{NbtCompound, nbt_compress::read_gzip_compound_tag, tag::NbtTag};
use quote::quote;

fn number(compound: &NbtCompound, key: &str) -> i64 {
    match compound.get(key) {
        Some(NbtTag::Byte(value)) => i64::from(*value),
        Some(NbtTag::Short(value)) => i64::from(*value),
        Some(NbtTag::Int(value)) => i64::from(*value),
        Some(NbtTag::Long(value)) => *value,
        Some(NbtTag::Float(value)) => *value as i64,
        Some(NbtTag::Double(value)) => *value as i64,
        _ => 0,
    }
}

fn decimal(compound: &NbtCompound, key: &str) -> f32 {
    match compound.get(key) {
        Some(NbtTag::Byte(value)) => f32::from(*value),
        Some(NbtTag::Short(value)) => f32::from(*value),
        Some(NbtTag::Int(value)) => *value as f32,
        Some(NbtTag::Long(value)) => *value as f32,
        Some(NbtTag::Float(value)) => *value,
        Some(NbtTag::Double(value)) => *value as f32,
        _ => 0.0,
    }
}

fn text<'a>(compound: &'a NbtCompound, key: &str) -> &'a str {
    compound.get_string(key).unwrap_or_default()
}

fn compounds<'a>(compound: &'a NbtCompound, key: &str) -> Vec<&'a NbtCompound> {
    compound
        .get_list(key)
        .unwrap_or_default()
        .iter()
        .filter_map(NbtTag::extract_compound)
        .collect()
}

fn numbers(compound: &NbtCompound, key: &str) -> Vec<i64> {
    match compound.get(key) {
        Some(NbtTag::List(values)) => values
            .iter()
            .map(|value| match value {
                NbtTag::Byte(value) => i64::from(*value),
                NbtTag::Short(value) => i64::from(*value),
                NbtTag::Int(value) => i64::from(*value),
                NbtTag::Long(value) => *value,
                _ => 0,
            })
            .collect(),
        Some(NbtTag::IntArray(values)) => values.iter().copied().map(i64::from).collect(),
        Some(NbtTag::LongArray(values)) => values.clone(),
        _ => Vec::new(),
    }
}

fn decimals(compound: &NbtCompound, key: &str) -> Vec<f32> {
    compound
        .get_list(key)
        .unwrap_or_default()
        .iter()
        .map(|value| match value {
            NbtTag::Float(value) => *value,
            NbtTag::Double(value) => *value as f32,
            _ => 0.0,
        })
        .collect()
}

fn as_i32(value: i64) -> i32 {
    i32::try_from(value).unwrap_or_default()
}

fn as_u8(value: i64) -> u8 {
    u8::try_from(value).unwrap_or_default()
}

fn as_u16(value: i64) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

fn as_u32(value: i64) -> u32 {
    u32::try_from(value).unwrap_or_default()
}

fn eval_order_tokens(compound: &NbtCompound) -> TokenStream {
    let raw = number(compound, "evalOrder");
    let variant = match raw {
        0 => quote! { CoordinateEvaluationOrder::XYZ },
        1 => quote! { CoordinateEvaluationOrder::XZY },
        2 => quote! { CoordinateEvaluationOrder::YXZ },
        3 => quote! { CoordinateEvaluationOrder::YZX },
        4 => quote! { CoordinateEvaluationOrder::ZXY },
        5 => quote! { CoordinateEvaluationOrder::ZYX },
        _ => panic!("Invalid CoordinateEvaluationOrder value in biome_definitions.nbt: {raw}"),
    };
    variant
}

fn distribution_tokens(compound: &NbtCompound) -> TokenStream {
    let raw = number(compound, "distribution");
    match raw {
        0 => quote! { RandomDistributionType::SingleValued },
        1 => quote! { RandomDistributionType::Uniform },
        2 => quote! { RandomDistributionType::Gaussian },
        3 => quote! { RandomDistributionType::InverseGaussian },
        4 => quote! { RandomDistributionType::FixedGrid },
        5 => quote! { RandomDistributionType::JitteredGrid },
        6 => quote! { RandomDistributionType::Triangle },
        _ => panic!("Invalid RandomDistributionType value in biome_definitions.nbt: {raw}"),
    }
}

fn village_type_tokens(compound: &NbtCompound) -> TokenStream {
    if !compound.has("villageType") {
        return quote! { None };
    }
    let raw = number(compound, "villageType");
    let variant = match raw {
        0 => quote! { VillageType::Desert },
        1 => quote! { VillageType::Ice },
        2 => quote! { VillageType::Savanna },
        3 => quote! { VillageType::Taiga },
        4 => quote! { VillageType::Default },
        _ => panic!("Invalid VillageType value in biome_definitions.nbt: {raw}"),
    };
    quote! { Some(#variant) }
}

fn expr_type_tokens(compound: &NbtCompound, key: &str) -> TokenStream {
    let val: i32 = if compound.has(key) {
        as_i32(number(compound, key))
    } else {
        -1
    };
    let lit = Literal::i32_suffixed(val);
    quote! { #lit }
}

fn f32_lit(value: f32) -> TokenStream {
    let lit = Literal::f32_suffixed(value);
    quote! { #lit }
}

fn f32_slice_tokens(values: &[f32]) -> TokenStream {
    let items = values.iter().map(|&v| f32_lit(v));
    quote! { &[#(#items),*] }
}

fn u16_slice_tokens(values: &[u16]) -> TokenStream {
    quote! { &[#(#values),*] }
}

fn u32_slice_tokens(values: &[u32]) -> TokenStream {
    quote! { &[#(#values),*] }
}

fn opt_u32_tokens(compound: &NbtCompound, key: &str) -> TokenStream {
    if compound.has(key) {
        let v = as_u32(number(compound, key));
        quote! { Some(#v) }
    } else {
        quote! { None }
    }
}

fn coordinate_tokens(data: &NbtCompound) -> TokenStream {
    let min_value_type = expr_type_tokens(data, "minValueType");
    let min_value = as_u16(number(data, "minValue"));
    let max_value_type = expr_type_tokens(data, "maxValueType");
    let max_value = as_u16(number(data, "maxValue"));
    let grid_offset = as_u32(number(data, "gridOffset"));
    let grid_step_size = as_u32(number(data, "gridStepSize"));
    let distribution = distribution_tokens(data);

    quote! {
        BiomeCoordinateData {
            min_value_type: #min_value_type,
            min_value: #min_value,
            max_value_type: #max_value_type,
            max_value: #max_value,
            grid_offset: #grid_offset,
            grid_step_size: #grid_step_size,
            distribution: #distribution,
        }
    }
}

fn scatter_tokens(data: &NbtCompound) -> TokenStream {
    let coords = compounds(data, "coordinates")
        .into_iter()
        .map(coordinate_tokens);
    let eval_order = eval_order_tokens(data);
    let chance_percent_type = expr_type_tokens(data, "chancePercentType");
    let chance_percent = as_u16(number(data, "chancePercent"));
    let chance_numerator = as_i32(number(data, "chanceNumerator"));
    let chance_denominator = as_i32(number(data, "chanceDenominator"));
    let iterations_type = expr_type_tokens(data, "iterationsType");
    let iterations = as_u16(number(data, "iterations"));

    quote! {
        BiomeScatterParamData {
            coordinates: &[#(#coords),*],
            eval_order: #eval_order,
            chance_percent_type: #chance_percent_type,
            chance_percent: #chance_percent,
            chance_numerator: #chance_numerator,
            chance_denominator: #chance_denominator,
            iterations_type: #iterations_type,
            iterations: #iterations,
        }
    }
}

fn feature_tokens(data: &NbtCompound) -> TokenStream {
    let empty = NbtCompound::new();
    let scatter = scatter_tokens(data.get_compound("scatter").unwrap_or(&empty));
    let feature = as_u16(number(data, "feature"));
    let identifier = as_u16(number(data, "identifier"));
    let pass = as_u16(number(data, "pass"));
    let can_use_internal = number(data, "canUseInternalFeature") != 0;

    quote! {
        BiomeConsolidatedFeature {
            scatter: #scatter,
            feature: #feature,
            identifier: #identifier,
            pass: #pass,
            can_use_internal_feature: #can_use_internal,
        }
    }
}

fn surface_material_tokens(data: &NbtCompound) -> TokenStream {
    let top_block = as_u32(number(data, "topBlock"));
    let mid_block = as_u32(number(data, "midBlock"));
    let sea_floor_block = as_u32(number(data, "seaFloorBlock"));
    let foundation_block = as_u32(number(data, "foundationBlock"));
    let sea_block = as_u32(number(data, "seaBlock"));
    let sea_floor_depth = as_i32(number(data, "seaFloorDepth"));

    quote! {
        BiomeSurfaceMaterialData {
            top_block: #top_block,
            mid_block: #mid_block,
            sea_floor_block: #sea_floor_block,
            foundation_block: #foundation_block,
            sea_block: #sea_block,
            sea_floor_depth: #sea_floor_depth,
        }
    }
}

fn weighted_tokens(data: &NbtCompound) -> TokenStream {
    let biome_identifier = as_u16(number(data, "biomeIdentifier"));
    let weight = as_u32(number(data, "weight"));
    quote! {
        BiomeWeightedData {
            biome_identifier: #biome_identifier,
            weight: #weight,
        }
    }
}

fn conditional_tokens(data: &NbtCompound) -> TokenStream {
    let transforms_into = compounds(data, "transformsInto")
        .into_iter()
        .map(weighted_tokens);
    let condition_json = as_u16(number(data, "conditionJson"));
    let min_passing_neighbors = as_u32(number(data, "minPassingNeighbors"));

    quote! {
        BiomeConditionalTransformationData {
            transforms_into: &[#(#transforms_into),*],
            condition_json: #condition_json,
            min_passing_neighbors: #min_passing_neighbors,
        }
    }
}

fn replacement_tokens(data: &NbtCompound) -> TokenStream {
    let biome = as_u16(number(data, "biome"));
    let dimension = as_u16(number(data, "dimension"));
    let targets: Vec<u16> = numbers(data, "targetBiomes")
        .into_iter()
        .map(as_u16)
        .collect();
    let target_slice = u16_slice_tokens(&targets);
    let amount = f32_lit(decimal(data, "amount"));
    let noise_freq_scale = f32_lit(decimal(data, "noiseFrequencyScale"));
    let replacement_index = as_u32(number(data, "replacementIndex"));

    quote! {
        BiomeReplacementData {
            biome: #biome,
            dimension: #dimension,
            target_biomes: #target_slice,
            amount: #amount,
            noise_frequency_scale: #noise_freq_scale,
            replacement_index: #replacement_index,
        }
    }
}

fn surface_builder_tokens(data: &NbtCompound) -> TokenStream {
    let surface_materials = match data.get_compound("surfaceMaterials") {
        Some(m) => {
            let inner = surface_material_tokens(m);
            quote! { Some(#inner) }
        }
        None => quote! { None },
    };
    let has_default_overworld = number(data, "hasDefaultOverworldSurface") != 0;
    let has_swamp = number(data, "hasSwampSurface") != 0;
    let has_frozen_ocean = number(data, "hasFrozenOceanSurface") != 0;
    let has_the_end = number(data, "hasTheEndSurface") != 0;

    let mesa_surface = match data.get_compound("mesaSurface") {
        Some(m) => {
            let clay = as_u32(number(m, "clayMaterial"));
            let hard_clay = as_u32(number(m, "hardClayMaterial"));
            let bryce = number(m, "brycePillars") != 0;
            let forest = number(m, "hasForest") != 0;
            quote! {
                Some(BiomeMesaSurfaceData {
                    clay_material: #clay,
                    hard_clay_material: #hard_clay,
                    bryce_pillars: #bryce,
                    has_forest: #forest,
                })
            }
        }
        None => quote! { None },
    };

    let capped_surface = match data.get_compound("cappedSurface") {
        Some(c) => {
            let floor: Vec<u32> = numbers(c, "floorBlocks").into_iter().map(as_u32).collect();
            let ceiling: Vec<u32> = numbers(c, "ceilingBlocks")
                .into_iter()
                .map(as_u32)
                .collect();
            let floor_slice = u32_slice_tokens(&floor);
            let ceiling_slice = u32_slice_tokens(&ceiling);
            let sea_block = opt_u32_tokens(c, "seaBlock");
            let foundation_block = opt_u32_tokens(c, "foundationBlock");
            let beach_block = opt_u32_tokens(c, "beachBlock");
            quote! {
                Some(BiomeCappedSurfaceData {
                    floor_blocks: #floor_slice,
                    ceiling_blocks: #ceiling_slice,
                    sea_block: #sea_block,
                    foundation_block: #foundation_block,
                    beach_block: #beach_block,
                })
            }
        }
        None => quote! { None },
    };

    let noise_gradient_surface = match data.get_compound("noiseGradientSurface") {
        Some(ng) => {
            let non_replaceable: Vec<u32> = numbers(ng, "nonReplaceableBlocks")
                .into_iter()
                .map(as_u32)
                .collect();
            let non_replaceable_slice = u32_slice_tokens(&non_replaceable);
            let gradient_blocks = compounds(ng, "gradientBlocks").into_iter().map(|gb| {
                let n = text(gb, "noise");
                let threshold = f32_lit(decimal(gb, "threshold"));
                let range = gb.get_compound("range");
                let r_min = f32_lit(range.map_or(0.0, |r| decimal(r, "min")));
                let r_max = f32_lit(range.map_or(0.0, |r| decimal(r, "max")));
                let block = as_u32(number(gb, "block"));
                quote! {
                    SerializedNoiseBlockSpecifier {
                        noise: #n,
                        threshold: #threshold,
                        range: (#r_min, #r_max),
                        block: #block,
                    }
                }
            });
            let empty = NbtCompound::new();
            let noise = ng.get_compound("noise").unwrap_or(&empty);
            let n_name = text(noise, "name");
            let first_octave = as_i32(number(noise, "firstOctave"));
            let amplitudes_slice = f32_slice_tokens(&decimals(noise, "amplitudes"));

            quote! {
                Some(BiomeNoiseGradientSurfaceData {
                    non_replaceable_blocks: #non_replaceable_slice,
                    gradient_blocks: &[#(#gradient_blocks),*],
                    noise: NoiseDescriptor {
                        name: #n_name,
                        first_octave: #first_octave,
                        amplitudes: #amplitudes_slice,
                    },
                })
            }
        }
        None => quote! { None },
    };

    quote! {
        BiomeSurfaceBuilderData {
            surface_materials: #surface_materials,
            has_default_overworld_surface: #has_default_overworld,
            has_swamp_surface: #has_swamp,
            has_frozen_ocean_surface: #has_frozen_ocean,
            has_the_end_surface: #has_the_end,
            mesa_surface: #mesa_surface,
            capped_surface: #capped_surface,
            noise_gradient_surface: #noise_gradient_surface,
        }
    }
}

fn chunk_gen_tokens(data: &NbtCompound) -> TokenStream {
    let climate = match data.get_compound("climate") {
        Some(c) => {
            let temp = f32_lit(decimal(c, "temperature"));
            let downfall = f32_lit(decimal(c, "downfall"));
            let snow_min = f32_lit(decimal(c, "snowAccumulationMin"));
            let snow_max = f32_lit(decimal(c, "snowAccumulationMax"));
            quote! {
                Some(BiomeClimateData {
                    temperature: #temp,
                    downfall: #downfall,
                    snow_accumulation_min: #snow_min,
                    snow_accumulation_max: #snow_max,
                })
            }
        }
        None => quote! { None },
    };

    let consolidated_features = match data.get_compound("consolidatedFeatures") {
        Some(cf) => {
            let feats = compounds(cf, "features").into_iter().map(feature_tokens);
            quote! {
                Some(&[#(#feats),*])
            }
        }
        None => quote! { None },
    };

    let mountain_params = match data.get_compound("mountainParams") {
        Some(mp) => {
            let steep = as_u32(number(mp, "steepBlock"));
            let n = number(mp, "northSlopes") != 0;
            let s = number(mp, "southSlopes") != 0;
            let w = number(mp, "westSlopes") != 0;
            let e = number(mp, "eastSlopes") != 0;
            let top = number(mp, "topSlideEnabled") != 0;
            quote! {
                Some(BiomeMountainParamsData {
                    steep_block: #steep,
                    north_slopes: #n,
                    south_slopes: #s,
                    west_slopes: #w,
                    east_slopes: #e,
                    top_slide_enabled: #top,
                })
            }
        }
        None => quote! { None },
    };

    let surface_material_adjustment = match data.get_compound("surfaceMaterialAdjustment") {
        Some(sma) => {
            let elems = compounds(sma, "biomeElements").into_iter().map(|el| {
                let freq = f32_lit(decimal(el, "noiseFrequencyScale"));
                let low = f32_lit(decimal(el, "noiseLowerBound"));
                let high = f32_lit(decimal(el, "noiseUpperBound"));
                let h_min_t = expr_type_tokens(el, "heightMinType");
                let h_min = as_u16(number(el, "heightMin"));
                let h_max_t = expr_type_tokens(el, "heightMaxType");
                let h_max = as_u16(number(el, "heightMax"));
                let empty = NbtCompound::new();
                let mats =
                    surface_material_tokens(el.get_compound("adjustedMaterials").unwrap_or(&empty));
                quote! {
                    BiomeElementData {
                        noise_freq_scale: #freq,
                        noise_lower_bound: #low,
                        noise_upper_bound: #high,
                        height_min_type: #h_min_t,
                        height_min: #h_min,
                        height_max_type: #h_max_t,
                        height_max: #h_max,
                        adjusted_materials: #mats,
                    }
                }
            });
            quote! {
                Some(&[#(#elems),*])
            }
        }
        None => quote! { None },
    };

    let overworld_gen_rules = match data.get_compound("overworldGenRules") {
        Some(ogr) => {
            let hills = compounds(ogr, "hillsTransformations")
                .into_iter()
                .map(weighted_tokens);
            let mutate = compounds(ogr, "mutateTransformations")
                .into_iter()
                .map(weighted_tokens);
            let river = compounds(ogr, "riverTransformations")
                .into_iter()
                .map(weighted_tokens);
            let shore = compounds(ogr, "shoreTransformations")
                .into_iter()
                .map(weighted_tokens);
            let pre_hills = compounds(ogr, "preHillsEdge")
                .into_iter()
                .map(conditional_tokens);
            let post_shore = compounds(ogr, "postShoreEdge")
                .into_iter()
                .map(conditional_tokens);
            let clim = compounds(ogr, "climate").into_iter().map(|c| {
                let temp = as_i32(number(c, "temperature"));
                let weight = as_u32(number(c, "weight"));
                quote! {
                    BiomeWeightedTemperatureData {
                        temperature: #temp,
                        weight: #weight,
                    }
                }
            });
            quote! {
                Some(BiomeOverworldGenRulesData {
                    hills_transformations: &[#(#hills),*],
                    mutate_transformations: &[#(#mutate),*],
                    river_transformations: &[#(#river),*],
                    shore_transformations: &[#(#shore),*],
                    pre_hills_edge: &[#(#pre_hills),*],
                    post_shore_edge: &[#(#post_shore),*],
                    climate: &[#(#clim),*],
                })
            }
        }
        None => quote! { None },
    };

    let multinoise_gen_rules = match data.get_compound("multinoiseGenRules") {
        Some(mgr) => {
            let temp = f32_lit(decimal(mgr, "temperature"));
            let hum = f32_lit(decimal(mgr, "humidity"));
            let alt = f32_lit(decimal(mgr, "altitude"));
            let weird = f32_lit(decimal(mgr, "weirdness"));
            let weight = f32_lit(decimal(mgr, "weight"));
            quote! {
                Some(BiomeMultinoiseGenRulesData {
                    temperature: #temp,
                    humidity: #hum,
                    altitude: #alt,
                    weirdness: #weird,
                    weight: #weight,
                })
            }
        }
        None => quote! { None },
    };

    let legacy_world_gen_rules = match data.get_compound("legacyWorldGenRules") {
        Some(lwgr) => {
            let pre = compounds(lwgr, "legacyPreHills")
                .into_iter()
                .map(conditional_tokens);
            quote! {
                Some(BiomeLegacyWorldGenRulesData {
                    legacy_pre_hills_edge: &[#(#pre),*],
                })
            }
        }
        None => quote! { None },
    };

    let replacement_biomes = match data.get_compound("replacementBiomes") {
        Some(rb) => {
            let reps = compounds(rb, "replacements")
                .into_iter()
                .map(replacement_tokens);
            quote! {
                Some(&[#(#reps),*])
            }
        }
        None => quote! { None },
    };

    let village_type = village_type_tokens(data);

    let surface_builder_data = match data.get_compound("surfaceBuilderData") {
        Some(sb) => {
            let inner = surface_builder_tokens(sb);
            quote! { Some(#inner) }
        }
        None => quote! { None },
    };

    let sub_surface_builder_data = match data.get_compound("subSurfaceBuilderData") {
        Some(ssb) => {
            let inner = surface_builder_tokens(ssb);
            quote! { Some(#inner) }
        }
        None => quote! { None },
    };

    quote! {
        BiomeDefinitionChunkGenData {
            climate: #climate,
            consolidated_features: #consolidated_features,
            mountain_params: #mountain_params,
            surface_material_adjustment: #surface_material_adjustment,
            overworld_gen_rules: #overworld_gen_rules,
            multinoise_gen_rules: #multinoise_gen_rules,
            legacy_world_gen_rules: #legacy_world_gen_rules,
            replacement_biomes: #replacement_biomes,
            village_type: #village_type,
            surface_builder_data: #surface_builder_data,
            sub_surface_builder_data: #sub_surface_builder_data,
        }
    }
}

fn biome_entry_tokens(entry: &NbtCompound) -> TokenStream {
    let index = as_u16(number(entry, "index"));
    let data = entry
        .get_compound("data")
        .expect("biome definition has no data compound");

    let id = as_u16(number(data, "id"));
    let temp = f32_lit(decimal(data, "temperature"));
    let downfall = f32_lit(decimal(data, "downfall"));
    let foliage_snow = f32_lit(decimal(data, "foliageSnow"));
    let depth = f32_lit(decimal(data, "depth"));
    let scale = f32_lit(decimal(data, "scale"));
    let water_argb = as_i32(number(data, "mapWaterColorARGB"));
    let rain = number(data, "rain") != 0;

    let tags = match data.get_compound("tags") {
        Some(t) => {
            let vals: Vec<u16> = numbers(t, "tags").into_iter().map(as_u16).collect();
            let slice = u16_slice_tokens(&vals);
            quote! { Some(#slice) }
        }
        None => quote! { None },
    };

    let chunk_gen_data = match data.get_compound("chunkGenData") {
        Some(cgd) => {
            let inner = chunk_gen_tokens(cgd);
            quote! { Some(#inner) }
        }
        None => quote! { None },
    };

    quote! {
        (
            #index,
            BiomeDefinitionData {
                id: #id,
                temperature: #temp,
                downfall: #downfall,
                foliage_snow: #foliage_snow,
                depth: #depth,
                scale: #scale,
                map_water_color_argb: #water_argb,
                rain: #rain,
                tags: #tags,
                chunk_gen_data: #chunk_gen_data,
            }
        )
    }
}

pub fn build() -> TokenStream {
    let document = fs::read("../../assets/bedrock/biome_definitions.nbt")
        .expect("Failed to read bedrock/biome_definitions.nbt");
    let root = read_gzip_compound_tag(Cursor::new(document))
        .expect("Failed to decode bedrock/biome_definitions.nbt");

    let biomes = compounds(&root, "biomeData");
    assert!(!biomes.is_empty(), "biome definitions contain no biomeData");
    let biome_entries = biomes.into_iter().map(biome_entry_tokens);

    let strings_list = root
        .get_list("biomeStringList")
        .expect("missing biomeStringList");
    let string_lits = strings_list.iter().map(|s| {
        let val = s.extract_string().expect("invalid biome string");
        quote! { #val }
    });

    quote! {
        pub enum CoordinateEvaluationOrder {
            XYZ,
            XZY,
            YXZ,
            YZX,
            ZXY,
            ZYX,
        }

        pub enum RandomDistributionType {
            SingleValued,
            Uniform,
            Gaussian,
            InverseGaussian,
            FixedGrid,
            JitteredGrid,
            Triangle,
        }

        pub enum VillageType {
            Desert,
            Ice,
            Savanna,
            Taiga,
            Default
        }

        pub struct BiomeDefinitionList {
            pub map_of_biome_names_to_data: &'static [(u16, BiomeDefinitionData)],
            pub string_list: &'static [&'static str],
        }

        pub struct BiomeDefinitionData {
            pub id: u16,
            pub temperature: f32,
            pub downfall: f32,
            pub foliage_snow: f32,
            pub depth: f32,
            pub scale: f32,
            pub map_water_color_argb: i32,
            pub rain: bool,
            pub tags: Option<&'static [u16]>,
            pub chunk_gen_data: Option<BiomeDefinitionChunkGenData>,
        }

        pub struct BiomeDefinitionChunkGenData {
            pub climate: Option<BiomeClimateData>,
            pub consolidated_features: Option<&'static [BiomeConsolidatedFeature]>,
            pub mountain_params: Option<BiomeMountainParamsData>,
            pub surface_material_adjustment: Option<&'static [BiomeElementData]>,
            pub overworld_gen_rules: Option<BiomeOverworldGenRulesData>,
            pub multinoise_gen_rules: Option<BiomeMultinoiseGenRulesData>,
            pub legacy_world_gen_rules: Option<BiomeLegacyWorldGenRulesData>,
            pub replacement_biomes: Option<&'static [BiomeReplacementData]>,
            pub village_type: Option<VillageType>,
            pub surface_builder_data: Option<BiomeSurfaceBuilderData>,
            pub sub_surface_builder_data: Option<BiomeSurfaceBuilderData>,
        }

        pub struct BiomeClimateData {
            pub temperature: f32,
            pub downfall: f32,
            pub snow_accumulation_min: f32,
            pub snow_accumulation_max: f32,
        }

        pub struct BiomeConsolidatedFeature {
            pub scatter: BiomeScatterParamData,
            pub feature: u16,
            pub identifier: u16,
            pub pass: u16,
            pub can_use_internal_feature: bool,
        }

        pub struct BiomeScatterParamData {
            pub coordinates: &'static [BiomeCoordinateData],
            pub eval_order: CoordinateEvaluationOrder,
            pub chance_percent_type: i32,
            pub chance_percent: u16,
            pub chance_numerator: i32,
            pub chance_denominator: i32,
            pub iterations_type: i32,
            pub iterations: u16,
        }

        pub struct BiomeCoordinateData {
            pub min_value_type: i32,
            pub min_value: u16,
            pub max_value_type: i32,
            pub max_value: u16,
            pub grid_offset: u32,
            pub grid_step_size: u32,
            pub distribution: RandomDistributionType,
        }

        pub struct BiomeMountainParamsData {
            pub steep_block: u32,
            pub north_slopes: bool,
            pub south_slopes: bool,
            pub west_slopes: bool,
            pub east_slopes: bool,
            pub top_slide_enabled: bool,
        }


        pub struct BiomeElementData {
            pub noise_freq_scale: f32,
            pub noise_lower_bound: f32,
            pub noise_upper_bound: f32,
            pub height_min_type: i32,
            pub height_min: u16,
            pub height_max_type: i32,
            pub height_max: u16,
            pub adjusted_materials: BiomeSurfaceMaterialData,
        }

        pub struct BiomeSurfaceMaterialData {
            pub top_block: u32,
            pub mid_block: u32,
            pub sea_floor_block: u32,
            pub foundation_block: u32,
            pub sea_block: u32,
            pub sea_floor_depth: i32,
        }

        pub struct BiomeOverworldGenRulesData {
            pub hills_transformations: &'static [BiomeWeightedData],
            pub mutate_transformations: &'static [BiomeWeightedData],
            pub river_transformations: &'static [BiomeWeightedData],
            pub shore_transformations: &'static [BiomeWeightedData],
            pub pre_hills_edge: &'static [BiomeConditionalTransformationData],
            pub post_shore_edge: &'static [BiomeConditionalTransformationData],
            pub climate: &'static [BiomeWeightedTemperatureData],
        }

        pub struct BiomeWeightedData {
            pub biome_identifier: u16,
            pub weight: u32,
        }

        pub struct BiomeConditionalTransformationData {
            pub transforms_into: &'static [BiomeWeightedData],
            pub condition_json: u16,
            pub min_passing_neighbors: u32,
        }

        pub struct BiomeWeightedTemperatureData {
            pub temperature: i32,
            pub weight: u32,
        }

        pub struct BiomeMultinoiseGenRulesData {
            pub temperature: f32,
            pub humidity: f32,
            pub altitude: f32,
            pub weirdness: f32,
            pub weight: f32,
        }

        pub struct BiomeLegacyWorldGenRulesData {
            pub legacy_pre_hills_edge: &'static [BiomeConditionalTransformationData],
        }

        pub struct BiomeReplacementData {
            pub biome: u16,
            pub dimension: u16,
            pub target_biomes: &'static [u16],
            pub amount: f32,
            pub noise_frequency_scale: f32,
            pub replacement_index: u32,
        }

        pub struct BiomeSurfaceBuilderData {
            pub surface_materials: Option<BiomeSurfaceMaterialData>,
            pub has_default_overworld_surface: bool,
            pub has_swamp_surface: bool,
            pub has_frozen_ocean_surface: bool,
            pub has_the_end_surface: bool,
            pub mesa_surface: Option<BiomeMesaSurfaceData>,
            pub capped_surface: Option<BiomeCappedSurfaceData>,
            pub noise_gradient_surface: Option<BiomeNoiseGradientSurfaceData>,
        }

        pub struct BiomeMesaSurfaceData {
            pub clay_material: u32,
            pub hard_clay_material: u32,
            pub bryce_pillars: bool,
            pub has_forest: bool,
        }

        pub struct BiomeCappedSurfaceData {
            pub floor_blocks: &'static [u32],
            pub ceiling_blocks: &'static [u32],
            pub sea_block: Option<u32>,
            pub foundation_block: Option<u32>,
            pub beach_block: Option<u32>,
        }

        pub struct BiomeNoiseGradientSurfaceData {
            pub non_replaceable_blocks: &'static [u32],
            pub gradient_blocks: &'static [SerializedNoiseBlockSpecifier],
            pub noise: NoiseDescriptor,
        }

        pub struct SerializedNoiseBlockSpecifier {
            pub noise: &'static str,
            pub threshold: f32,
            pub range: (f32, f32),
            pub block: u32,
        }

        pub struct NoiseDescriptor {
            pub name: &'static str,
            pub first_octave: i32,
            pub amplitudes: &'static [f32],
        }

        pub const BIOME_DEFINITIONS: BiomeDefinitionList = BiomeDefinitionList {
            map_of_biome_names_to_data: &[
                #(#biome_entries),*
            ],
            string_list: &[
                #(#string_lits),*
            ],
        };
    }
}
