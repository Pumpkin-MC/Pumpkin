use std::{collections::BTreeMap, path::PathBuf};

use pumpkin_data::{
    biome::{Biome, SpawnCosts, Spawner},
    biome_registry::{Registration, SpawnRoster, SpawnRules},
    carver::{
        self, CanyonCarverConfig, CanyonShapeConfig, CarverAdditionalConfig, CarverConfig,
        CaveCarverConfig, HeightProvider, TrapezoidHeightProvider, UniformHeightProvider,
    },
    entity::{EntityType, MobCategory},
    particle::Particle,
    placed_feature::PlacedFeature,
    sound::Sound,
};
use pumpkin_hybrid_compat::{
    Result,
    checksum::digest,
    worldgen::{
        BuiltinCarver, CarverHeight, CarverKind, FabricBiome, FabricCarver, HeightDistribution,
        MobSpawns, SpawnCategory, TemperatureModifier,
    },
};
use pumpkin_util::biome::{TemperatureModifier as EngineModifier, Weather};
use pumpkin_world::generation::feature::placed_features::{Feature, PLACED_FEATURES};

use super::placed_features::InstalledFeatures;

fn builtin_carver(id: &str) -> Option<&'static CarverConfig> {
    Some(match BuiltinCarver::from_id(id)? {
        BuiltinCarver::Cave => &carver::CAVE,
        BuiltinCarver::CaveExtraUnderground => &carver::CAVE_EXTRA_UNDERGROUND,
        BuiltinCarver::Canyon => &carver::CANYON,
        BuiltinCarver::NetherCave => &carver::NETHER_CAVE,
    })
}

pub(super) fn prepare_spawns(data: MobSpawns) -> Result<SpawnRules> {
    let entity_type = |id: &str| {
        EntityType::from_name(id.strip_prefix("minecraft:").unwrap_or(id))
            .filter(|kind| kind.mob && kind.summonable && kind.category != &MobCategory::MISC)
            .ok_or_else(|| format!("entidad {id} fuera del contrato de aparición de criaturas"))
    };
    let mut rules = SpawnRules::default();
    for (category, mobs) in data.spawns_by_category {
        let category = match category {
            SpawnCategory::Monster => MobCategory::MONSTER,
            SpawnCategory::Creature => MobCategory::CREATURE,
            SpawnCategory::Ambient => MobCategory::AMBIENT,
            SpawnCategory::Axolotls => MobCategory::AXOLOTLS,
            SpawnCategory::UndergroundWaterCreature => MobCategory::UNDERGROUND_WATER_CREATURE,
            SpawnCategory::WaterCreature => MobCategory::WATER_CREATURE,
            SpawnCategory::WaterAmbient => MobCategory::WATER_AMBIENT,
            SpawnCategory::Misc => MobCategory::MISC,
        };
        let entries = mobs
            .into_iter()
            .map(|mob| {
                let kind = entity_type(&mob.entity)?;
                let (min_count, max_count) = mob.count_bounds();
                Ok((
                    mob.weight,
                    Spawner {
                        r#type: kind.resource_name,
                        min_count,
                        max_count,
                        weight: i32::try_from(mob.weight).unwrap_or(i32::MAX),
                    },
                ))
            })
            .collect::<std::result::Result<Vec<_>, String>>()?;
        rules.categories[category.id] = Some(SpawnRoster::new(entries)?);
    }
    for (id, cost) in data.spawn_costs {
        let entity = entity_type(&id)?;
        if rules
            .costs
            .insert(
                entity.resource_name,
                SpawnCosts {
                    energy_budget: cost.energy_budget,
                    charge: cost.charge,
                },
            )
            .is_some()
        {
            return Err(format!("coste duplicado para la entidad {id}").into());
        }
    }
    Ok(rules)
}

pub(super) fn install(
    jars: Vec<(PathBuf, Vec<FabricBiome>)>,
    carver_jars: Vec<(PathBuf, BTreeMap<String, FabricCarver>)>,
    features: &InstalledFeatures,
) -> Result<BTreeMap<String, String>> {
    let mut carvers = BTreeMap::new();
    for (jar, entries) in carver_jars {
        for (id, entry) in entries {
            let y = match entry.y {
                CarverHeight::Constant(anchor) => HeightProvider::Constant(anchor),
                CarverHeight::Provider(provider) => match provider {
                    HeightDistribution::Uniform {
                        min_inclusive,
                        max_inclusive,
                    } => HeightProvider::Uniform(UniformHeightProvider {
                        min_inclusive,
                        max_inclusive,
                    }),
                    HeightDistribution::Trapezoid {
                        min_inclusive,
                        max_inclusive,
                        plateau,
                    } => HeightProvider::Trapezoid(TrapezoidHeightProvider {
                        min_inclusive,
                        max_inclusive,
                        plateau: Some(i32::from(plateau)),
                    }),
                    HeightDistribution::BiasedToBottom {
                        min_inclusive,
                        max_inclusive,
                        inner,
                    } => HeightProvider::BiasedToBottom {
                        min_inclusive,
                        max_inclusive,
                        inner,
                    },
                },
            };
            let additional = match entry.kind {
                CarverKind::Canyon(canyon) => {
                    let shape = canyon.shape;
                    CarverAdditionalConfig::Canyon(CanyonCarverConfig {
                        vertical_rotation: canyon.vertical_rotation,
                        shape: CanyonShapeConfig {
                            distance_factor: shape.distance_factor,
                            thickness: shape.thickness,
                            width_smoothness: shape.width_smoothness,
                            horizontal_radius_factor: shape.horizontal_radius_factor,
                            vertical_radius_default_factor: shape.vertical_radius_default_factor,
                            vertical_radius_center_factor: shape.vertical_radius_center_factor,
                            y_scale: shape.y_scale,
                        },
                    })
                }
                CarverKind::Cave(cave) => CarverAdditionalConfig::Cave(CaveCarverConfig {
                    count: cave.count,
                    horizontal_radius_multiplier: cave.horizontal_radius_multiplier,
                    vertical_radius_multiplier: cave.vertical_radius_multiplier,
                    floor_level: cave.floor_level,
                    room_vertical_radius_multiplier: cave.room_vertical_radius_multiplier,
                    start_vertical_radius_multiplier: cave.start_vertical_radius_multiplier,
                    thickness: cave.thickness,
                    weird_thickness_bias: cave.weird_thickness_bias,
                }),
            };
            let config: &'static CarverConfig = Box::leak(Box::new(CarverConfig {
                probability: entry.probability,
                y,
                additional,
            }));
            if carvers
                .insert(id.clone(), (config, entry.fingerprint))
                .is_some()
            {
                return Err(format!("{}: carver {id} duplicado", jar.display()).into());
            }
        }
    }
    let mut saved = BTreeMap::new();
    let mut registrations = Vec::new();
    for (jar, biomes) in jars {
        for biome in biomes {
            let network_data =
                pumpkin_core::data::datapack::dynamic_registry_loader::json_to_registry_nbt_bytes(
                    &biome.network_definition(),
                );
            if let Some(name) = biome.name.strip_prefix("minecraft:")
                && Biome::from_name(name).is_none()
            {
                return Err(format!(
                    "{}: bioma vanilla {} desconocido",
                    jar.display(),
                    biome.name
                )
                .into());
            }
            if let Some(sound) = biome.ambient.sounds.iter().find(|sound| {
                Sound::from_name(sound.strip_prefix("minecraft:").unwrap_or(sound)).is_none()
            }) {
                return Err(format!(
                    "{}: bioma {} requiere el sonido {sound}",
                    jar.display(),
                    biome.name
                )
                .into());
            }
            for particle in &biome.ambient.particles {
                use Particle::*;
                let name = particle.strip_prefix("minecraft:").unwrap_or(particle);
                if matches!(
                    Particle::from_name(name),
                    None | Some(
                        Block
                            | BlockMarker
                            | BlockCrumble
                            | DragonBreath
                            | Dust
                            | DustColorTransition
                            | DustPillar
                            | Effect
                            | EntityEffect
                            | FallingDust
                            | Flash
                            | Geyser
                            | GeyserBase
                            | GeyserPlume
                            | GeyserPoof
                            | InstantEffect
                            | Item
                            | SculkCharge
                            | Shriek
                            | TintedLeaves
                            | Trail
                            | Vibration
                    )
                ) {
                    return Err(format!(
                        "{}: bioma {} requiere la partícula simple {particle}",
                        jar.display(),
                        biome.name
                    )
                    .into());
                }
            }
            let mut sources = serde_json::to_vec(&biome.definition)?;
            let biome_carvers = biome
                .carvers
                .iter()
                .map(|id| {
                    if let Some((config, fingerprint)) = carvers.get(id) {
                        sources.extend_from_slice(fingerprint.as_bytes());
                        return Ok(*config);
                    }
                    builtin_carver(id).ok_or_else(|| {
                        format!(
                            "{}: bioma {} requiere el carver {id}",
                            jar.display(),
                            biome.name
                        )
                    })
                })
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let features = biome
                .features
                .into_iter()
                .map(|step| {
                    step.into_iter()
                        .map(|id| -> std::result::Result<PlacedFeature, String> {
                            if let Some((feature, fingerprint)) = features.biome_placements.get(&id)
                            {
                                sources.extend_from_slice(fingerprint.as_bytes());
                                return Ok(*feature);
                            }
                            let missing = || {
                                format!(
                                    "{}: bioma {} requiere el placed_feature {id}",
                                    jar.display(),
                                    biome.name,
                                )
                            };
                            let key = PlacedFeature::from_name(&id).ok_or_else(missing)?;
                            let placed = PLACED_FEATURES.get(&key).ok_or_else(missing)?;
                            if let Feature::Named(configured) = &placed.feature
                                && let Some(fingerprint) = features.configured.get(configured)
                            {
                                sources.extend_from_slice(fingerprint.as_bytes());
                            }
                            Ok(key)
                        })
                        .collect::<std::result::Result<Vec<_>, _>>()
                })
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let fingerprint = digest(sources.as_slice())?;
            if saved.insert(biome.name.clone(), fingerprint).is_some() {
                return Err(format!("{}: bioma {} duplicado", jar.display(), biome.name).into());
            }
            let weather = biome.weather;
            let spawn_rules = biome
                .mob_spawns
                .map(prepare_spawns)
                .transpose()
                .map_err(|error| format!("{}: bioma {}: {error}", jar.display(), biome.name))?;
            registrations.push(Registration {
                name: biome.name,
                weather: Weather::new(
                    weather.has_precipitation,
                    weather.temperature,
                    match weather.temperature_modifier {
                        Some(TemperatureModifier::Frozen) => EngineModifier::Frozen,
                        _ => EngineModifier::None,
                    },
                    weather.downfall,
                ),
                features,
                carvers: biome_carvers,
                spawn_rules,
                bed_rule: biome
                    .bed_rule
                    .as_ref()
                    .map(super::dimensions::compile_bed_rule)
                    .transpose()?,
                respawn_anchor_works: biome.respawn_anchor_works,
                boolean_attributes: biome
                    .boolean_attributes
                    .iter()
                    .map(|(key, value)| {
                        use pumpkin_data::environment_attribute::EnvironmentAttribute as Attribute;
                        let attribute = match key.as_str() {
                            "minecraft:gameplay/increased_fire_burnout" => {
                                Attribute::GameplayIncreasedFireBurnout
                            }
                            "minecraft:gameplay/snow_golem_melts" => {
                                Attribute::GameplaySnowGolemMelts
                            }
                            _ => Attribute::GameplayCanPillagerPatrolSpawn,
                        };
                        (attribute, *value)
                    })
                    .collect(),
                creature_spawn_probability: biome.creature_spawn_probability,
                celestial: pumpkin_data::biome_registry::CelestialAttributes {
                    sun_angle: biome.sun_angle,
                    moon_angle: biome.moon_angle,
                    moon_phase: biome
                        .moon_phase
                        .as_deref()
                        .map(|phase| {
                            pumpkin_data::environment_attribute::MoonPhase::from_name(phase)
                                .ok_or_else(|| format!("Fase lunar de bioma desconocida: {phase}"))
                        })
                        .transpose()?,
                },
                network_data,
            });
        }
    }
    let builtin_carvers: Vec<_> = carvers
        .iter()
        .filter_map(|(id, (config, _))| builtin_carver(id).map(|base| (base, *config)))
        .collect();
    let has_replacements = registrations
        .iter()
        .any(|biome| biome.name.starts_with("minecraft:"));
    if !registrations.is_empty() || !builtin_carvers.is_empty() {
        registrations.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        pumpkin_data::biome_registry::install_with_carver_overrides(
            registrations,
            &builtin_carvers,
        )?;
    }
    if has_replacements {
        pumpkin_world::generation::validate_feature_order()?;
    }
    if !saved.is_empty() {
        println!("Generación Fabric: {} biomas", saved.len());
    }
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::biome_registry;
    use serde_json::json;

    #[test]
    fn vanilla_replacements_keep_ids_and_use_the_new_features() {
        let registration = |name: &str, features, spawn_rules| biome_registry::Registration {
            name: name.to_owned(),
            weather: Weather::new(false, 0.125, EngineModifier::None, 0.5),
            features,
            carvers: Vec::new(),
            network_data: Vec::new().into_boxed_slice(),
            spawn_rules,
            bed_rule: None,
            respawn_anchor_works: None,
            boolean_attributes: Vec::new(),
            creature_spawn_probability: None,
            celestial: biome_registry::CelestialAttributes::default(),
        };
        let rules = prepare_spawns(
            serde_json::from_value(json!({
                "spawns_by_category": {"monster":[
                    {"type":"minecraft:phantom","weight":5,"count":1},
                    {"type":"minecraft:endermite","weight":0,"count":2},
                    {"type":"minecraft:enderman","weight":10,"count":4}
                ]},
                "spawn_costs":{"phantom":{"energy_budget":0.12,"charge":1}}
            }))
            .unwrap(),
        )
        .unwrap();
        let mut replacement = registration(
            "minecraft:end_barrens",
            vec![vec![PlacedFeature::ForestRock]],
            Some(rules),
        );
        let bed_rule = pumpkin_data::dimension::Dimension::OVERWORLD.bed_rule;
        replacement.bed_rule = Some(bed_rule);
        replacement.respawn_anchor_works = Some(false);
        replacement.celestial = biome_registry::CelestialAttributes {
            sun_angle: Some(180.0),
            moon_angle: Some(40.0),
            moon_phase: Some(pumpkin_data::environment_attribute::MoonPhase::FullMoon),
        };
        biome_registry::install(vec![
            registration("example:other", Vec::new(), None),
            replacement,
        ])
        .unwrap();
        let id = Biome::END_BARRENS.id;
        let replacement = biome_registry::by_name("minecraft:end_barrens").unwrap();
        assert_eq!(replacement.id, id);
        assert_eq!(biome_registry::bed_rule(id), Some(bed_rule));
        let celestial = biome_registry::celestial_attributes(id).unwrap();
        assert_eq!(celestial.sun_angle, Some(180.0));
        assert_eq!(celestial.moon_angle, Some(40.0));
        assert_eq!(
            celestial.moon_phase,
            Some(pumpkin_data::environment_attribute::MoonPhase::FullMoon)
        );
        assert_eq!(
            replacement.boolean_attributes,
            &[(pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayRespawnAnchorWorks, false)],
        );
        let untouched = biome_registry::by_name("example:other").unwrap();
        assert_eq!(biome_registry::bed_rule(untouched.id), None);
        assert!(biome_registry::celestial_attributes(untouched.id).is_none());
        assert_eq!(
            untouched.boolean_attributes,
            Biome::THE_VOID.boolean_attributes
        );
        assert!(std::ptr::eq(
            replacement,
            biome_registry::by_id(id).unwrap()
        ));
        assert_eq!(replacement.registry_id, Biome::END_BARRENS.registry_id);
        assert_eq!(
            biome_registry::by_name("example:other").unwrap().id as usize,
            Biome::ALL.len()
        );
        assert!(std::ptr::eq(
            biome_registry::by_id(Biome::THE_END.id).unwrap(),
            Biome::from_id(Biome::THE_END.id).unwrap()
        ));
        assert_eq!(replacement.features, &[&[PlacedFeature::ForestRock][..]]);
        let roster = biome_registry::spawn_roster(id, MobCategory::MONSTER.id).unwrap();
        assert_eq!(roster.total_weight(), 15);
        assert_eq!(
            roster.pick(4).unwrap().r#type,
            EntityType::PHANTOM.resource_name
        );
        let enderman = roster.pick(5).unwrap();
        assert_eq!(enderman.r#type, EntityType::ENDERMAN.resource_name);
        assert_eq!((enderman.min_count, enderman.max_count), (4, 4));
        assert!(roster.pick(15).is_none());
        let cost =
            biome_registry::spawn_cost(replacement, EntityType::PHANTOM.resource_name).unwrap();
        assert_eq!((cost.energy_budget, cost.charge), (0.12, 1.0));
        assert!(biome_registry::spawn_roster(Biome::THE_END.id, MobCategory::MONSTER.id).is_none());
    }
}
