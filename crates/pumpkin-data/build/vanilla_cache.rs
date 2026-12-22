use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Component, Path};

pub const MC_VERSION: &str = "26.4.1";
// Mojang's downloads.server.sha1 for the exact target release.
pub const SERVER_SHA1: &str = "20079a472e74225dc17f924ae69eb7710b372f58";
const MANIFEST: &str = ".pumpkin-vanilla-cache.json";

pub fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha1::digest(bytes))
}

fn files(root: &Path, dir: &Path, result: &mut BTreeMap<String, String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            files(root, &path, result)?;
        } else if kind.is_file() {
            let relative = path.strip_prefix(root).map_err(io::Error::other)?;
            let name = relative
                .to_str()
                .ok_or_else(|| io::Error::other("Non-UTF-8 vanilla asset path"))?
                .replace('\\', "/");
            result.insert(name, digest(&fs::read(path)?));
        } else {
            return Err(io::Error::other("Unexpected link in vanilla assets"));
        }
    }
    Ok(())
}

pub fn write_manifest(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut entries = BTreeMap::new();
    files(root, &root.join("data/minecraft"), &mut entries)?;
    let manifest = serde_json::json!({
        "version": MC_VERSION,
        "server_sha1": SERVER_SHA1,
        "files": entries,
    });
    fs::write(root.join(MANIFEST), serde_json::to_vec(&manifest)?)?;
    Ok(())
}

pub fn is_valid(root: &Path) -> bool {
    let check = || -> Result<bool, Box<dyn std::error::Error>> {
        let manifest: serde_json::Value = serde_json::from_slice(&fs::read(root.join(MANIFEST))?)?;
        if manifest["version"] != MC_VERSION || manifest["server_sha1"] != SERVER_SHA1 {
            return Ok(false);
        }
        let expected: BTreeMap<String, String> = serde_json::from_value(manifest["files"].clone())?;
        if expected.is_empty()
            || expected.keys().any(|name| {
                !name.starts_with("data/minecraft/")
                    || !Path::new(name)
                        .components()
                        .all(|part| matches!(part, Component::Normal(_)))
            })
        {
            return Ok(false);
        }
        let mut actual = BTreeMap::new();
        files(root, &root.join("data/minecraft"), &mut actual)?;
        Ok(actual == expected)
    };
    check().unwrap_or(false)
}
