//! Generates the `Biome` enum from the plugin API's generated biome list, whose order is the
//! network biome ID.

use std::fmt::Write as _;
use std::path::Path;

const BIOMES_WIT: &str = "../pumpkin-plugin-wit/v0.2/biomes.wit";

fn pascal_case(kebab: &str) -> String {
    kebab
        .split('-')
        .flat_map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_ascii_uppercase())
                .into_iter()
                .chain(chars)
        })
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed={BIOMES_WIT}");
    let wit = std::fs::read_to_string(BIOMES_WIT)?;
    let body = wit
        .split_once("enum biome {")
        .and_then(|(_, rest)| rest.split_once('}'))
        .ok_or("biomes.wit has no `enum biome`")?
        .0;
    let names: Vec<String> = body
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(pascal_case)
        .collect();

    let mut out = String::new();
    out.push_str(
        "/// A vanilla biome. The discriminant is its network biome ID.\n\
         #[repr(u8)]\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n\
         pub enum Biome {\n",
    );
    for (id, name) in names.iter().enumerate() {
        writeln!(out, "    {name} = {id},")?;
    }
    out.push_str("}\n\nimpl Biome {\n    /// Every vanilla biome, indexed by network ID.\n");
    writeln!(out, "    pub const ALL: [Self; {}] = [", names.len())?;
    for name in &names {
        writeln!(out, "        Self::{name},")?;
    }
    out.push_str("    ];\n}\n");

    let out_dir = std::env::var("OUT_DIR")?;
    std::fs::write(Path::new(&out_dir).join("biome.rs"), out)?;
    Ok(())
}
