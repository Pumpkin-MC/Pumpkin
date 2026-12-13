use std::{
    fs::File,
    io::{BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
    process::exit,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use pumpkin_data::game_version::WORLD_VERSION;
use pumpkin_util::{
    math::vector2::Vector2,
    text::{TextComponent, color::NamedColor},
};
use pumpkin_world::{
    chunk::{
        format::legacy,
        io::converter::{self, UpgradeProgress},
    },
    world_info::{WorldInfoError, WorldInfoReader, anvil::AnvilLevelInfo},
};
use tracing::{error, info, warn};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const BAR_WIDTH: usize = 30;

enum Choice {
    Backup,
    NoBackup,
    Stop,
}

fn colored(text: impl Into<String>, color: NamedColor) -> String {
    TextComponent::text(text.into())
        .color_named(color)
        .to_pretty_console()
}

fn version(data_version: i32, color: NamedColor) -> String {
    colored(
        legacy::version_name(data_version)
            .unwrap_or_else(|| format!("data version {data_version}")),
        color,
    )
}

fn refuse(saved_by: i32) -> ! {
    let supported = legacy::supported_versions()
        .into_iter()
        .map(|(_, name)| colored(name, NamedColor::Green))
        .collect::<Vec<_>>()
        .join(", ");
    error!(
        "This world was saved by {}, which Pumpkin {} can't load",
        version(saved_by, NamedColor::Red),
        version(WORLD_VERSION, NamedColor::Green)
    );
    error!("Supported versions: {supported}");
    error!("The world was not changed");
    exit(1);
}

pub fn check(world_dir: &Path) {
    let level_version = match AnvilLevelInfo.read_world_info(world_dir) {
        Ok(level) => level.data_version,
        Err(WorldInfoError::UnsupportedDataVersion(version)) => version,
        Err(_) => return,
    };
    if level_version == WORLD_VERSION {
        return;
    }
    if level_version > WORLD_VERSION {
        refuse(level_version);
    }

    let files = converter::pump_region_files(world_dir).unwrap_or_else(|err| {
        error!(
            "Failed to list the region files of {}: {err}",
            world_dir.display()
        );
        exit(1);
    });
    if files.is_empty() {
        return;
    }

    let progress = UpgradeProgress::default();
    let versions = with_progress(
        "Checking world",
        files.len(),
        &progress.regions_done,
        || {
            format!(
                "{}/{} regions",
                progress
                    .regions_done
                    .load(Ordering::Relaxed)
                    .min(files.len()),
                files.len()
            )
        },
        || converter::pump_chunk_versions(&files, &progress),
    )
    .unwrap_or_else(|err| {
        error!("Failed to read the world: {err}");
        exit(1);
    });

    if let Some(&unknown) = versions
        .keys()
        .find(|&&version| !legacy::is_supported(version))
    {
        refuse(unknown);
    }
    let old: Vec<(i32, usize)> = versions
        .into_iter()
        .filter(|&(version, _)| version != WORLD_VERSION)
        .collect();
    if old.is_empty() {
        return;
    }

    let chunks: usize = old.iter().map(|&(_, count)| count).sum();
    let backup = backup_path(world_dir, old[0].0);

    match ask(&backup, chunks, old[0].0) {
        Choice::Stop => {
            info!("Cancelled, the world was not changed");
            exit(0);
        }
        Choice::Backup => make_backup(world_dir, &backup),
        Choice::NoBackup => {}
    }
    convert(&files, chunks, &backup);
}

fn convert(files: &[(PathBuf, Vector2<i32>)], chunks: usize, backup: &Path) {
    let progress = UpgradeProgress::default();
    let started = Instant::now();
    let result = with_progress(
        "Converting world",
        files.len(),
        &progress.regions_done,
        || {
            format!(
                "{}/{chunks} chunks",
                progress.chunks_upgraded.load(Ordering::Relaxed)
            )
        },
        || converter::upgrade_pump_files(files, &progress),
    );
    match result {
        Ok(stats) => {
            info!(
                "Converted {} chunks to {} in {:.1}s",
                stats.chunks_converted,
                version(WORLD_VERSION, NamedColor::Green),
                started.elapsed().as_secs_f32()
            );
        }
        Err(err) => {
            error!("World conversion failed: {err}");
            if backup.exists() {
                error!(
                    "The world before conversion is in {}",
                    colored(backup.display().to_string(), NamedColor::Aqua)
                );
            }
            exit(1);
        }
    }
}

fn ask(backup: &Path, chunks: usize, saved_by: i32) -> Choice {
    let backup_name = backup
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    warn!(
        "This world is from {} and needs converting to {} before it can load ({chunks} chunks)",
        version(saved_by, NamedColor::Gold),
        version(WORLD_VERSION, NamedColor::Green)
    );
    info!(
        "{} Back up and convert {}: zips the world into {} first",
        colored("[1]", NamedColor::Gold),
        colored("(recommended)", NamedColor::Green),
        colored(backup_name, NamedColor::Aqua)
    );
    info!(
        "{} Convert without a backup",
        colored("[2]", NamedColor::Gold)
    );
    info!(
        "{} Cancel and stop the server",
        colored("[3]", NamedColor::Gold)
    );
    warn!(
        "{}",
        colored("Don't close the server while it converts", NamedColor::Red)
    );

    let stdin = std::io::stdin();
    loop {
        let mut out = std::io::stdout().lock();
        let _ = write!(out, "$ ");
        let _ = out.flush();
        drop(out);
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
            error!("No answer on the console, start the server where you can type to choose");
            error!("The world was not changed");
            exit(1);
        }
        match line.trim() {
            "1" => return Choice::Backup,
            "2" => return Choice::NoBackup,
            "3" => return Choice::Stop,
            _ => warn!("Type 1, 2 or 3"),
        }
    }
}

fn backup_path(world_dir: &Path, version: i32) -> PathBuf {
    let name = world_dir
        .file_name()
        .map_or_else(|| "world".into(), |name| name.to_string_lossy());
    let version = legacy::version_name(version).unwrap_or_else(|| version.to_string());
    let mut path = world_dir.with_file_name(format!("{name}-backup-{version}.zip"));
    let mut number = 2;
    while path.exists() {
        path = world_dir.with_file_name(format!("{name}-backup-{version}-{number}.zip"));
        number += 1;
    }
    path
}

fn folder_size(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => folder_size(&entry.path()),
            _ => entry.metadata().map_or(0, |metadata| metadata.len()),
        })
        .sum()
}

fn zip_folder(
    zip: &mut ZipWriter<File>,
    folder: &Path,
    prefix: &str,
    done: &AtomicUsize,
) -> zip::result::ZipResult<()> {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let name = format!("{prefix}/{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            zip.add_directory(name.as_str(), options)?;
            zip_folder(zip, &entry.path(), &name, done)?;
        } else {
            zip.start_file(name.as_str(), options)?;
            let bytes = std::io::copy(&mut File::open(entry.path())?, zip)?;
            done.fetch_add(
                usize::try_from(bytes).unwrap_or(usize::MAX),
                Ordering::Relaxed,
            );
        }
    }
    Ok(())
}

fn make_backup(world_dir: &Path, backup: &Path) {
    let total = usize::try_from(folder_size(world_dir)).unwrap_or(usize::MAX);
    let zipped = AtomicUsize::new(0);
    let prefix = world_dir.file_name().map_or_else(
        || "world".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    let result = with_progress(
        "Backing up world",
        total,
        &zipped,
        || {
            format!(
                "{}/{} MB",
                zipped.load(Ordering::Relaxed).div_ceil(1_000_000),
                total.div_ceil(1_000_000)
            )
        },
        || {
            let mut zip = ZipWriter::new(File::create(backup)?);
            zip_folder(&mut zip, world_dir, &prefix, &zipped)?;
            zip.finish()?;
            Ok::<_, zip::result::ZipError>(())
        },
    );
    if let Err(err) = result {
        let _ = std::fs::remove_file(backup);
        error!("Backup failed: {err}");
        error!("Nothing was converted, free some space or choose [2]");
        exit(1);
    }
    let size = std::fs::metadata(backup).map_or(0, |metadata| metadata.len());
    info!(
        "Saved backup to {} ({:.1} MB)",
        colored(backup.display().to_string(), NamedColor::Aqua),
        size as f64 / 1_000_000.0
    );
}

fn with_progress<T>(
    label: &str,
    total: usize,
    done: &AtomicUsize,
    detail: impl Fn() -> String + Sync,
    work: impl FnOnce() -> T,
) -> T {
    let terminal = std::io::stdout().is_terminal();
    let finished = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut frame = 0;
            while !finished.load(Ordering::Acquire) {
                let done = done.load(Ordering::Relaxed).min(total);
                let percent = done * 100 / total.max(1);
                if terminal {
                    let filled = done * BAR_WIDTH / total.max(1);
                    let mut out = std::io::stdout().lock();
                    let _ = write!(
                        out,
                        "\r{label} [{}{}] {percent:>3}% {}",
                        colored("=".repeat(filled), NamedColor::Green),
                        colored("-".repeat(BAR_WIDTH - filled), NamedColor::DarkGray),
                        colored(detail(), NamedColor::Gray)
                    );
                    let _ = out.flush();
                } else if frame > 0 && frame % 20 == 0 {
                    info!("{label}: {percent}% ({})", detail());
                }
                frame += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            if terminal {
                let mut out = std::io::stdout().lock();
                let _ = write!(out, "\r\x1b[2K");
                let _ = out.flush();
            }
        });
        let result = work();
        finished.store(true, Ordering::Release);
        result
    })
}
