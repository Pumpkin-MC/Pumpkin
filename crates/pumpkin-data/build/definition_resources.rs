use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub fn collect(
    namespace: &str,
    base: &Path,
    dir: &Path,
    entries: &mut Vec<(String, PathBuf)>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(namespace, base, &path, entries)?;
        } else if path.extension().is_some_and(|ext| ext == "json") {
            let relative = path.strip_prefix(base).map_err(io::Error::other)?;
            let name = relative
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/");
            entries.push((format!("{namespace}:{name}"), path));
        }
    }
    Ok(())
}

pub fn collect_resources(
    datapack_dir: &Path,
) -> Result<Vec<(String, PathBuf)>, Box<dyn std::error::Error>> {
    let mut resources = Vec::new();
    for namespace in fs::read_dir(datapack_dir.join("data"))? {
        let namespace = namespace?;
        if !namespace.file_type()?.is_dir() {
            continue;
        }
        let name = namespace.file_name();
        let name = name.to_str().ok_or("Non-UTF-8 data namespace")?;
        if name == "c" {
            continue;
        }
        let root = namespace.path();
        if root.is_dir() {
            collect(name, &root, &root, &mut resources)?;
        }
    }
    let conventional = datapack_dir
        .parent()
        .ok_or("Missing assets directory")?
        .join("conventional_tags/data/c");
    if conventional.is_dir() {
        collect("c", &conventional, &conventional, &mut resources)?;
    }
    resources.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(resources)
}
