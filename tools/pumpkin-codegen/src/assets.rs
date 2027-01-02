//! Access to the extracted vanilla data in `assets/`.
//!
//! Every reader panics with the offending path, because a skipped file would
//! silently drop game data from the generated code.

use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use flate2::read::GzDecoder;
use serde::de::DeserializeOwned;

/// The `minecraft` namespace of the vanilla datapack, relative to `assets/`.
const VANILLA_DATA: &str = "datapack/data/minecraft";

/// Resolves a path relative to `assets/`.
pub fn asset_path(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets")
        .join(path)
}

pub fn vanilla_data_dir() -> PathBuf {
    asset_path(VANILLA_DATA)
}

/// Reads a file relative to `assets/`.
pub fn read_bytes(path: &str) -> Vec<u8> {
    read_file(&asset_path(path))
}

/// Reads and unpacks a gzip file relative to `assets/`.
pub fn read_gzip(path: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    GzDecoder::new(read_bytes(path).as_slice())
        .read_to_end(&mut bytes)
        .unwrap_or_else(|error| panic!("failed to unpack {path}: {error}"));
    bytes
}

/// Parses a JSON file relative to `assets/`.
pub fn read_json<T: DeserializeOwned>(path: &str) -> T {
    parse_json_file(&asset_path(path))
}

/// Parses every JSON file below a vanilla datapack directory, keyed by its
/// path without extension (`adventure/root`).
pub fn read_data_dir<T: DeserializeOwned>(dir: &str) -> BTreeMap<String, T> {
    files_in(&vanilla_data_dir().join(dir), "json")
        .into_iter()
        .map(|file| (file.id, parse_json_file(&file.path)))
        .collect()
}

fn parse_json_file<T: DeserializeOwned>(path: &Path) -> T {
    serde_json::from_slice(&read_file(path))
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()))
}

pub fn read_file(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()))
}

/// A data file and its id, the `/`-separated path below the listed directory
/// without the extension.
pub struct DataFile {
    pub id: String,
    pub path: PathBuf,
}

/// Lists every file with `extension` below `dir`, sorted by id.
pub fn files_in(dir: &Path, extension: &str) -> Vec<DataFile> {
    fn visit(dir: &Path, prefix: &str, extension: &str, files: &mut Vec<DataFile>) {
        for path in entries(dir) {
            if path.is_dir() {
                let prefix = format!("{prefix}{}/", file_name(&path));
                visit(&path, &prefix, extension, files);
            } else if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
            {
                let id = format!("{prefix}{}", file_name(&path.with_extension("")));
                files.push(DataFile { id, path });
            }
        }
    }

    let mut files = Vec::new();
    visit(dir, "", extension, &mut files);
    files.sort_by(|a, b| a.id.cmp(&b.id));
    files
}

/// The data packs whose resources are embedded into the server: the vanilla
/// one first, then the unit-test packs sorted by name.
pub fn embedded_packs() -> Vec<(String, PathBuf)> {
    let mut packs = vec![("vanilla".to_owned(), asset_path("datapack"))];
    packs.extend(subdirs(&asset_path("tests/datapacks")));
    packs
}

/// A resource of an embedded data pack.
pub struct PackResource {
    /// `minecraft:igloo/top`
    pub id: String,
    /// The id without the namespace, for resources of `minecraft`.
    pub bare_id: Option<String>,
    pub path: PathBuf,
}

/// Lists the files in `data/<namespace>/<dir>` of the packs, sorted by id. Later packs win.
pub fn pack_resources(
    packs: &[(String, PathBuf)],
    dir: &str,
    extension: &str,
) -> Vec<PackResource> {
    let mut resources = BTreeMap::new();
    for (_, pack) in packs {
        for (namespace, namespace_dir) in subdirs(&pack.join("data")) {
            let dir = namespace_dir.join(dir);
            if !dir.is_dir() {
                continue;
            }
            for file in files_in(&dir, extension) {
                let id = format!("{namespace}:{}", file.id);
                let resource = PackResource {
                    id: id.clone(),
                    bare_id: (namespace == "minecraft").then_some(file.id),
                    path: file.path,
                };
                resources.insert(id, resource);
            }
        }
    }
    resources.into_values().collect()
}

/// The path `include_str!` needs to reach an asset from the generated sources.
pub fn include_path(path: &Path) -> String {
    let relative = path
        .strip_prefix(asset_path(""))
        .unwrap_or_else(|_| panic!("{} is outside of the assets", path.display()));
    let relative = relative.to_string_lossy().replace('\\', "/");
    format!("../../../../assets/{relative}")
}

/// Lists the directories directly inside `dir` as sorted `(name, path)` pairs.
fn subdirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut dirs: Vec<_> = entries(dir)
        .filter(|path| path.is_dir())
        .map(|path| (file_name(&path), path))
        .collect();
    dirs.sort();
    dirs
}

fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("failed to list {}: {error}", dir.display()))
        .map(move |entry| {
            entry
                .unwrap_or_else(|error| {
                    panic!("failed to read entry in {}: {error}", dir.display())
                })
                .path()
        })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_else(|| panic!("{} is not valid UTF-8", path.display()))
        .to_owned()
}
