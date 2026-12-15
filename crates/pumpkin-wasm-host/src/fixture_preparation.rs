use pumpkin_config::{TelemetryConfig, chunk::ChunkConfig};
use pumpkin_core::{data::VanillaData, server::Server};
use pumpkin_util::{math::vector2::Vector2, world_seed::Seed};
use pumpkin_world::chunk::io::{FileIO, LoadedData, file_manager::ChunkFileManager};
use pumpkin_world::level::ChunkSaver;
use pumpkin_world::world_info::{
    Generator, GeneratorSettings, LevelData, WorldInfoWriter, anvil::AnvilLevelInfo,
};
use std::{fs, fs::OpenOptions, path::Path, process::Command};

#[path = "../tests/plugin_api/support/engine.rs"]
mod engine;
#[path = "../tests/plugin_api/support/environment.rs"]
mod environment;

/// Build the components and world snapshot used by plugin API tests.
pub async fn prepare(output: &Path, build: &Path) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(output)?;
    // Do not overwrite files that another test process may have mapped.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output.join("preparation.lock"))?;
    build_guests(output, build)?;
    progress("Precompiling components...");
    let engine = engine::controlled_engine();
    let controlled =
        wasmtime::component::Component::from_file(&engine, output.join("controlled-host.wasm"))?;
    fs::write(
        output.join("controlled-host.cwasm"),
        controlled.serialize()?,
    )?;
    crate::runtime::prepare_fixture_component(&output.join("production-host.wasm"))?;
    progress("Preparing world snapshot...");
    prepare_world(&output.join("world")).await
}

fn build_guests(output: &Path, build: &Path) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(build)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(build.join("build.lock"))?;
    lock.lock()?;
    for variant in ["controlled-host", "production-host"] {
        progress(&format!("Building {variant} fixture..."));
        let status = Command::new(env!("CARGO"))
            .args([
                "build",
                "--locked",
                "-p",
                "pumpkin-plugin-api-fixture",
                "--no-default-features",
                "--features",
                variant,
                "--lib",
                "--target",
                "wasm32-wasip3",
                "--config",
                "profile.dev.opt-level=1",
                "--target-dir",
            ])
            .arg(build)
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .status()?;
        if !status.success() {
            return Err(format!("building {variant} failed; install wasm32-wasip3 with rustup target add wasm32-wasip3").into());
        }
        fs::copy(
            build.join("wasm32-wasip3/debug/pumpkin_plugin_api_fixture.wasm"),
            output.join(format!("{variant}.wasm")),
        )?;
    }
    drop(lock);

    Ok(())
}

async fn prepare_world(world_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(world_path)?;
    let mut data = LevelData::default(Seed(0));
    let overworld = data
        .world_gen_settings
        .dimensions
        .get_mut("minecraft:overworld")
        .ok_or("missing fixture overworld definition")?;
    overworld.generator = Generator {
        generator_type: "minecraft:flat".into(),
        settings: Some(GeneratorSettings::Reference("minecraft:the_void".into())),
        biome_source: None,
    };
    // Use a saved spawn so startup does not search for terrain.
    AnvilLevelInfo.write_world_info(&data, world_path)?;
    let server = Server::new(
        environment::basic(world_path),
        environment::advanced(),
        TelemetryConfig::default(),
        VanillaData::default(),
        Vec::new(),
    )
    .await?;
    let world = server.worlds.load()[0].clone();
    let positions: Vec<_> = (-1..=1)
        .flat_map(|x| (-1..=1).map(move |z| Vector2::new(x, z)))
        .collect();
    let mut chunks = Vec::with_capacity(positions.len());
    for &position in &positions {
        let chunk = world.level.get_or_fetch_chunk(position, Clone::clone).await;
        chunks.push((position, chunk));
    }
    let folder = &world.level.level_folder;
    let saved = world.level.chunk_saver.save_chunks(folder, chunks).await;
    server.shutdown().await;
    saved?;

    // A fresh reader cannot see pending writes in the server's region cache.
    let reader = match &server.advanced_config.world.chunk {
        ChunkConfig::Pump => ChunkSaver::Pump(ChunkFileManager::new(())),
        ChunkConfig::Linear => ChunkSaver::Linear(ChunkFileManager::new(())),
        ChunkConfig::Anvil(config) => ChunkSaver::Anvil(ChunkFileManager::new(config.clone())),
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(positions.len());
    reader.fetch_chunks(folder, &positions, tx).await;
    let mut missing = positions;
    while let Some(result) = rx.recv().await {
        match result {
            LoadedData::Loaded(chunk) => missing.retain(|pos| pos.x != chunk.x || pos.y != chunk.z),
            LoadedData::Missing(pos) => return Err(format!("missing fixture chunk {pos:?}").into()),
            LoadedData::Error((pos, error)) => {
                return Err(format!("failed to read fixture chunk {pos:?}: {error}").into());
            }
        }
    }
    if !missing.is_empty() {
        return Err(format!("fixture chunks were not read back: {missing:?}").into());
    }
    Ok(())
}

#[expect(
    clippy::print_stderr,
    reason = "this helper reports preparation progress in the terminal"
)]
fn progress(message: &str) {
    eprintln!("{message}");
}
