use std::{collections::BTreeMap, path::PathBuf};

use pumpkin_data::{
    biome_registry,
    structure_registry::{self, Registration},
    structures::{
        BoundingBoxType, GenerationStep, HeightProvider, SpawnOverride, Structure,
        StructureKeys, StructureType, TerrainAdaptation, TrapezoidHeightProvider,
        UniformHeightProvider,
    },
    tag::{RegistryKey, get_tag_ids},
};
use pumpkin_hybrid_compat::{
    Result,
    worldgen::jigsaw_structure::{
        BiomeSelection, DecorationStep, FabricStructure, HeightProvider as Height, JigsawStructure,
        LiquidSettings, OverrideBox, StartHeight, SurfaceHeightmap, TerrainAdaptation as Terrain,
    },
};
use pumpkin_world::generation::structure::structures::jigsaw::TemplatePool;

pub(super) fn install(
    jars: Vec<(PathBuf, BTreeMap<String, FabricStructure>)>,
    has_pool: impl Fn(&str) -> bool,
) -> Result<()> {
    let mut entries = Vec::new();
    let mut generators = std::collections::HashMap::new();
    for (jar, definitions) in jars {
        for (id, definition) in definitions {
            let definition = match definition {
                FabricStructure::Jigsaw(definition) => definition,
                FabricStructure::RepurposedJigsaw(definition) => {
                    let kind = super::repurposed::Kind::Generic;
                    entries.push((id.clone(), repurposed(&jar, &id, definition, kind, &has_pool, &mut generators)?));
                    continue;
                }
                FabricStructure::RepurposedNetherJigsaw(definition) => {
                    let kind = super::repurposed::Kind::Nether;
                    entries.push((id.clone(), repurposed(&jar, &id, definition, kind, &has_pool, &mut generators)?));
                    continue;
                }
                FabricStructure::RepurposedCityNether(definition) => {
                    let kind = super::repurposed::Kind::CityNether;
                    entries.push((id.clone(), repurposed(&jar, &id, definition, kind, &has_pool, &mut generators)?));
                    continue;
                }
                FabricStructure::RepurposedShipwreckNether(definition) => {
                    let kind = super::repurposed::Kind::ShipwreckNether;
                    entries.push((id.clone(), repurposed(&jar, &id, definition, kind, &has_pool, &mut generators)?));
                    continue;
                }
                FabricStructure::RepurposedStrongholdEnd(definition) => {
                    let kind = super::repurposed::Kind::StrongholdEnd;
                    entries.push((id.clone(), repurposed(&jar, &id, definition, kind, &has_pool, &mut generators)?));
                    continue;
                }
                FabricStructure::RepurposedMineshaftEnd(definition) => {
                    let kind = super::repurposed::Kind::MineshaftEnd;
                    entries.push((id.clone(), repurposed(&jar, &id, definition, kind, &has_pool, &mut generators)?));
                    continue;
                }
                FabricStructure::RepurposedMineshaft(definition) => {
                    let kind = super::repurposed::Kind::Mineshaft;
                    entries.push((id.clone(), repurposed(&jar, &id, definition, kind, &has_pool, &mut generators)?));
                    continue;
                }
                FabricStructure::RepurposedMansion(definition) => {
                    let pool = format!("repurposed_structures:mansions/{}/entrance", definition.mansion_type);
                    let generator = super::repurposed_mansion::generator(super::repurposed_mansion::Mansion {
                        mansion_type: definition.mansion_type,
                        foundation: super::material::block_state(definition.foundation_block)
                            .map_err(|error| format!("{}: structure {id}: {error}", jar.display()))?,
                        pillar_only_to_land: definition.pillar_only_to_land,
                        biome_radius: definition.valid_biome_radius_check,
                        waterlog: !matches!(definition.liquid_settings, Some(LiquidSettings::IgnoreWaterlogging)),
                    });
                    let registration = custom(
                        &id,
                        (&pool, generator),
                        (definition.biomes, definition.step),
                        definition.terrain_adaptation,
                        definition.spawn_overrides,
                        &has_pool,
                        &mut generators,
                    )
                    .map_err(|error| format!("{}: structure {id}: {error}", jar.display()))?;
                    entries.push((id, registration));
                    continue;
                }
                FabricStructure::RepurposedMonument(definition) => {
                    let pool = format!("repurposed_structures:monuments/{}/rooms/core", definition.monument_type);
                    let generator = super::repurposed_monument::generator(super::repurposed_monument::Monument {
                        monument_type: definition.monument_type,
                        biome_radius: definition.valid_biome_radius_check,
                        fixed_y: definition.fixed_y_spawn,
                        center_weight: definition.center_terrain_height_weight,
                        liquid: match definition.liquid_settings {
                            Some(LiquidSettings::IgnoreWaterlogging) => {
                                pumpkin_world::generation::structure::structures::jigsaw_placement::LiquidSettings::IgnoreWaterlogDone
                            }
                            _ => pumpkin_world::generation::structure::structures::jigsaw_placement::LiquidSettings::ApplyWaterlog,
                        },
                    });
                    let registration = custom(
                        &id,
                        (&pool, generator),
                        (definition.biomes, definition.step),
                        definition.terrain_adaptation,
                        definition.spawn_overrides,
                        &has_pool,
                        &mut generators,
                    )
                    .map_err(|error| format!("{}: structure {id}: {error}", jar.display()))?;
                    entries.push((id, registration));
                    continue;
                }
                FabricStructure::FormationsSimple(definition) => {
                    let start = super::formations::Start {
                        pool: definition.template,
                        placement: definition.placement,
                        kind: super::formations::Kind::Simple,
                    };
                    let pool = start.pool.clone();
                    let registration = custom(
                        &id,
                        (&pool, super::formations::generator(start)),
                        (definition.biomes, definition.step),
                        definition.terrain_adaptation,
                        definition.spawn_overrides,
                        &has_pool,
                        &mut generators,
                    )
                    .map_err(|error| format!("{}: structure {id}: {error}", jar.display()))?;
                    entries.push((id, registration));
                    continue;
                }
                FabricStructure::FormationsPieced(definition) => {
                    let start = super::formations::Start {
                        pool: definition.start_pool,
                        placement: definition.placement,
                        kind: super::formations::Kind::Pieced(
                            definition.max_depth,
                            definition.max_distance_from_center,
                        ),
                    };
                    let pool = start.pool.clone();
                    let registration = custom(
                        &id,
                        (&pool, super::formations::generator(start)),
                        (definition.biomes, definition.step),
                        definition.terrain_adaptation,
                        definition.spawn_overrides,
                        &has_pool,
                        &mut generators,
                    )
                    .map_err(|error| format!("{}: structure {id}: {error}", jar.display()))?;
                    entries.push((id, registration));
                    continue;
                }
            };
            // Vanilla generators other than jigsaw ignore `start_pool`, so such a
            // replacement would silently keep the vanilla structure.
            if let Some(key) = StructureKeys::from_name(&id)
                && Structure::get(&key).start_pool.is_none()
            {
                return Err(format!(
                    "{}: structure {id}: solo se pueden sustituir estructuras jigsaw vanilla",
                    jar.display()
                )
                .into());
            }
            let compiled = compile(definition, &has_pool)
                .map_err(|error| format!("{}: structure {id}: {error}", jar.display()))?;
            if StructureKeys::from_name(&id).is_none()
                && let Some(generator) = super::code_structures::generator(&compiled.structure)
            {
                generators.insert(id.clone().leak(), generator);
            }
            entries.push((id, compiled));
        }
    }
    if !entries.is_empty() {
        println!("Generación Fabric: {} estructuras jigsaw", entries.len());
        structure_registry::install(entries)?;
    }
    if !generators.is_empty() {
        pumpkin_world::generation::structure::install_custom_generators(generators)?;
    }
    Ok(())
}

/// A Repurposed Structures jigsaw structure, which its host module assembles.
fn repurposed(
    jar: &std::path::Path,
    id: &str,
    mut structure: pumpkin_hybrid_compat::worldgen::jigsaw_structure::RepurposedJigsaw,
    kind: super::repurposed::Kind,
    has_pool: &impl Fn(&str) -> bool,
    generators: &mut std::collections::HashMap<
        &'static str,
        pumpkin_world::generation::structure::CustomGenerator,
    >,
) -> Result<Registration> {
    let pool = structure.start_pool.clone();
    // The generator reads neither the biomes nor the spawn overrides, which the registration takes.
    let biomes = std::mem::replace(&mut structure.biomes, BiomeSelection::List(Vec::new()));
    let spawn_overrides = std::mem::take(&mut structure.spawn_overrides);
    let (step, terrain) = (structure.step, structure.terrain_adaptation);
    let start_height = height_of(structure.start_height.clone());
    let generator = super::repurposed::generator(super::repurposed::Definition {
        id: id.to_owned(),
        nether: kind == super::repurposed::Kind::Nether,
        mineshaft: kind == super::repurposed::Kind::Mineshaft,
        kind,
        structure,
        start_height,
    });
    custom(id, (&pool, generator), (biomes, step), terrain, spawn_overrides, has_pool, generators)
        .map_err(|error| format!("{}: structure {id}: {error}", jar.display()).into())
}

/// A structure the host generates: its settings as a structure's, and its generator.
fn custom(
    id: &str,
    (pool, generator): (&str, pumpkin_world::generation::structure::CustomGenerator),
    (biomes, step): (BiomeSelection, DecorationStep),
    terrain: Terrain,
    spawn_overrides: std::collections::BTreeMap<
        String,
        pumpkin_hybrid_compat::worldgen::jigsaw_structure::SpawnOverride,
    >,
    has_pool: &impl Fn(&str) -> bool,
    generators: &mut std::collections::HashMap<
        &'static str,
        pumpkin_world::generation::structure::CustomGenerator,
    >,
) -> Result<Registration> {
    if StructureKeys::from_name(id).is_some() {
        return Err("una estructura con generador propio no puede sustituir una vanilla".into());
    }
    if !has_pool(pool) && TemplatePool::discover(pool).is_none() {
        return Err(format!("template_pool {pool} desconocido").into());
    }
    generators.insert(id.to_owned().leak(), generator);
    Ok(Registration {
        biomes: resolve_biomes(biomes)?,
        jigsaw_vertical_limit: 0,
        structure: Structure {
            biomes: "",
            step: step_of(step),
            start_pool: None,
            start_jigsaw_name: None,
            size: None,
            terrain_adaptation: terrain_of(terrain),
            start_height: None,
            project_start_to_heightmap: None,
            max_distance_from_center: None,
            liquid_settings: None,
            dimension_padding: None,
            use_expansion_hack: None,
            pool_aliases: &[],
            spawn_overrides: spawn_overrides_of(spawn_overrides),
            is_beached: None,
            mineshaft_type: None,
            biome_temp: None,
            cluster_probability: None,
            large_probability: None,
            structure_type: StructureType::Jigsaw,
        },
    })
}

const fn step_of(step: DecorationStep) -> GenerationStep {
    match step {
        DecorationStep::RawGeneration => GenerationStep::RawGeneration,
        DecorationStep::Lakes => GenerationStep::Lakes,
        DecorationStep::LocalModifications => GenerationStep::LocalModifications,
        DecorationStep::UndergroundStructures => GenerationStep::UndergroundStructures,
        DecorationStep::SurfaceStructures => GenerationStep::SurfaceStructures,
        DecorationStep::Strongholds => GenerationStep::Strongholds,
        DecorationStep::UndergroundOres => GenerationStep::UndergroundOres,
        DecorationStep::UndergroundDecoration => GenerationStep::UndergroundDecoration,
        DecorationStep::FluidSprings => GenerationStep::FluidSprings,
        DecorationStep::VegetalDecoration => GenerationStep::VegetalDecoration,
        DecorationStep::TopLayerModification => GenerationStep::TopLayerModification,
    }
}

const fn terrain_of(terrain: Terrain) -> TerrainAdaptation {
    match terrain {
        Terrain::None => TerrainAdaptation::None,
        Terrain::BeardThin => TerrainAdaptation::BeardThin,
        Terrain::BeardBox => TerrainAdaptation::BeardBox,
        Terrain::Bury => TerrainAdaptation::Bury,
        Terrain::Encapsulate => TerrainAdaptation::Encapsulate,
    }
}

fn spawn_overrides_of(
    overrides: std::collections::BTreeMap<
        String,
        pumpkin_hybrid_compat::worldgen::jigsaw_structure::SpawnOverride,
    >,
) -> &'static [SpawnOverride] {
    use pumpkin_data::entity::MobCategory;
    overrides
        .into_iter()
        .filter_map(|(category, spawn_override)| {
            // `MobCategory.getSerializedName`
            let category: &'static MobCategory = match category.as_str() {
                "monster" => &MobCategory::MONSTER,
                "creature" => &MobCategory::CREATURE,
                "ambient" => &MobCategory::AMBIENT,
                "axolotls" => &MobCategory::AXOLOTLS,
                "underground_water_creature" => &MobCategory::UNDERGROUND_WATER_CREATURE,
                "water_creature" => &MobCategory::WATER_CREATURE,
                "water_ambient" => &MobCategory::WATER_AMBIENT,
                "misc" => &MobCategory::MISC,
                _ => return None,
            };
            Some((category, spawn_override))
        })
        .map(|(category, spawn_override)| SpawnOverride {
            category,
            bounding_box: match spawn_override.bounding_box {
                OverrideBox::Piece => BoundingBoxType::Piece,
                OverrideBox::Full => BoundingBoxType::Full,
            },
            spawns: spawn_override
                .spawns
                .into_iter()
                .map(|spawn| pumpkin_data::biome::Spawner {
                    min_count: spawn.count.get_min(),
                    max_count: spawn.count.get_max(),
                    r#type: spawn.entity.leak(),
                    weight: spawn.weight as i32,
                })
                .collect::<Vec<_>>()
                .leak(),
        })
        .collect::<Vec<_>>()
        .leak()
}

pub(super) fn resolve_biomes(selection: BiomeSelection) -> Result<Vec<u16>> {
    let biome_id = |name: &str| {
        biome_registry::by_name(name)
            .map(|biome| u16::from(biome.id))
            .ok_or_else(|| format!("bioma {name} desconocido"))
    };
    Ok(match selection {
        BiomeSelection::Id(id) => {
            if let Some(tag) = id.strip_prefix('#') {
                get_tag_ids(RegistryKey::WorldgenBiome, tag)
                    .ok_or_else(|| format!("etiqueta de biomas {id} desconocida"))?
                    .to_vec()
            } else {
                vec![biome_id(&id)?]
            }
        }
        BiomeSelection::List(ids) => ids
            .iter()
            .map(|id| biome_id(id))
            .collect::<std::result::Result<Vec<_>, _>>()?,
    })
}

fn compile(definition: JigsawStructure, has_pool: &impl Fn(&str) -> bool) -> Result<Registration> {
    if !has_pool(&definition.start_pool) && TemplatePool::discover(&definition.start_pool).is_none()
    {
        return Err(format!("template_pool {} desconocido", definition.start_pool).into());
    }
    let biomes = resolve_biomes(definition.biomes)?;
    let start_height = height_of(definition.start_height);
    let (horizontal, vertical) = definition.max_distance_from_center.axes();
    Ok(Registration {
        biomes,
        jigsaw_vertical_limit: vertical,
        structure: Structure {
            biomes: "",
            step: step_of(definition.step),
            start_pool: Some(definition.start_pool.leak()),
            start_jigsaw_name: definition.start_jigsaw_name.map(|id| &*id.leak()),
            size: Some(definition.size),
            terrain_adaptation: terrain_of(definition.terrain_adaptation),
            start_height: Some(start_height),
            project_start_to_heightmap: definition.project_start_to_heightmap.map(|projection| {
                match projection {
                    SurfaceHeightmap::WorldSurface => "WORLD_SURFACE",
                    SurfaceHeightmap::WorldSurfaceWg => "WORLD_SURFACE_WG",
                    // Both read the noise estimate at the start, where they treat water alike.
                    SurfaceHeightmap::OceanFloor | SurfaceHeightmap::OceanFloorWg => {
                        "OCEAN_FLOOR_WG"
                    }
                }
            }),
            max_distance_from_center: Some(horizontal),
            liquid_settings: definition.liquid_settings.map(|setting| match setting {
                LiquidSettings::ApplyWaterlogging => "apply_waterlogging",
                LiquidSettings::IgnoreWaterlogging => "ignore_waterlogging",
            }),
            dimension_padding: definition
                .dimension_padding
                .map(pumpkin_hybrid_compat::worldgen::jigsaw_structure::DimensionPadding::sides),
            use_expansion_hack: Some(definition.use_expansion_hack),
            pool_aliases: leak_pool_aliases(definition.pool_aliases),
            spawn_overrides: spawn_overrides_of(definition.spawn_overrides),
            is_beached: None,
            mineshaft_type: None,
            biome_temp: None,
            cluster_probability: None,
            large_probability: None,
            structure_type: StructureType::Jigsaw,
        },
    })
}

fn height_of(start_height: StartHeight) -> HeightProvider {
    match start_height {
        StartHeight::Anchor(anchor) | StartHeight::Provider(Height::Constant { value: anchor }) => {
            HeightProvider::Constant(anchor.into())
        }
        StartHeight::Provider(Height::Uniform {
            min_inclusive,
            max_inclusive,
        }) => HeightProvider::Uniform(UniformHeightProvider {
            min_inclusive: min_inclusive.into(),
            max_inclusive: max_inclusive.into(),
        }),
        StartHeight::Provider(Height::Trapezoid {
            min_inclusive,
            max_inclusive,
            plateau,
        }) => HeightProvider::Trapezoid(TrapezoidHeightProvider {
            min_inclusive: min_inclusive.into(),
            max_inclusive: max_inclusive.into(),
            plateau: plateau.map(i32::from),
        }),
    }
}

/// The engine's `PoolAliasBinding`s for a structure from a JAR.
fn leak_pool_aliases(
    aliases: Vec<pumpkin_hybrid_compat::worldgen::jigsaw_structure::PoolAlias>,
) -> &'static [pumpkin_data::structures::PoolAliasBinding] {
    use pumpkin_data::structures::{
        PoolAliasBinding, WeightedPoolAliasGroup, WeightedPoolAliasTarget,
    };
    use pumpkin_hybrid_compat::worldgen::jigsaw_structure::PoolAlias;
    let leak = |text: String| -> &'static str { text.leak() };
    aliases
        .into_iter()
        .map(|alias| match alias {
            PoolAlias::Direct { alias, target } => PoolAliasBinding::Direct {
                alias: leak(alias),
                target: leak(target),
            },
            PoolAlias::Random { alias, targets } => PoolAliasBinding::Random {
                alias: leak(alias),
                targets: targets
                    .into_iter()
                    .map(|target| WeightedPoolAliasTarget {
                        target: leak(target.data),
                        weight: target.weight,
                    })
                    .collect::<Vec<_>>()
                    .leak(),
            },
            PoolAlias::RandomGroup { groups } => PoolAliasBinding::RandomGroup {
                groups: groups
                    .into_iter()
                    .map(|group| WeightedPoolAliasGroup {
                        bindings: leak_pool_aliases(group.data),
                        weight: group.weight,
                    })
                    .collect::<Vec<_>>()
                    .leak(),
            },
        })
        .collect::<Vec<_>>()
        .leak()
}
