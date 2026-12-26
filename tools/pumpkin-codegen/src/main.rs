#![allow(dead_code, unused)]
#![allow(
    clippy::all,
    clippy::pedantic,
    clippy::nursery,
    clippy::cargo,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::empty_structs_with_brackets,
    clippy::semicolon_outside_block,
    clippy::unreachable,
    clippy::undocumented_unsafe_blocks,
    clippy::needless_return,
    clippy::collapsible_if
)]

use heck::ToPascalCase;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use rayon::prelude::*;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

#[path = "../../../crates/pumpkin-data/build/vanilla_cache.rs"]
mod vanilla_cache;

mod advancement;
mod attributes;
mod banner_pattern;
mod bedrock_biome;
mod bedrock_creative;
mod bedrock_jigsaw;
mod bedrock_recipe;
mod bedrock_voxel_shape;
mod biome;
mod bitsets;
mod block;
mod block_transformer;
mod carver;
mod cat_variant;
mod chat_type;
mod chunk_status;
mod chunk_view_lut;
mod command_registry;
mod configured_feature;
mod context_provider;
mod damage_type;
pub mod data_component;
mod decorated_pot_pattern;
mod dimension;
mod dispense_behavior;
mod dye_color;
mod effect;
mod enchantment_provider;
mod enchantments;
mod entity_pose;
mod entity_status;
mod entity_type;
mod entity_variant;
mod environment_attribute;
mod flower_pot_transformations;
mod fluid;
mod frog_variant;
mod game_event;
mod game_rules;
mod game_version;
mod infested_blocks;
mod instrument;
mod item;
mod jukebox_song;
pub mod loot_table;
mod map_color;
mod map_decoration;
mod material_rule;
mod message_type;
mod meta_data_type;
mod mob_variant;
mod noise_parameter;
mod noise_router;
mod noise_settings;
mod packet;
mod painting_variant;
mod particle;
mod placed_feature;
mod poi_type;
mod potion;
mod potion_brewing;
mod processor_list;
mod recipes;
mod registry;
mod scoreboard_slot;
mod screen;
mod slot_ranges;
mod sound;
mod sound_category;
mod spawn_egg;
mod statistic;
mod structure_metadata;
mod structure_template;
mod structures;
mod sulfur_cube_archetype;
mod suspicious_effects;
mod tag;
mod template_pool;
mod test_instance;
mod tracked_data;
mod translations;
mod trial_spawner;
mod trim_material;
mod trim_pattern;
mod version;
mod villager;
mod wit;
mod wolf_variant;
mod world_event;

/// Output directory where all generated Rust source files are written.
pub const OUT_DIR: &str = "../../crates/pumpkin-data/src/generated";

/// Finds assets beside the executable, falling back to the source checkout.
fn asset_path(path: &str) -> std::path::PathBuf {
    let assets = std::env::current_exe()
        .expect("Failed to locate codegen executable")
        .with_file_name("assets");
    let assets = if assets.is_dir() {
        assets
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets")
    };
    assets.join(path)
}

type BuilderFn = fn() -> TokenStream;

/// Entry point for the code generator. Runs all registered builder functions in parallel
/// and writes their output to [`OUT_DIR`].
pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::env::set_current_dir(manifest_dir).expect("Failed to set current dir to manifest dir");

    let filters: Vec<String> = std::env::args().skip(1).collect();
    if let Some(mode) = filters
        .iter()
        .find(|f| matches!(f.as_str(), "event-coverage" | "event-coverage-check"))
    {
        if filters.len() != 1 {
            return Err("event coverage must run on its own".into());
        }
        let check = mode == "event-coverage-check";
        let report = pumpkin_api_compiler::coverage::report(check)?;
        if !check {
            writeln!(std::io::stdout().lock(), "{report}")?;
        }
        return Ok(());
    }
    if filters.first().is_some_and(|f| f == "api") {
        return pumpkin_api_compiler::versions::run(&filters[1..]);
    }
    let contract = &pumpkin_api_compiler::CURRENT;
    let resolved_ir = format!("event-ir-v{}", contract.version);
    if let Some(mode) = filters.iter().find(|f| {
        matches!(
            f.as_str(),
            "event-ir" | "event-wit" | "event-wit-check" | "event-wit-sync"
        ) || f.starts_with("event-ir-v")
    }) {
        if filters.len() != 1 {
            return Err(format!("{mode} cannot be combined with other outputs").into());
        }
        if mode.starts_with("event-ir-v") && mode != &resolved_ir {
            return Err(format!("unsupported event contract {mode}, use {resolved_ir}").into());
        }
        if matches!(mode.as_str(), "event-wit-check" | "event-wit-sync") {
            return contract.sync_events(mode == "event-wit-check");
        }
        let events = pumpkin_api_compiler::events::collect()?;
        let mut out = std::io::stdout().lock();
        if mode == "event-wit" {
            out.write_all(contract.render(&events)?.as_bytes())?;
            return Ok(());
        }
        if mode == &resolved_ir {
            serde_json::to_writer_pretty(&mut out, &contract.resolve(&events)?)?;
        } else {
            serde_json::to_writer_pretty(&mut out, &events)?;
        }
        writeln!(out)?;
        return Ok(());
    }

    let datapack_dir = std::path::Path::new("../../assets/datapack");
    let lock_cache = || {
        fs::create_dir_all(datapack_dir).expect("Failed to create datapack cache directory");
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(datapack_dir.join(".pumpkin-vanilla-cache.lock"))
            .expect("Failed to open datapack cache lock");
        lock.lock().expect("Failed to lock datapack cache");
        lock
    };
    let mut cache_lock = lock_cache();
    if !vanilla_cache::is_valid(datapack_dir) {
        // The build script takes the same lock while refreshing the cache.
        drop(cache_lock);
        println!(
            "Vanilla datapack cache invalid. Triggering pumpkin-data to verify and refresh it..."
        );
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let cleaned = Command::new(&cargo)
            .args(["clean", "-p", "pumpkin-data"])
            .status()
            .expect("Failed to invalidate pumpkin-data build artifacts");
        assert!(
            cleaned.success(),
            "Failed to invalidate pumpkin-data build artifacts"
        );
        let status = Command::new(cargo)
            .args(["check", "-p", "pumpkin-data"])
            .status()
            .expect("Failed to run cargo check -p pumpkin-data");
        assert!(
            status.success(),
            "Failed to download and extract vanilla datapack"
        );
        cache_lock = lock_cache();
        assert!(
            vanilla_cache::is_valid(datapack_dir),
            "Vanilla datapack cache is invalid"
        );
    }
    let _cache_lock = cache_lock;

    fs::create_dir_all(OUT_DIR).expect("Failed to create output directory");

    let mut build_functions: Vec<(BuilderFn, &str)> = vec![
        (advancement::build, "advancement.rs"),
        (bedrock_biome::build, "bedrock_biome.rs"),
        (bedrock_creative::build, "bedrock_creative.rs"),
        (bedrock_jigsaw::build, "bedrock_jigsaw.rs"),
        (bedrock_recipe::build, "bedrock_recipe.rs"),
        (bedrock_voxel_shape::build, "bedrock_voxel_shape.rs"),
        (packet::build, "packet.rs"),
        (screen::build, "screen.rs"),
        (slot_ranges::build, "slot_ranges.rs"),
        (particle::build, "particle.rs"),
        (sound::build, "sound.rs"),
        (meta_data_type::build, "meta_data_type.rs"),
        (tracked_data::build, "tracked_data.rs"),
        (chunk_status::build, "chunk_status.rs"),
        (chunk_view_lut::build, "chunk_view_lut.rs"),
        (game_event::build, "game_event.rs"),
        (game_version::build, "game_version.rs"),
        (game_rules::build, "game_rules.rs"),
        (registry::build, "registry.rs"),
        (dimension::build, "dimension.rs"),
        (translations::build, "translation.rs"),
        (jukebox_song::build, "jukebox_song.rs"),
        (sound_category::build, "sound_category.rs"),
        (entity_pose::build, "entity_pose.rs"),
        (scoreboard_slot::build, "scoreboard_slot.rs"),
        (world_event::build, "world_event.rs"),
        (command_registry::build, "command_registry.rs"),
        (entity_type::build, "entity_type.rs"),
        (statistic::build, "statistic.rs"),
        (noise_parameter::build, "noise_parameter.rs"),
        (biome::build, "biome.rs"),
        (damage_type::build, "damage_type.rs"),
        (message_type::build, "message_type.rs"),
        (spawn_egg::build, "spawn_egg.rs"),
        (block::build, "block.rs"),
        (infested_blocks::build, "infested_blocks.rs"),
        (item::build, "item.rs"),
        (structures::build, "structures.rs"),
        (template_pool::build, "template_pool.rs"),
        (processor_list::build, "processor_list.rs"),
        (structure_metadata::build, "structure_metadata.rs"),
        (structure_template::build, "structure_template.rs"),
        (test_instance::build, "test_instance.rs"),
        (test_instance::build_environment, "test_environment.rs"),
        (test_instance::build_function, "test_function.rs"),
        (painting_variant::build, "painting_variant.rs"),
        (poi_type::build, "poi_type.rs"),
        (context_provider::build, "context_provider.rs"),
        (material_rule::build, "material_rule.rs"),
        (noise_settings::build, "noise_settings.rs"),
        (fluid::build, "fluid.rs"),
        (entity_status::build, "entity_status.rs"),
        (tag::build, "tag.rs"),
        (noise_router::build, "noise_router.rs"),
        (villager::build, "villager.rs"),
        (
            flower_pot_transformations::build,
            "flower_pot_transformations.rs",
        ),
        (suspicious_effects::build, "suspicious_effects.rs"),
        (recipes::build, "recipes.rs"),
        (enchantments::build, "enchantment.rs"),
        (data_component::build, "data_component.rs"),
        (attributes::build, "attributes.rs"),
        (environment_attribute::build, "environment_attribute.rs"),
        (effect::build, "effect.rs"),
        (potion::build, "potion.rs"),
        (potion_brewing::build, "potion_brewing.rs"),
        (placed_feature::build_enum, "placed_feature.rs"),
        (placed_feature::build, "placed_features_generated.rs"),
        (configured_feature::build_enum, "configured_feature.rs"),
        (
            configured_feature::build,
            "configured_features_generated.rs",
        ),
        (carver::build, "carver.rs"),
        (loot_table::build, "loot_table.rs"),
        (map_color::build, "map_color.rs"),
        (map_decoration::build, "map_decoration.rs"),
        (dye_color::build, "dye_color.rs"),
        (entity_variant::build, "entity_variant.rs"),
        (block_transformer::build, "block_transformer.rs"),
        (dispense_behavior::build, "dispense_behavior.rs"),
        (trial_spawner::build, "trial_spawner.rs"),
        (banner_pattern::build, "banner_pattern.rs"),
        (cat_variant::build, "cat_variant.rs"),
        (chat_type::build, "chat_type.rs"),
        (decorated_pot_pattern::build, "decorated_pot_pattern.rs"),
        (frog_variant::build, "frog_variant.rs"),
        (sulfur_cube_archetype::build, "sulfur_cube_archetype.rs"),
        (instrument::build, "instrument.rs"),
        (trim_material::build, "trim_material.rs"),
        (trim_pattern::build, "trim_pattern.rs"),
        (wolf_variant::build, "wolf_variant.rs"),
        (enchantment_provider::build, "enchantment_provider.rs"),
        (mob_variant::build_cow, "cow_variant.rs"),
        (mob_variant::build_cow_sound, "cow_sound_variant.rs"),
        (mob_variant::build_pig, "pig_variant.rs"),
        (mob_variant::build_pig_sound, "pig_sound_variant.rs"),
        (mob_variant::build_chicken, "chicken_variant.rs"),
        (mob_variant::build_chicken_sound, "chicken_sound_variant.rs"),
        (mob_variant::build_cat_sound, "cat_sound_variant.rs"),
        (mob_variant::build_wolf_sound, "wolf_sound_variant.rs"),
        (
            mob_variant::build_zombie_nautilus,
            "zombie_nautilus_variant.rs",
        ),
    ];

    if filters.is_empty() {
        assert_all_files_have_generators(&build_functions);
    }

    // If any arguments are given, treat them as file-stem filters.
    // e.g. `cargo run -- chest_loot` only regenerates chest_loot.rs.
    if filters.is_empty() || filters.iter().any(|f| f == "wit") {
        pumpkin_api_compiler::versions::ensure_development()?;
        wit::current::main()?;
        if !filters.is_empty() {
            return Ok(());
        }
    }
    let build_functions: Vec<_> = if filters.is_empty() {
        build_functions
    } else {
        build_functions
            .into_iter()
            .filter(|(_, file)| {
                let stem = file.trim_end_matches(".rs");
                filters.iter().any(|f| f == stem || f == *file)
            })
            .collect()
    };

    build_functions.par_iter().for_each(|(build_fn, file)| {
        println!("Parsing {}", file);

        let raw_code = build_fn().to_string();

        let header = "/* This file is generated. Do not edit manually. */\n";

        let formatted = format_code(&raw_code)
            .unwrap_or_else(|error| panic!("Failed to format {file}: {error}"));

        write_generated_file(&format!("{header}{formatted}"), file);
    });
    println!("Done");
    Ok(())
}

/// Panics if [`OUT_DIR`] contains a Rust file that no generator writes.
fn assert_all_files_have_generators(build_functions: &[(BuilderFn, &str)]) {
    let mut orphans: Vec<String> = fs::read_dir(OUT_DIR)
        .expect("Failed to read output directory")
        .map(|entry| {
            let entry = entry.expect("Failed to read output directory");
            entry.file_name().to_string_lossy().into_owned()
        })
        .filter(|name| {
            name.ends_with(".rs") && !build_functions.iter().any(|(_, file)| file == name)
        })
        .collect();
    orphans.sort();
    assert!(
        orphans.is_empty(),
        "No generator is registered in main.rs for these files in {OUT_DIR}: {}",
        orphans.join(", ")
    );
}

/// Converts a slice of strings into a `TokenStream` of PascalCase enum variants.
///
/// # Arguments
/// - `array` – Slice of raw name strings to convert into variant identifiers.
#[must_use]
pub fn array_to_tokenstream(array: &[String]) -> TokenStream {
    let variants = array.iter().map(|item| {
        let name = format_ident!("{}", item.to_pascal_case());
        quote! { #name, }
    });

    quote! {
        #(#variants)*
    }
}

/// Writes generated source code to a file in [`OUT_DIR`], skipping the write if the
/// content is unchanged.
///
/// # Arguments
/// - `new_code` – The formatted source code string to write.
/// - `out_file` – The filename (relative to [`OUT_DIR`]) to write into.
pub fn write_generated_file(new_code: &str, out_file: &str) {
    let path = Path::new(OUT_DIR).join(out_file);

    if path.exists()
        && let Ok(existing_code) = fs::read_to_string(&path)
        && existing_code == new_code
    {
        return;
    }

    fs::write(&path, new_code)
        .unwrap_or_else(|_| panic!("Failed to write to file: {}", path.display()));
}

/// Formats a Rust source string by piping it through `rustfmt`.
///
/// # Arguments
/// - `unformatted_code` – Raw Rust source code to format.
///
/// # Returns
/// The formatted source string, or a message with the stderr of `rustfmt` if it is not
/// available or formatting fails.
pub fn format_code(unformatted_code: &str) -> Result<String, String> {
    let mut child = Command::new("rustfmt")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not run rustfmt: {error}"))?;

    // Write the code to rustfmt's stdin. If rustfmt exits early this fails too, but its own
    // error below says more.
    let written = child.stdin.take().map_or(Ok(()), |mut stdin| {
        stdin.write_all(unformatted_code.as_bytes())
    });

    let output = child
        .wait_with_output()
        .map_err(|error| format!("could not read from rustfmt: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "rustfmt failed with {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    written.map_err(|error| format!("could not write to rustfmt: {error}"))?;
    String::from_utf8(output.stdout).map_err(|error| error.to_string())
}
