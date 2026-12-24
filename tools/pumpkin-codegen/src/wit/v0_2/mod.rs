pub mod attribute;
pub mod bedrock_packet;
pub mod biome;
pub mod damage_type;
pub mod data_component;
pub mod enchantment;
pub mod entity_status;
pub mod entity_type;
//pub mod event;
pub mod game_event;
pub mod game_rules;
pub mod java_packet;
pub mod packet_mapping;
pub mod particle;
pub mod potion;
pub mod screen;
pub mod sound;
pub mod statistic;

use crate::output;
use semver::Version;
use std::{fs, path::Path};
use wit_encoder::{Interface, Package, PackageName};

pub const WIT_OUT_DIR: &str = "../../crates/pumpkin-plugin-wit/v0.2";
pub const MAPPING_OUT_DIR: &str = "../../crates/pumpkin-wasm-host/src";
pub const WORLDGEN_API_BIOMES: &str = "../../crates/pumpkin-worldgen-api/src/biome.rs";

fn package_name() -> PackageName {
    PackageName::new("pumpkin", "plugin", Some(Version::new(0, 2, 1)))
}

fn render_interface(interface: Interface) -> String {
    let mut package = Package::new(package_name());
    package.interface(interface);
    // wit-encoder does not expose stability attributes on interfaces.
    package
        .to_string()
        .replacen("\ninterface ", "\n@since(version = 0.1.0)\ninterface ", 1)
}

pub fn main() {
    fs::create_dir_all(WIT_OUT_DIR).expect("Failed to create WIT output directory");

    type BuildFn = fn() -> String;
    let build_functions: Vec<(BuildFn, &str)> = vec![
        (particle::build, "particles.wit"),
        (sound::build, "sounds.wit"),
        (entity_type::build, "entity-types.wit"),
        (java_packet::build, "java-packets.wit"),
        (bedrock_packet::build, "bedrock-packets.wit"),
        //(event::build, "event_new.wit"),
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
        let wit_code = build_fn();
        output::write_if_changed(&Path::new(WIT_OUT_DIR).join(file), &wit_code);
    }

    println!("Generating Java and Bedrock packet mapping");
    let mut mapping = packet_mapping::build_java_mapping();
    mapping.push_str(&packet_mapping::build_bedrock_mapping());

    output::write_if_changed(
        &Path::new(MAPPING_OUT_DIR).join("generated_packets.rs"),
        &output::rustfmt(&mapping),
    );

    println!("Generating worldgen SDK biomes");
    output::write_if_changed(Path::new(WORLDGEN_API_BIOMES), &biome::build_worldgen_api());
}
