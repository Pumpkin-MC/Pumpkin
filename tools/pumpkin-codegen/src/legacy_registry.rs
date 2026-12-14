use std::{collections::HashMap, fs, path::Path};

use serde_json::{Value, json};

fn read_json(path: &str) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap())
        .unwrap_or_else(|_| panic!("Failed to parse {path}"))
}

fn property_values(property: &Value) -> Vec<String> {
    match property["type"].as_str() {
        Some("boolean") => vec!["true".to_string(), "false".to_string()],
        Some("int") => {
            let min = property["min"].as_i64().unwrap();
            let max = property["max"].as_i64().unwrap();
            (min..=max).map(|value| value.to_string()).collect()
        }
        _ => property["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_string())
            .collect(),
    }
}

/// Writes `assets/legacy/<world version>.json`, the name and id layout of this version's
/// blocks, biomes and fluids, so a later version can remap `.pump` chunks saved by this one.
pub fn write() {
    let game_version = read_json("../../assets/game_version.json");
    let world_version = game_version["world_version"].as_i64().unwrap();
    let properties: HashMap<i64, Value> = read_json("../../assets/properties.json")
        .as_array()
        .unwrap()
        .iter()
        .map(|property| (property["hash_key"].as_i64().unwrap(), property.clone()))
        .collect();

    let blocks: Vec<Value> = read_json("../../assets/blocks.json")["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| {
            let name = format!("minecraft:{}", block["name"].as_str().unwrap());
            let block_properties: Vec<Value> = block["properties"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|hash| {
                    let property = &properties[&hash.as_i64().unwrap()];
                    json!([property["serialized_name"], property_values(property)])
                })
                .collect();
            if block_properties.is_empty() {
                json!(name)
            } else {
                json!([name, block_properties])
            }
        })
        .collect();

    let mut biomes: Vec<String> =
        fs::read_dir("../../assets/datapack/data/minecraft/worldgen/biome")
            .expect("Missing worldgen/biome directory")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
            .collect();
    biomes.sort();

    let mut fluids: Vec<(u64, String)> = read_json("../../assets/fluids.json")
        .as_array()
        .unwrap()
        .iter()
        .map(|fluid| {
            (
                fluid["id"].as_u64().unwrap(),
                fluid["name"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    fluids.sort();

    let content = json!({
        "name": game_version["name"],
        "blocks": blocks,
        "biomes": biomes,
        "fluids": fluids.into_iter().map(|(_, name)| name).collect::<Vec<_>>(),
    })
    .to_string();

    let path = Path::new("../../assets/legacy").join(format!("{world_version}.json"));
    if fs::read_to_string(&path).is_ok_and(|existing| existing == content) {
        return;
    }
    fs::create_dir_all(path.parent().unwrap()).expect("Failed to create assets/legacy");
    fs::write(&path, content).unwrap_or_else(|_| panic!("Failed to write {}", path.display()));
}
