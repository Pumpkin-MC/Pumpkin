//! Access to the extracted vanilla data in `assets/`.
//!
//! Every reader panics with the offending path, because a skipped file would
//! silently drop game data from the generated code.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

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

/// Parses a JSON file relative to `assets/`.
pub fn read_json<T: DeserializeOwned>(path: &str) -> T {
    parse_json_file(&asset_path(path))
}

/// Parses every JSON file below a vanilla datapack directory, keyed by its
/// path without extension (`adventure/root`).
pub fn read_data_dir<T: DeserializeOwned>(dir: &str) -> BTreeMap<String, T> {
    let mut entries = BTreeMap::new();
    read_entries(&vanilla_data_dir().join(dir), "", &mut entries);
    entries
}

fn read_entries<T: DeserializeOwned>(dir: &Path, prefix: &str, entries: &mut BTreeMap<String, T>) {
    let files = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("failed to list {}: {error}", dir.display()));
    for file in files {
        let path = file
            .unwrap_or_else(|error| panic!("failed to read entry in {}: {error}", dir.display()))
            .path();
        if path.is_dir() {
            let prefix = format!("{prefix}{}/", file_name(&path));
            read_entries(&path, &prefix, entries);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            let id = format!("{prefix}{}", file_name(&path.with_extension("")));
            entries.insert(id, parse_json_file(&path));
        }
    }
}

fn parse_json_file<T: DeserializeOwned>(path: &Path) -> T {
    serde_json::from_slice(&read_file(path))
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()))
}

fn read_file(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_else(|| panic!("{} is not valid UTF-8", path.display()))
        .to_owned()
}
