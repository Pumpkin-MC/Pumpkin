//! The plugin API and the host code that converts its packets.
//! There is only version 0.2, so this has no folder per version.

mod biome;
mod enchantment;
mod name_mapping;
mod names;
mod packet_mapping;
mod packets;
mod protocol;
mod types;

use std::path::Path;

use semver::Version;
use wit_encoder::{Interface, Package, PackageName};

use crate::output;

const WIT_OUT_DIR: &str = "../../crates/pumpkin-plugin-wit/v0.2";
const MAPPING: &str = "../../crates/pumpkin-wasm-host/src/generated/packets.rs";
const NAME_MAPPING: &str = "../../crates/pumpkin-wasm-host/src/generated/names.rs";
const WORLDGEN_API_BIOMES: &str = "../../crates/pumpkin-worldgen-api/src/biome.rs";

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

pub fn build() {
    let java = protocol::JAVA.read();
    let bedrock = protocol::BEDROCK.read();

    let mut files = names::build();
    files.push(("enchantments", enchantment::build()));
    files.push(("java-packets", packets::build(&java)));
    files.push(("bedrock-packets", packets::build(&bedrock)));
    for (name, wit) in files {
        output::write_if_changed(&Path::new(WIT_OUT_DIR).join(format!("{name}.wit")), &wit);
    }

    output::write_if_changed(Path::new(MAPPING), &packet_mapping::build(&java, &bedrock));
    output::write_if_changed(Path::new(NAME_MAPPING), &name_mapping::build());
    output::write_if_changed(Path::new(WORLDGEN_API_BIOMES), &biome::build_worldgen_api());
    println!("Generated the plugin API");
}
