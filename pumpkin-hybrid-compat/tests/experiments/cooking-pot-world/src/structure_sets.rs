use std::{collections::BTreeMap, path::PathBuf};

use pumpkin_data::{
    structure_sets,
    structures::{
        ConcentricRingsStructurePlacement, ExclusionZone, FrequencyReductionMethod,
        RandomSpreadStructurePlacement, SpreadType as EngineSpread, StructureKeys,
        StructurePlacement, StructurePlacementType, StructureSet, WeightedEntry,
    },
};
use pumpkin_hybrid_compat::{
    Result,
    checksum::digest,
    worldgen::{FabricStructureSet, FrequencyReduction, PlacementKind, SpreadType},
};

pub(super) fn install(
    jars: Vec<(PathBuf, Vec<FabricStructureSet>)>,
    assets: &str,
    absent: &[&str],
) -> Result<BTreeMap<String, String>> {
    let mut saved = BTreeMap::new();
    let mut sets = Vec::new();
    let mut extras = Vec::new();
    for (jar, entries) in jars {
        for set in entries {
            let mut source = serde_json::to_vec(&set)?;
            if set.structures.iter().any(|entry| {
                matches!(
                    StructureKeys::from_name(&entry.structure),
                    Some(StructureKeys::Dynamic(_))
                )
            }) {
                source.extend_from_slice(assets.as_bytes());
            }
            let fingerprint = digest(source.as_slice())?;
            if saved.insert(set.name.clone(), fingerprint).is_some() {
                return Err(format!(
                    "{}: conjunto de estructuras {} duplicado",
                    jar.display(),
                    set.name
                )
                .into());
            }
            let structures = set
                .structures
                .into_iter()
                .map(|entry| {
                    let name = entry
                        .structure
                        .strip_prefix("minecraft:")
                        .unwrap_or(&entry.structure);
                    let structure = StructureKeys::from_name(name).ok_or_else(|| {
                        format!(
                            "{}: conjunto {} requiere la estructura {}",
                            jar.display(),
                            set.name,
                            entry.structure
                        )
                    })?;
                    Ok(WeightedEntry {
                        structure,
                        weight: entry.weight,
                    })
                })
                .collect::<std::result::Result<Vec<_>, String>>()?;
            let placement = set.placement;
            if placement.super_exclusion_zone.is_some()
                || placement.min_distance_from_world_origin.is_some()
            {
                let super_exclusion = placement
                    .super_exclusion_zone
                    .as_ref()
                    .map(|zone| {
                        let names = pumpkin_hybrid_compat::worldgen::structure_set_tag(&jar, &zone.other_set)?;
                        Ok::<_, Box<dyn std::error::Error>>((
                            names.into_iter().map(|name| &*name.leak()).collect::<Vec<&'static str>>(),
                            zone.chunk_count,
                        ))
                    })
                    .transpose()
                    .map_err(|error| format!("{}: conjunto {}: {error}", jar.display(), set.name))?;
                extras.push((
                    set.name.clone(),
                    pumpkin_world::generation::structure::placement::PlacementExtras {
                        min_distance_from_origin: placement.min_distance_from_world_origin,
                        super_exclusion,
                    },
                ));
            }
            let placement_type = match placement.kind {
                PlacementKind::RandomSpread | PlacementKind::AdvancedRandomSpread => {
                    StructurePlacementType::RandomSpread(RandomSpreadStructurePlacement {
                        spacing: placement.spacing.ok_or("random_spread: falta spacing")?,
                        separation: placement
                            .separation
                            .ok_or("random_spread: falta separation")?,
                        spread_type: placement.spread_type.map(|spread| match spread {
                            SpreadType::Linear => EngineSpread::Linear,
                            SpreadType::Triangular => EngineSpread::Triangular,
                        }),
                    })
                }
                PlacementKind::ConcentricRings => {
                    StructurePlacementType::ConcentricRings(ConcentricRingsStructurePlacement {
                        distance: placement
                            .distance
                            .ok_or("concentric_rings: falta distance")?,
                        spread: placement.spread.ok_or("concentric_rings: falta spread")?,
                        count: placement.count.ok_or("concentric_rings: falta count")?,
                        preferred_biomes: "",
                    })
                }
                PlacementKind::DimensionOrigin => StructurePlacementType::DimensionOrigin,
            };
            let preferred_ring_biomes = placement
                .preferred_biomes
                .map(super::jigsaw_structures::resolve_biomes)
                .transpose()
                .map_err(|error| format!("{}: conjunto {}: {error}", jar.display(), set.name))?;
            let set_data = StructureSet {
                structures: structures.leak(),
                placement: StructurePlacement {
                    salt: placement.salt.unwrap_or(0) as u32,
                    frequency: placement.frequency,
                    frequency_reduction_method: placement.frequency_reduction_method.map(
                        |method| match method {
                            FrequencyReduction::Default => FrequencyReductionMethod::Default,
                            FrequencyReduction::LegacyType1 => {
                                FrequencyReductionMethod::LegacyType1
                            }
                            FrequencyReduction::LegacyType2 => {
                                FrequencyReductionMethod::LegacyType2
                            }
                            FrequencyReduction::LegacyType3 => {
                                FrequencyReductionMethod::LegacyType3
                            }
                        },
                    ),
                    exclusion_zone: placement.exclusion_zone.map(|zone| ExclusionZone {
                        other_set: zone.other_set.leak(),
                        chunk_count: zone.chunk_count,
                    }),
                    locate_offset: placement.locate_offset,
                    placement_type,
                },
            };
            sets.push((
                set.name,
                structure_sets::Registration {
                    set: set_data,
                    preferred_ring_biomes,
                },
            ));
        }
    }
    // A set the instance's version lacks keeps its place, for the order of the others.
    for name in absent {
        let set = StructureSet {
            structures: &[],
            placement: StructurePlacement {
                salt: 0,
                frequency: Some(0.0),
                frequency_reduction_method: None,
                exclusion_zone: None,
                locate_offset: [0; 3],
                placement_type: StructurePlacementType::RandomSpread(RandomSpreadStructurePlacement {
                    spacing: 1,
                    separation: 0,
                    spread_type: None,
                }),
            },
        };
        sets.push(((*name).to_owned(), structure_sets::Registration { set, preferred_ring_biomes: None }));
    }
    if !sets.is_empty() {
        structure_sets::install(sets)?;
        // The placements now have their `'static` addresses.
        let mut by_address = std::collections::HashMap::new();
        for (name, extra) in extras {
            let set = structure_sets::get(&name).ok_or_else(|| format!("conjunto {name} sin registrar"))?;
            by_address.insert(std::ptr::from_ref(&set.placement) as usize, extra);
        }
        if !by_address.is_empty() {
            pumpkin_world::generation::structure::placement::PLACEMENT_EXTRAS
                .set(by_address)
                .map_err(|_| "ya hay extras de colocación")?;
        }
        println!(
            "Generación Fabric: {} conjuntos de estructuras",
            saved.len()
        );
    }
    Ok(saved)
}
