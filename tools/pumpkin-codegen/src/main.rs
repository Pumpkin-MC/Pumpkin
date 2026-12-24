//! Turns the extracted vanilla data in `assets/` into Rust code, see `AGENTS.md`.

use proc_macro2::TokenStream;
use rayon::prelude::*;
use std::{path::Path, process::Command, time::Instant};

mod assets;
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

/// Builds the content of a file in [`OUT_DIR`].
pub type Generator = (fn() -> TokenStream, &'static str);

/// Output directory where all generated Rust source files are written.
pub const OUT_DIR: &str = "../../crates/pumpkin-data/src/generated";

const HEADER: &str = "/* This file is generated. Do not edit manually. */\n";

/// Runs all generators in parallel and writes their output to [`OUT_DIR`].
///
/// Arguments select outputs by name: `cargo run -- item` only regenerates `item.rs`, and `wit` the
/// data of the plugin API.
fn main() {
    std::env::set_current_dir(env!("CARGO_MANIFEST_DIR")).expect("the source directory is gone");
    download_datapack();

    let mut generators: Vec<Generator> = [
        bedrock::GENERATORS,
        block::GENERATORS,
        entity::GENERATORS,
        item::GENERATORS,
        protocol::GENERATORS,
        registry::GENERATORS,
        world::GENERATORS,
        worldgen::GENERATORS,
    ]
    .concat();

    let filters: Vec<String> = std::env::args().skip(1).collect();
    let matches =
        |filter: &str, file: &str| filter == file || Some(filter) == file.strip_suffix(".rs");
    for filter in &filters {
        assert!(
            filter == "wit" || generators.iter().any(|(_, file)| matches(filter, file)),
            "there is no output {filter}"
        );
    }
    let selected =
        |file: &str| filters.is_empty() || filters.iter().any(|filter| matches(filter, file));

    if selected("wit") {
        wit::v0_2::main();
    }
    generators.retain(|(_, file)| selected(file));
    generators.par_iter().for_each(|(build, file)| {
        let start = Instant::now();
        let code = output::format_tokens(build());
        output::write_if_changed(&Path::new(OUT_DIR).join(file), &format!("{HEADER}{code}"));
        println!("Generated {file} in {} ms", start.elapsed().as_millis());
    });
}

/// The build script of `pumpkin-data` downloads the datapack if it is missing.
fn download_datapack() {
    if assets::data_path("").is_dir() {
        return;
    }
    println!("The vanilla datapack is missing, building pumpkin-data to download it");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let status = Command::new(cargo)
        .args(["check", "-p", "pumpkin-data"])
        .status()
        .expect("failed to run cargo");
    assert!(status.success(), "failed to download the vanilla datapack");
}
