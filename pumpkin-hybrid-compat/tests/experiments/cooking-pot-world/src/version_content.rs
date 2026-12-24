//! World generation of an instance that is an older Minecraft: the engine generates 26.3's
//! world, so what the older version lacks is left out, and its biomes get back the features
//! and the spawns of its official server.

use std::{
    collections::{BTreeMap, HashSet},
    sync::OnceLock,
};

use pumpkin_data::{
    Block, BlockStateId,
    biome_registry::{SpawnRules, VERSION_BIOMES, VersionBiome},
    chunk::Biome,
    item::Item,
    item_stack::{ItemStack, STACK_CREATED_HOOK},
    placed_feature::PlacedFeature,
};
use pumpkin_hybrid_compat::{Result, fabric_sync::vanilla_1_21_1, worldgen::MobSpawns};
use pumpkin_world::generation::version_content::{ABSENT, Absent};
use serde_json::{Value, json};

/// Newer biomes with the one that had their climate (`OverworldBiomeBuilder`); the sulfur
/// caves' climate was no biome's.
const NEWER_BIOMES: [(&Biome, Option<&Biome>); 3] = [
    (&Biome::PALE_GARDEN, Some(&Biome::DARK_FOREST)),
    (&Biome::DAPPLED_FOREST, Some(&Biome::PLAINS)),
    (&Biome::SULFUR_CAVES, None),
];

/// Structure sets the older version has not.
pub(super) const NEWER_STRUCTURE_SETS: [&str; 1] = ["abandoned_camp"];

/// The engine's name of an older placed feature.
fn placed_feature(id: &str) -> Option<PlacedFeature> {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    // The newer trees only add leaf litter, which generation leaves out.
    let name = if name == "trees_birch_and_oak" { "trees_birch_and_oak_leaf_litter" } else { name };
    // shortcut: the seagrass of underwater caves (`seagrass_simple`) needs a carving mask the
    // engine no longer has; it stays out.
    PlacedFeature::from_name(name).or_else(|| PlacedFeature::from_name(id))
}

/// 1.21.1's spawns as the newer format has them.
fn spawns(biome: &Value) -> Result<MobSpawns> {
    let mut categories = biome["spawners"].clone();
    for mob in categories.as_object_mut().into_iter().flat_map(|all| all.values_mut()) {
        for mob in mob.as_array_mut().into_iter().flatten() {
            *mob = json!({
                "type": mob["type"],
                "weight": mob["weight"],
                "count": {
                    "type": "minecraft:uniform",
                    "min_inclusive": mob["minCount"],
                    "max_inclusive": mob["maxCount"],
                },
            });
        }
    }
    Ok(serde_json::from_value(json!({
        "spawns_by_category": categories,
        "spawn_costs": biome["spawn_costs"],
    }))?)
}

fn version_biome(definition: &Value) -> Result<VersionBiome> {
    let steps: Vec<Vec<String>> = serde_json::from_value(definition["features"].clone())?;
    let steps = steps.iter().map(|step| {
        let step: Vec<_> = step.iter().filter_map(|id| placed_feature(id)).collect();
        &*step.leak()
    });
    Ok(VersionBiome {
        features: steps.collect::<Vec<_>>().leak(),
        spawns: super::biomes::prepare_spawns(spawns(definition)?)?,
    })
}

/// The entries 1.21.1's `registry` has, by the engine's names.
fn known(registry: &str) -> Result<HashSet<&'static str>> {
    let vanilla = vanilla_1_21_1();
    let entries = vanilla.iter().find(|(name, _)| *name == registry);
    Ok(entries
        .ok_or_else(|| format!("falta la lista de {registry} de 1.21.1"))?
        .1
        .iter()
        .map(|name| match *name {
            "minecraft:chain" => "iron_chain",
            name => name.strip_prefix("minecraft:").unwrap_or(name),
        })
        .collect())
}

/// By block state id, the vanilla blocks 1.21.1 has not.
fn absent_states() -> Result<Box<[bool]>> {
    let known = known("minecraft:block")?;
    let states = (0..Block::vanilla_state_count()).map(|raw| {
        BlockStateId::new(raw)
            .is_some_and(|state| !known.contains(Block::from_state_id(state).name))
    });
    Ok(states.collect())
}

/// By item id, what a stack of a vanilla item 1.21.1 has not becomes there: loot, recipes,
/// trades and mobs' equipment all make their stacks with it.
fn item_substitutes() -> Result<Box<[Option<&'static Item>]>> {
    let known = known("minecraft:item")?;
    let items = (0..Item::vanilla_count()).map(|id| {
        let item = Item::from_id(id)?;
        match item.registry_key {
            "blue_egg" | "brown_egg" => Some(&Item::EGG),
            // shortcut: 26.3 has an item per kind of explorer map, which 1.21.1 fills when the
            // loot is made; they stay until that is done here.
            name if known.contains(name) || name.ends_with("_map") => None,
            _ => Some(&Item::AIR),
        }
    });
    Ok(items.collect())
}

static CLIMATES: OnceLock<BTreeMap<u8, (f32, f32)>> = OnceLock::new();

/// A biome's temperature and downfall in the instance's version.
pub(super) fn climate(biome: u8) -> Option<(f32, f32)> {
    CLIMATES.get()?.get(&biome).copied()
}

/// Installs the content of the version whose official biomes these are; none for 26.3.
// shortcut: 1.21.1 only, like the launcher's `minecraft_library`.
pub(super) fn install(biomes: &[(String, Value)]) -> Result<()> {
    if biomes.is_empty() {
        return Ok(());
    }
    let mut version = BTreeMap::new();
    let mut climates = BTreeMap::new();
    for (id, definition) in biomes {
        let name = id.strip_prefix("minecraft:").unwrap_or(id);
        let biome = Biome::from_name(name).ok_or_else(|| format!("bioma {id} desconocido"))?;
        let content = version_biome(definition).map_err(|error| format!("bioma {id}: {error}"))?;
        version.insert(biome.id, content);
        let number = |field: &str| definition[field].as_f64().unwrap_or_default() as f32;
        climates.insert(biome.id, (number("temperature"), number("downfall")));
    }
    let _ = CLIMATES.set(climates);
    // They still count for the order of the features, where the older biomes' must fit.
    for (biome, _) in NEWER_BIOMES {
        version.insert(biome.id, VersionBiome { features: &[], spawns: SpawnRules::default() });
    }
    let absent = Absent {
        states: absent_states()?,
        biomes: NEWER_BIOMES.map(|(biome, older)| (biome.id, older)).to_vec(),
    };
    println!(
        "Mundo de la versión: {} biomas, {} estados de bloque ausentes",
        version.len(),
        absent.states.iter().filter(|absent| **absent).count()
    );
    let substitutes = item_substitutes()?;
    // shortcut: a mod whose mixin changes `ItemStack.<init>` needs this hook too, and stops the
    // start; join both when a 1.21.1 mod does.
    let hook = move |stack: &mut ItemStack| {
        if let Some(Some(item)) = substitutes.get(usize::from(stack.item.id)) {
            stack.item = item;
            stack.patch.clear();
            if item.id == Item::AIR.id {
                stack.item_count = 0;
            }
        }
    };
    if STACK_CREATED_HOOK.set(Box::new(hook)).is_err() || VERSION_BIOMES.set(version).is_err() || ABSENT.set(absent).is_err() {
        return Err("el mundo de la versión ya estaba instalado".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::entity::MobCategory;

    #[test]
    fn reads_an_official_biome_of_1_21_1() {
        let biome = version_biome(&json!({
            "features": [[], ["minecraft:trees_birch_and_oak", "minecraft:seagrass_simple", "minecraft:patch_sugar_cane"]],
            "spawners": {
                "creature": [],
                "monster": [{"type": "minecraft:skeleton", "maxCount": 5, "minCount": 4, "weight": 20}],
            },
            "spawn_costs": {"minecraft:skeleton": {"charge": 0.7, "energy_budget": 0.15}},
        }))
        .unwrap();
        assert!(biome.features[0].is_empty());
        assert_eq!(biome.features[1].len(), 2);
        let monsters = biome.spawns.categories[MobCategory::MONSTER.id].as_ref().unwrap();
        let skeleton = monsters.pick(19).unwrap();
        assert_eq!((skeleton.min_count, skeleton.max_count, monsters.total_weight()), (4, 5, 20));
        assert_eq!(biome.spawns.categories[MobCategory::CREATURE.id].as_ref().unwrap().total_weight(), 0);
        assert!(biome.spawns.costs.contains_key("skeleton"));
    }

    #[test]
    fn leaves_out_only_what_1_21_1_lacks() {
        let absent = absent_states().unwrap();
        let is_absent = |block: &Block| absent[block.default_state.id.as_u32() as usize];
        assert!(is_absent(&Block::LEAF_LITTER) && is_absent(&Block::FIREFLY_BUSH));
        let items = item_substitutes().unwrap();
        let becomes = |item: &Item| items[usize::from(item.id)].map(|item| item.registry_key);
        assert_eq!(becomes(&Item::IRON_SPEAR), Some("air"));
        assert_eq!(becomes(&Item::BLUE_EGG), Some("egg"));
        assert_eq!(becomes(&Item::IRON_CHAIN), None);
        assert_eq!(becomes(&Item::DIAMOND), None);
        assert!(!is_absent(&Block::IRON_CHAIN) && !is_absent(&Block::SHORT_GRASS) && !is_absent(&Block::AIR));
    }
}
