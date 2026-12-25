//! Turns the extracted vanilla data in `assets/` into Rust code, see `AGENTS.md`.

use proc_macro2::TokenStream;
use rayon::prelude::*;
use std::{error::Error, path::Path, process::Command, time::Instant};

mod assets;
mod compiler;
mod layout;
mod names;
mod output;

mod bedrock;
mod block;
mod entity;
mod item;
mod protocol;
mod registry;
mod wit;
mod world;
mod worldgen;

/// Builds the content of a file.
pub type Generator = (fn() -> TokenStream, &'static str);

const HEADER: &str = "/* This file is generated. Do not edit manually. */\n";

/// Runs all generators in parallel and writes their output.
///
/// Arguments select outputs by name: `cargo run -- item` only regenerates `item.rs`, and `wit` the
/// plugin API. The commands of the API compiler such as `api check` run on their own.
fn main() -> Result<(), Box<dyn Error>> {
    std::env::set_current_dir(env!("CARGO_MANIFEST_DIR")).expect("the source directory is gone");
    let filters: Vec<String> = std::env::args().skip(1).collect();
    if compiler::run(&filters)? {
        return Ok(());
    }
    download_datapack();

    let areas = [
        ("bedrock", bedrock::TABLES, bedrock::DATA),
        ("block", block::TABLES, block::DATA),
        ("entity", entity::TABLES, entity::DATA),
        ("item", item::TABLES, item::DATA),
        ("protocol", protocol::TABLES, protocol::DATA),
        ("registry", registry::TABLES, registry::DATA),
        ("world", world::TABLES, world::DATA),
        ("worldgen", worldgen::TABLES, worldgen::DATA),
    ];
    let mut generators = Vec::new();
    for (area, tables, data) in areas {
        let folder = Path::new("../../crates/pumpkin-data-tables/src").join(area);
        generators.extend(
            tables
                .iter()
                .map(|&(build, file)| (build, file, folder.join(file))),
        );
        let folder = Path::new("../../crates/pumpkin-data/src/generated");
        generators.extend(
            data.iter()
                .map(|&(build, file)| (build, file, folder.join(file))),
        );
    }

    let matches =
        |filter: &str, file: &str| filter == file || Some(filter) == file.strip_suffix(".rs");
    for filter in &filters {
        assert!(
            filter == "wit" || generators.iter().any(|(_, file, _)| matches(filter, file)),
            "there is no output {filter}"
        );
    }
    let selected =
        |file: &str| filters.is_empty() || filters.iter().any(|filter| matches(filter, file));

    if selected("wit") {
        pumpkin_api_compiler::versions::ensure_development()?;
        wit::current::main()?;
    }
    generators.retain(|(_, file, _)| selected(file));
    generators.par_iter().for_each(|(build, file, path)| {
        let start = Instant::now();
        let code = output::format_tokens(build());
        output::write_if_changed(path, &format!("{HEADER}{code}"));
        println!("Generated {file} in {} ms", start.elapsed().as_millis());
    });
    Ok(())
}

/// The build script of `pumpkin-data-tables` downloads the datapack if it is missing.
fn download_datapack() {
    if assets::data_path("").is_dir() {
        return;
    }
    println!("The vanilla datapack is missing, building pumpkin-data-tables to download it");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let status = Command::new(cargo)
        .args(["check", "-p", "pumpkin-data-tables"])
        .status()
        .expect("failed to run cargo");
    assert!(status.success(), "failed to download the vanilla datapack");
}
