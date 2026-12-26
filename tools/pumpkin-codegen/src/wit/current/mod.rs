pub mod attribute;
pub mod biome;
pub mod damage_type;
pub mod data_component;
pub mod enchantment;
pub mod entity_status;
pub mod entity_type;
pub mod game_event;
pub mod game_rules;
mod packet_mapping;
mod packets;
pub mod particle;
pub mod potion;
pub mod screen;
pub mod sound;
pub mod statistic;

use pumpkin_api_compiler::CURRENT;
use semver::Version;
use std::{collections::BTreeMap, fs, path::Path};
use wit_encoder::{Interface, Package, PackageName};

pub const MAPPING_OUT_DIR: &str = "../../crates/pumpkin-wasm-host/src";
pub const WORLDGEN_API_BIOMES: &str = "../../crates/pumpkin-worldgen-api/src/biome.rs";

fn package_name() -> PackageName {
    let version = CURRENT
        .package_version()
        .expect("active plugin package version")
        .parse::<Version>()
        .expect("valid semver plugin package version");
    PackageName::new("pumpkin", "plugin", Some(version))
}

fn render_interface(interface: Interface) -> String {
    let mut package = Package::new(package_name());
    package.interface(interface);
    // wit-encoder does not expose stability attributes on interfaces.
    package
        .to_string()
        .replacen("\ninterface ", "\n@since(version = 0.1.0)\ninterface ", 1)
}

pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    // An incomplete local datapack would renumber both public biome enums.
    let mappings: BTreeMap<String, serde_json::Value> =
        serde_json::from_slice(&fs::read("../../assets/bedrock/biomes.json")?)?;
    let biomes = Path::new("../../assets/datapack/data/minecraft/worldgen/biome");
    for name in mappings
        .keys()
        .filter_map(|key| key.strip_prefix("minecraft:"))
    {
        if !biomes.join(format!("{name}.json")).is_file() {
            return Err(format!("Incomplete vanilla datapack: missing biome {name}").into());
        }
    }
    let mut generated = BTreeMap::<std::path::PathBuf, String>::new();

    type BuildFn = fn() -> String;
    let build_functions: Vec<(BuildFn, &str)> = vec![
        (particle::build, "particles.wit"),
        (sound::build, "sounds.wit"),
        (entity_type::build, "entity-types.wit"),
        (data_component::build, "data-components.wit"),
        (enchantment::build, "enchantments.wit"),
        (biome::build, "biomes.wit"),
        (attribute::build, "attributes.wit"),
        (damage_type::build, "damage-types.wit"),
        (screen::build, "screens.wit"),
        (statistic::build, "statistics.wit"),
        (game_rules::build, "game-rules.wit"),
        (game_event::build, "game-events.wit"),
        (potion::build, "potions.wit"),
        (entity_status::build, "entity-statuses.wit"),
    ];

    for (build_fn, file) in build_functions {
        println!("Generating WIT for {}", file);
        generated.insert(file.into(), build_fn());
    }

    println!("Generating Java and Bedrock packet mapping");
    let java = packets::Packets::java();
    let bedrock = packets::Packets::bedrock();
    generated.insert("java-packets.wit".into(), java.render("java-packets"));
    generated.insert(
        "bedrock-packets.wit".into(),
        bedrock.render("bedrock-packets"),
    );
    let mapping = packet_mapping::build_java_mapping(&java)
        + &packet_mapping::build_bedrock_mapping(&bedrock);
    let mapping =
        crate::format_code(&mapping).map_err(|_| "rustfmt failed for generated packet mapping")?;
    let worldgen = biome::build_worldgen_api();
    syn::parse_file(&mapping)?;
    syn::parse_file(&worldgen)?;

    // Keep published packet docs intact for changes to protocol comments alone.
    let wit = CURRENT.wit_dir();
    for file in ["java-packets.wit", "bedrock-packets.wit"] {
        let key = Path::new(file);
        if let Ok(existing) = fs::read_to_string(wit.join(key))
            && without_docs(&existing).eq(without_docs(&generated[key]))
        {
            generated.insert(key.to_owned(), existing);
        }
    }
    let outputs = BTreeMap::from([
        (
            Path::new(MAPPING_OUT_DIR).join("generated_packets.rs"),
            mapping,
        ),
        (WORLDGEN_API_BIOMES.into(), worldgen),
    ]);
    CURRENT.sync_package(false, generated, outputs)
}

fn without_docs(wit: &str) -> impl Iterator<Item = &str> {
    wit.lines()
        .filter(|line| !line.trim_start().starts_with("///"))
}

#[test]
fn packet_contract_matches_published_bindings() {
    let java = packets::Packets::java();
    let bedrock = packets::Packets::bedrock();
    for (packets, name) in [(&java, "java-packets"), (&bedrock, "bedrock-packets")] {
        let published = fs::read_to_string(CURRENT.wit_dir().join(format!("{name}.wit"))).unwrap();
        assert_eq!(
            without_docs(&packets.render(name)).collect::<Vec<_>>(),
            without_docs(&published).collect::<Vec<_>>()
        );
    }
    let generated = packet_mapping::build_java_mapping(&java)
        + &packet_mapping::build_bedrock_mapping(&bedrock);
    let host = fs::read_to_string(Path::new(MAPPING_OUT_DIR).join("generated_packets.rs")).unwrap();
    assert_eq!(
        crate::format_code(&generated).unwrap(),
        crate::format_code(&host).unwrap()
    );
}
