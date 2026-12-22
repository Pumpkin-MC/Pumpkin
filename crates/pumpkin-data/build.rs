use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};

#[path = "build/definition_resources.rs"]
mod definition_resources;
use definition_resources::{collect, collect_resources};

#[path = "build/vanilla_cache.rs"]
mod vanilla_cache;
use vanilla_cache::MC_VERSION;
const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .ok_or("Failed to resolve repository root directory")?;
    let assets_dir = repo_root.join("assets");
    let datapack_dir = assets_dir.join("datapack");
    fs::create_dir_all(&datapack_dir)?;
    let cache_lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(datapack_dir.join(".pumpkin-vanilla-cache.lock"))?;
    cache_lock.lock()?;
    let mc_data_dir = datapack_dir.join("data").join("minecraft");

    println!(
        "cargo:rerun-if-changed={}",
        datapack_dir.join("data").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        datapack_dir.join(".pumpkin-vanilla-cache.json").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        assets_dir.join("conventional_tags").display()
    );

    if vanilla_cache::is_valid(&datapack_dir) {
        copy_conventional_tags(&assets_dir, &datapack_dir);
        embed_advancements(&datapack_dir)?;
        return Ok(());
    }

    println!(
        "cargo:warning=Vanilla datapack missing at {}. Downloading Minecraft {MC_VERSION} server jar...",
        mc_data_dir.display()
    );

    if let Err(e) = ensure_datapack(&assets_dir, MC_VERSION) {
        return Err(format!(
            "Failed to download and extract vanilla datapack: {e}\n\
             Please ensure you have an active internet connection or set PUMPKIN_MINECRAFT_SERVER_JAR\n\
             to supply the official Minecraft {MC_VERSION} bundle for {}",
            mc_data_dir.display()
        )
        .into());
    }

    embed_advancements(&datapack_dir)?;
    Ok(())
}

fn embed_advancements(datapack_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let registry_path = datapack_dir
        .parent()
        .ok_or("Missing assets directory")?
        .join("definition_registries.json");
    println!("cargo:rerun-if-changed={}", registry_path.display());
    let registries: std::collections::BTreeMap<String, Vec<String>> =
        serde_json::from_slice(&fs::read(registry_path)?)?;
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    let triggers = registries
        .get("minecraft:trigger_type")
        .ok_or("Missing trigger registry")?;
    fs::write(
        out.join("advancement_triggers.rs"),
        format!("&{triggers:?}"),
    )?;
    let mut registry_index = String::from("&[\n");
    for (registry, entries) in registries {
        for entry in entries {
            writeln!(registry_index, "({registry:?}, {entry:?}),")?;
        }
    }
    let mut builtin_index = registry_index.clone();
    builtin_index.push_str("]\n");
    fs::write(
        out.join("builtin_definition_registry_entries.rs"),
        builtin_index,
    )?;
    let resources = collect_resources(datapack_dir)?;
    let mut resource_index = String::from("&[\n");
    for (name, path) in resources {
        let (namespace, name) = name.split_once(':').ok_or("Invalid resource name")?;
        let Some((kind, name)) = name.split_once('/') else {
            continue;
        };
        let (kind, name) = if kind == "worldgen" {
            let Some((subkind, name)) = name.split_once('/') else {
                continue;
            };
            (format!("minecraft:worldgen/{subkind}"), name)
        } else {
            (format!("minecraft:{kind}"), name)
        };
        if matches!(kind.as_str(), "minecraft:datapacks") {
            continue;
        }
        let id = format!("{namespace}:{name}");
        writeln!(registry_index, "({kind:?}, {id:?}),")?;
        if matches!(
            kind.as_str(),
            "minecraft:advancement"
                | "minecraft:predicate"
                | "minecraft:loot_table"
                | "minecraft:recipe"
                | "minecraft:context_int_provider"
                | "minecraft:context_float_provider"
                | "minecraft:item_modifier"
                | "minecraft:slot_source"
                | "minecraft:tags"
        ) {
            // Read under the cache lock; rustc must not reopen the shared cache later.
            let json = fs::read_to_string(path)?;
            writeln!(resource_index, "({kind:?}, {id:?}, {json:?}),")?;
        }
    }
    registry_index.push_str("]\n");
    resource_index.push_str("]\n");
    fs::write(out.join("definition_registry_entries.rs"), registry_index)?;
    fs::write(out.join("definition_resources.rs"), resource_index)?;
    let base = datapack_dir.join("data/minecraft/advancement");
    let mut entries = Vec::new();
    collect("minecraft", &base, &base, &mut entries)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut index = String::from("&[\n");
    for (id, path) in entries {
        let json = fs::read_to_string(path)?;
        writeln!(index, "({id:?}, {json:?}),")?;
    }
    index.push_str("]\n");
    let output = PathBuf::from(std::env::var("OUT_DIR")?).join("advancement_json.rs");
    fs::write(output, index)?;
    Ok(())
}

fn copy_conventional_tags(assets_dir: &Path, datapack_dir: &Path) {
    let src = assets_dir.join("conventional_tags").join("data").join("c");
    let dst = datapack_dir.join("data").join("c");
    if src.is_dir() && !dst.is_dir() {
        let _ = copy_dir_all(&src, &dst);
    }
}

fn copy_dir_all(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn ensure_datapack(assets_dir: &Path, version: &str) -> Result<(), Box<dyn std::error::Error>> {
    let datapack_dir = assets_dir.join("datapack");

    let jar_bytes = if let Ok(path) = std::env::var("PUMPKIN_MINECRAFT_SERVER_JAR") {
        let path = PathBuf::from(path);
        if path.is_file() {
            println!(
                "cargo:warning=Using local server jar from {}",
                path.display()
            );
            fs::read(&path)?
        } else {
            download_server_jar(version)?
        }
    } else {
        download_server_jar(version)?
    };

    if vanilla_cache::digest(&jar_bytes) != vanilla_cache::SERVER_SHA1 {
        return Err(format!("Server jar is not the official Minecraft {version} bundle").into());
    }

    println!("cargo:warning=Extracting datapack from server jar...");
    let staging = (0u64..)
        .find_map(|attempt| {
            let path = datapack_dir.join(format!(".staging-{}-{attempt}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => Some(Ok(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => None,
                Err(error) => Some(Err(error)),
            }
        })
        .ok_or("No staging directory available")??;
    extract_datapack(&jar_bytes, version, &staging)?;
    vanilla_cache::write_manifest(&staging)?;
    // Keep the previous cache for recovery rather than deleting local files.
    let data = datapack_dir.join("data");
    let previous = staging.with_extension("previous-data");
    if data.exists() {
        fs::rename(&data, &previous)?;
    }
    if let Err(error) = fs::rename(staging.join("data"), &data) {
        if previous.exists() {
            fs::rename(previous, data)?;
        }
        return Err(error.into());
    }
    if let Err(error) = fs::rename(
        staging.join(".pumpkin-vanilla-cache.json"),
        datapack_dir.join(".pumpkin-vanilla-cache.json"),
    ) {
        if previous.exists() {
            let rollback =
                fs::rename(&data, staging.join("data")).and_then(|()| fs::rename(&previous, &data));
            if let Err(rollback) = rollback {
                return Err(format!("Failed to publish cache manifest: {error}; rollback failed: {rollback}; backup: {}", previous.display()).into());
            }
        }
        return Err(error.into());
    }
    copy_conventional_tags(assets_dir, &datapack_dir);
    println!("cargo:warning=Datapack extraction complete.");
    Ok(())
}

fn download_server_jar(version: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let client = reqwest::blocking::Client::builder()
        .user_agent("Pumpkin-Build/0.1.0")
        .build()?;

    println!("cargo:warning=Fetching version manifest from {MANIFEST_URL}...");
    let manifest: serde_json::Value = client.get(MANIFEST_URL).send()?.json()?;

    let version_entry = manifest["versions"]
        .as_array()
        .and_then(|arr| arr.iter().find(|v| v["id"].as_str() == Some(version)))
        .ok_or_else(|| format!("Minecraft version {version} not found in version manifest"))?;

    let package_url = version_entry["url"]
        .as_str()
        .ok_or("Version entry missing package url")?;

    println!("cargo:warning=Fetching version package metadata from {package_url}...");
    let pkg: serde_json::Value = client.get(package_url).send()?.json()?;

    let server_url = pkg["downloads"]["server"]["url"]
        .as_str()
        .ok_or("Package metadata missing server download url")?;

    println!("cargo:warning=Downloading server jar from {server_url}...");
    let resp = client.get(server_url).send()?;
    if !resp.status().is_success() {
        return Err(format!("Server jar download failed with status {}", resp.status()).into());
    }

    let bytes = resp.bytes()?.to_vec();
    Ok(bytes)
}

fn extract_datapack(
    server_jar_bytes: &[u8],
    version: &str,
    datapack_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let inner_bytes = {
        let mut outer_zip = zip::ZipArchive::new(Cursor::new(server_jar_bytes))?;
        let inner_jar_name = format!("META-INF/versions/{version}/server-{version}.jar");
        let mut inner_file = outer_zip.by_name(&inner_jar_name)?;
        let mut inner_bytes = Vec::with_capacity(inner_file.size() as usize);
        inner_file.read_to_end(&mut inner_bytes)?;
        inner_bytes
    };

    let mut inner_zip = zip::ZipArchive::new(Cursor::new(inner_bytes))?;
    fs::create_dir_all(datapack_dir)?;

    for i in 0..inner_zip.len() {
        let mut file = inner_zip.by_index(i)?;
        let name = file.name()?;
        if !name.starts_with("data/") {
            continue;
        }
        let outpath = datapack_dir.join(&*name);
        if file.is_dir() {
            fs::create_dir_all(&outpath)?;
        } else {
            if let Some(parent) = outpath.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut outfile = File::create(&outpath)?;
            io::copy(&mut file, &mut outfile)?;
        }
    }

    Ok(())
}
