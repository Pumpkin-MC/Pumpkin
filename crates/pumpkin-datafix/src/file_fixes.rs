//! Vanilla `FileFixerUpper` world directory migrations (v4772: `DimensionStorageFileFix` and
//! `PlayerStorageFileFix`).

use std::{fs, io, path::Path};

/// Data version where Minecraft 26.1 restructured dimension, player, and saved-data directories.
pub const WORLD_LAYOUT_MIGRATION_VERSION: i32 = 4772;

/// Moves legacy pre-26.1 world folders (`region/`, `DIM-1/`, `DIM1/`, `playerdata/`,
/// `advancements/`, `stats/`, and `data/*.dat`) into the 26.1+ directory layout.
///
/// Existing destinations are never overwritten so partial or repeated runs remain safe.
pub fn upgrade_world_layout(root_folder: &Path, from_version: i32) -> io::Result<()> {
    if from_version >= WORLD_LAYOUT_MIGRATION_VERSION {
        return Ok(());
    }

    // DimensionStorageFileFix: region, entities, poi
    for (src_base, dst_base) in [
        (
            root_folder.to_path_buf(),
            root_folder.join("dimensions/minecraft/overworld"),
        ),
        (
            root_folder.join("DIM-1"),
            root_folder.join("dimensions/minecraft/the_nether"),
        ),
        (
            root_folder.join("DIM1"),
            root_folder.join("dimensions/minecraft/the_end"),
        ),
    ] {
        for folder in ["region", "entities", "poi"] {
            move_if_absent(&src_base.join(folder), &dst_base.join(folder))?;
        }
    }

    // DimensionStorageFileFix: per-dimension data files
    for (src_data, dst_data) in [
        (
            root_folder.join("data"),
            root_folder.join("dimensions/minecraft/overworld/data/minecraft"),
        ),
        (
            root_folder.join("DIM-1/data"),
            root_folder.join("dimensions/minecraft/the_nether/data/minecraft"),
        ),
        (
            root_folder.join("DIM1/data"),
            root_folder.join("dimensions/minecraft/the_end/data/minecraft"),
        ),
    ] {
        move_if_absent(
            &src_data.join("chunks.dat"),
            &dst_data.join("chunk_tickets.dat"),
        )?;
        move_if_absent(&src_data.join("raids.dat"), &dst_data.join("raids.dat"))?;
        move_if_absent(&src_data.join("raids_end.dat"), &dst_data.join("raids.dat"))?;
        move_if_absent(
            &src_data.join("world_border.dat"),
            &dst_data.join("world_border.dat"),
        )?;
    }

    upgrade_global_data_dir(&root_folder.join("data"))?;

    // PlayerStorageFileFix
    let players_dir = root_folder.join("players");
    move_if_absent(
        &root_folder.join("advancements"),
        &players_dir.join("advancements"),
    )?;
    move_if_absent(&root_folder.join("playerdata"), &players_dir.join("data"))?;
    move_if_absent(&root_folder.join("stats"), &players_dir.join("stats"))?;

    // Clean up empty DIM-1 / DIM1 directories if all contents moved out.
    for empty_dir in ["DIM-1/data", "DIM1/data", "DIM-1", "DIM1"] {
        let _ = fs::remove_dir(root_folder.join(empty_dir));
    }

    Ok(())
}

fn upgrade_global_data_dir(data_dir: &Path) -> io::Result<()> {
    if !data_dir.is_dir() {
        return Ok(());
    }
    let mc_data = data_dir.join("minecraft");
    move_if_absent(
        &data_dir.join("scoreboard.dat"),
        &mc_data.join("scoreboard.dat"),
    )?;
    move_if_absent(
        &data_dir.join("stopwatches.dat"),
        &mc_data.join("stopwatches.dat"),
    )?;
    move_if_absent(
        &data_dir.join("random_sequences.dat"),
        &mc_data.join("random_sequences.dat"),
    )?;
    move_if_absent(
        &data_dir.join("idcounts.dat"),
        &mc_data.join("maps/last_id.dat"),
    )?;

    for entry in fs::read_dir(data_dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if let Some(num) = name
            .strip_prefix("map_")
            .and_then(|s| s.strip_suffix(".dat"))
            && !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
        {
            move_if_absent(&entry.path(), &mc_data.join(format!("maps/{num}.dat")))?;
        } else if let Some(ns) = name
            .strip_prefix("command_storage_")
            .and_then(|s| s.strip_suffix(".dat"))
            && !ns.is_empty()
        {
            move_if_absent(
                &entry.path(),
                &data_dir.join(format!("{ns}/command_storage.dat")),
            )?;
        }
    }
    Ok(())
}

fn move_if_absent(src: &Path, dst: &Path) -> io::Result<()> {
    if !src.exists() || dst.exists() {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(src, dst)
}
