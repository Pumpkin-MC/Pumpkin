use std::{sync::Arc, time::Instant};

use pumpkin_core::server::Server;
use pumpkin_data::dimension::Dimension;
use pumpkin_util::math::position::BlockPos;

/// Checks that a disabled dimension cannot be created or used as a respawn destination.
pub async fn run_disabled_dimensions_tests(
    server: &Arc<Server>,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    let start = Instant::now();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let player = world
        .get_player_by_name("TestBot1")
        .ok_or("Could not find 'TestBot1' in Overworld")?;
    let world_count = server.worlds.load().len();
    let position = BlockPos::new(1_000_000, world.dimension.min_y, 0);
    let chunk_position = position.chunk_position();

    for (name, dimension) in [
        ("disabled-nether", Dimension::THE_NETHER),
        ("disabled-end", Dimension::THE_END),
    ] {
        let world_path = server.basic_config.get_world_path().join(name);
        let created = server.create_world(name.to_string(), dimension.clone());
        if !Arc::ptr_eq(&created, &world)
            || server.worlds.load().len() != world_count
            || world_path.exists()
        {
            return Err(format!(
                "Creating disabled dimension {} changed the worlds or filesystem",
                dimension.minecraft_name
            ));
        }

        player.set_respawn_point(dimension.clone(), position, 0.0, 0.0, true);
        let respawn = player.calculate_respawn_point().await;
        if respawn.is_some() || world.level.is_chunk_loaded(&chunk_position) {
            return Err(format!(
                "Respawn in disabled dimension {} resolved or loaded Overworld chunks",
                dimension.minecraft_name
            ));
        }
    }

    summary_lines.push(format!(
        "[PASS] bot:disabled_dimensions_create_and_respawn ({}ms)",
        start.elapsed().as_millis()
    ));
    Ok(())
}
