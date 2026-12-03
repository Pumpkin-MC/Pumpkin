use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read, Seek},
    path::Path,
};

use pumpkin_hybrid_compat::{
    Result,
    jar_reader::{JarReader, read_fabric_metadata},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use super::PROFILE;

mod selection;
mod version;

// These versions describe the contracts supplied by the native profile.
const BUILT_INS: [(&str, &str); 9] = [
    ("minecraft", "26.3"),
    ("fabricloader", "0.20.1"),
    ("java", "25"),
    ("fabric-api", "0.166.2+26.3"),
    // Fabric API up to 1.21.x also provides its old id; 26.3 mods do not ask for it.
    ("fabric", "0.166.2+26.3"),
    ("fabric-transfer-api-v1", "8.0.27+c8357e785d"),
    ("fabric-resource-loader-v0", "3.3.27+4fc5413f5d"),
    ("fabric-resource-loader-v1", "3.1.0+5af7744b5d"),
    ("fabric-command-api-v2", "3.1.2+fcdff87f5d"),
];

/// The Minecraft versions an instance can be, newest first: the native one, then those whose
/// clients the host translates. As a Java mod server, an instance is the version its mods are
/// built for.
pub(crate) const MINECRAFT_VERSIONS: [&str; 17] = [
    "26.3", "26.2", "26.1", "1.21.11", "1.21.10", "1.21.9", "1.21.8", "1.21.7", "1.21.6", "1.21.5",
    "1.21.4", "1.21.3", "1.21.2", "1.21.1", "1.21", "1.20.6", "1.20.5",
];

/// The Minecraft version of an instance: of those every mod's `minecraft` dependency accepts,
/// the one most mods were built for (Loom's `Fabric-Minecraft-Version`), then the newest.
/// Ranges are often wide (`>=1.21.1`), the build version is what a mod's classes are for.
pub(crate) fn minecraft_version(mods: &[Mod]) -> Result<&'static str> {
    let requirements: Vec<_> = mods
        .iter()
        .filter_map(|module| Some((module, module.depends.get("minecraft")?)))
        .collect();
    let mut best = None;
    for candidate in MINECRAFT_VERSIONS {
        let mut accepted = true;
        for (module, requirement) in &requirements {
            accepted &= matches(module, "minecraft", requirement, candidate)?;
        }
        let built = mods
            .iter()
            .filter(|module| module.built_for.as_deref() == Some(candidate))
            .count();
        // Newest first: a later candidate wins only with more mods built for it.
        if accepted && best.is_none_or(|(_, most)| built > most) {
            best = Some((candidate, built));
        }
    }
    if let Some((candidate, _)) = best {
        return Ok(candidate);
    }
    let wanted = requirements
        .iter()
        .map(|(module, requirement)| {
            format!(
                "{} ({}) minecraft {}",
                module.source,
                module.id,
                requirement.alternatives().join(" o ")
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    Err(format!(
        "{PROFILE}: ninguna versión de Minecraft admitida ({}) cumple lo que piden los mods: {wanted}",
        MINECRAFT_VERSIONS.join(", ")
    )
    .into())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Mod {
    pub id: String,
    pub version: String,
    #[serde(skip)]
    pub source: String,
    #[serde(skip)]
    embedded: Option<Embedded>,
    schema_version: u32,
    #[serde(default)]
    environment: String,
    #[serde(default)]
    provides: Vec<String>,
    #[serde(default)]
    depends: BTreeMap<String, Requirement>,
    #[serde(default)]
    breaks: BTreeMap<String, Requirement>,
    #[serde(default)]
    jars: Vec<NestedJar>,
    /// The Minecraft version Loom built the JAR against, from its manifest.
    #[serde(skip)]
    built_for: Option<String>,
}

impl Mod {
    /// The SHA-256 of the nested JAR this mod comes from, when it is nested.
    pub(crate) fn nested_sha256(&self) -> Option<[u8; 32]> {
        self.embedded.as_ref().map(|jar| jar.sha256)
    }
}

#[derive(Debug)]
struct Embedded {
    parent: usize,
    depth: usize,
    sha256: [u8; 32],
}

#[derive(Debug, Deserialize)]
struct NestedJar {
    file: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Requirement {
    Single(String),
    AnyOf(Vec<String>),
}

impl Requirement {
    fn alternatives(&self) -> &[String] {
        match self {
            Self::Single(range) => std::slice::from_ref(range),
            Self::AnyOf(ranges) => ranges,
        }
    }

    fn matches(&self, actual: &str) -> Option<bool> {
        self.alternatives()
            .iter()
            .try_fold(false, |matched, range| {
                Some(version::matches(actual, range)? || matched)
            })
    }
}

pub(super) fn resolve<'a>(
    instance: &Path,
    paths: impl IntoIterator<Item = &'a Path>,
) -> Result<Vec<Mod>> {
    let mut mods = Vec::new();
    // Cobblemon nests about 76 MB: Kotlin, GraalJS and Truffle.
    let mut budget = 256 * 1024 * 1024;
    for path in paths {
        let source = path.display().to_string();
        let file = JarReader::open(&instance.join(path))
            .map_err(|error| format!("{PROFILE}: {source}: {error}"))?;
        let archive =
            ZipArchive::new(file).map_err(|error| format!("{PROFILE}: {source}: {error}"))?;
        collect(archive, source, &mut mods, &mut budget, None)?;
    }

    let mut versions = BTreeMap::new();
    if mods.iter().any(|module| {
        versions
            .insert(module.id.as_str(), module.version.as_str())
            .is_some_and(|version| version != module.version)
    }) {
        let selected = selection::select(&mods)?;
        mods = mods
            .into_iter()
            .zip(selected)
            .filter_map(|(module, active)| active.then_some(module))
            .collect();
    }

    // The same library can be embedded independently by several Fabric mods.
    let depth = |module: &Mod| module.embedded.as_ref().map_or(0, |jar| jar.depth);
    mods.sort_by(|left, right| {
        left.id
            .cmp(&right.id)
            .then_with(|| depth(left).cmp(&depth(right)))
            .then_with(|| left.source.cmp(&right.source))
    });
    mods.dedup_by(|left, right| {
        left.id == right.id
            && left
                .embedded
                .as_ref()
                .zip(right.embedded.as_ref())
                .is_some_and(|(left, right)| left.sha256 == right.sha256)
    });
    let mut providers = BUILT_INS
        .into_iter()
        .map(|(id, version)| (id, (version, "perfil nativo")))
        .collect::<BTreeMap<_, _>>();
    let minecraft = minecraft_version(&mods)?;
    providers.insert("minecraft", (minecraft, "versión de los mods"));
    // The Java of that release's platform: 1.20.5 to 1.21.x run on 21.
    if minecraft.starts_with("1.") {
        providers.insert("java", ("21", "versión de los mods"));
    }
    for module in &mods {
        for id in std::iter::once(&module.id).chain(&module.provides) {
            if let Some((_, source)) = providers.insert(id, (&module.version, &module.source)) {
                return Err(format!(
                    "{PROFILE}: {}: proveedor Fabric duplicado para {id} (también en {source})",
                    module.source
                )
                .into());
            }
        }
    }
    for module in &mods {
        for (required, requirement) in &module.depends {
            let range = requirement.alternatives().join(" o ");
            let (actual, source) = providers.get(required.as_str()).ok_or_else(|| {
                format!(
                    "{PROFILE}: {} ({}): falta {required} {range}",
                    module.source, module.id
                )
            })?;
            if !matches(module, required, requirement, actual)? {
                return Err(format!(
                    "{PROFILE}: {} ({}) requiere {required} {range}; disponible {actual} ({source})",
                    module.source, module.id
                )
                .into());
            }
        }
        for (other, requirement) in &module.breaks {
            let provider = providers.get(other.as_str());
            let present_version = provider.map_or("", |(version, _)| version);
            let conflict = matches(module, other, requirement, present_version)?;
            if let Some((actual, source)) = provider
                && conflict
            {
                return Err(format!(
                    "{PROFILE}: {} ({}): conflicto con {other} {actual} ({source})",
                    module.source, module.id
                )
                .into());
            }
        }
    }
    Ok(mods)
}

fn matches(module: &Mod, id: &str, requirement: &Requirement, actual: &str) -> Result<bool> {
    requirement.matches(actual).ok_or_else(|| {
        format!(
            "{PROFILE}: {} ({}): rango Fabric de {id} fuera del perfil: {:?}",
            module.source,
            module.id,
            requirement.alternatives()
        )
        .into()
    })
}

/// `Fabric-Minecraft-Version` of the JAR's manifest, which Loom writes.
fn built_for(archive: &mut ZipArchive<impl Read + Seek>) -> Option<String> {
    let mut manifest = String::new();
    archive
        .by_name("META-INF/MANIFEST.MF")
        .ok()?
        .take(64 * 1024)
        .read_to_string(&mut manifest)
        .ok()?;
    manifest.lines().find_map(|line| {
        Some(
            line.strip_prefix("Fabric-Minecraft-Version:")?
                .trim()
                .to_owned(),
        )
    })
}

fn collect(
    mut archive: ZipArchive<impl Read + Seek>,
    source: String,
    mods: &mut Vec<Mod>,
    budget: &mut u64,
    embedded: Option<Embedded>,
) -> Result<()> {
    const MAX_DEPTH: usize = 8;
    const MAX_NESTED_SIZE: u64 = 32 * 1024 * 1024;
    let depth = embedded.as_ref().map_or(0, |jar| jar.depth);

    let mut module: Mod = read_fabric_metadata(&mut archive)
        .map_err(|error| format!("{PROFILE}: {source}: {error}"))?;
    if module.schema_version != 1 {
        return Err(format!("{PROFILE}: {source}: schemaVersion Fabric fuera del perfil").into());
    }
    match module.environment.to_ascii_lowercase().as_str() {
        // Fabric Loader leaves a mod of the other side inactive (WRONG_ENVIRONMENT).
        "client" => return Ok(()),
        "" | "*" | "server" => {}
        _ => {
            return Err(format!(
                "{PROFILE}: {source}: entorno Fabric desconocido {:?}",
                module.environment
            )
            .into());
        }
    }

    let nested_jars = std::mem::take(&mut module.jars);
    module.built_for = built_for(&mut archive);
    module.source = source.clone();
    module.embedded = embedded;
    let parent = mods.len();
    mods.push(module);

    let mut entries = BTreeSet::new();
    for nested in nested_jars {
        let file = nested.file;
        let nested_source = format!("{source}!/{file}");
        if !file.ends_with(".jar")
            || file.contains('\\')
            || file.split('/').any(|part| matches!(part, "" | "." | ".."))
            || !entries.insert(file.clone())
        {
            return Err(
                format!("{PROFILE}: {nested_source}: ruta JAR inválida o duplicada").into(),
            );
        }
        let entry = archive
            .by_name(&file)
            .map_err(|error| format!("{PROFILE}: {nested_source}: {error}"))?;
        let limit = (*budget).min(MAX_NESTED_SIZE);
        if entry.size() > limit || depth >= MAX_DEPTH {
            return Err(
                format!("{PROFILE}: {nested_source}: límite de JAR anidados excedido").into(),
            );
        }
        let mut bytes = Vec::new();
        entry
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("{PROFILE}: {nested_source}: {error}"))?;
        if bytes.len() as u64 > limit {
            return Err(
                format!("{PROFILE}: {nested_source}: límite de JAR anidados excedido").into(),
            );
        }
        *budget -= bytes.len() as u64;
        let fingerprint = Embedded {
            parent,
            depth: depth + 1,
            sha256: Sha256::digest(&bytes).into(),
        };
        let child = ZipArchive::new(Cursor::new(bytes))
            .map_err(|error| format!("{PROFILE}: {nested_source}: {error}"))?;
        collect(child, nested_source, mods, budget, Some(fingerprint))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn jar(metadata: &str, nested: &[(&str, &[u8])]) -> Vec<u8> {
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        archive
            .start_file("fabric.mod.json", SimpleFileOptions::default())
            .unwrap();
        archive.write_all(metadata.as_bytes()).unwrap();
        for (name, bytes) in nested {
            archive
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    fn built(minecraft: Option<&str>, built_for: Option<&str>) -> Mod {
        let depends = minecraft.map_or(String::new(), |range| {
            format!(r#","depends":{{"minecraft":"{range}"}}"#)
        });
        let mut module: Mod = serde_json::from_str(&format!(
            r#"{{"schemaVersion":1,"id":"m","version":"1"{depends}}}"#
        ))
        .unwrap();
        module.built_for = built_for.map(str::to_owned);
        module
    }

    #[test]
    fn an_instance_is_the_version_its_mods_are_built_for() {
        // No mods, or mods for any version: the native one.
        assert_eq!(minecraft_version(&[]).unwrap(), "26.3");
        assert_eq!(minecraft_version(&[built(None, None)]).unwrap(), "26.3");
        assert_eq!(
            minecraft_version(&[built(Some("~26.3"), Some("26.3"))]).unwrap(),
            "26.3"
        );
        // A wide range built for 1.21.1 stays 1.21.1, as Cobblemon's pack.
        let pack = [
            built(Some("1.21.1"), Some("1.21.1")),
            built(Some(">=1.21.1"), Some("1.21.1")),
        ];
        assert_eq!(minecraft_version(&pack).unwrap(), "1.21.1");
        assert_eq!(minecraft_version(&pack[1..]).unwrap(), "1.21.1");
        // Without a build version, the newest the ranges accept (Fabric's ~ allows 1.21.x).
        assert_eq!(
            minecraft_version(&[built(Some("~1.21.1"), None)]).unwrap(),
            "1.21.11"
        );
        // Mods for different versions cannot share an instance.
        let mixed = [
            built(Some("1.21.1"), Some("1.21.1")),
            built(Some("26.3"), Some("26.3")),
        ];
        assert!(
            minecraft_version(&mixed)
                .unwrap_err()
                .to_string()
                .contains("ninguna versión")
        );
    }

    #[test]
    fn resolves_server_dependencies_from_original_descriptors() {
        let root = tempfile::tempdir().unwrap();
        let nested = jar(
            r#"{"schemaVersion":1,"id":"nested","version":"2.3.4+release","provides":["alias"],
                "depends":{"fabric-transfer-api-v1":">=5.1.0"}}"#,
            &[],
        );
        let client = jar(
            r#"{"schemaVersion":1,"id":"client","version":"1","environment":"client",
                "depends":{"missing":"*"}}"#,
            &[],
        );
        let top = jar(
            r#"{"schemaVersion":1,"id":"root_mod","version":"1","depends":{
                "alias":["~1.0","~2.3 >=2.3.4"],"minecraft":">=26.3- <26.4",
                "fabricloader":"0.20.x","java":">=25","fabric-resource-loader-v1":"~3.1.0"},
                "breaks":{"nested":"<2.3"},
                "jars":[{"file":"META-INF/jars/renamed.jar"},{"file":"client.jar"}]}"#,
            &[
                ("META-INF/jars/renamed.jar", &nested),
                ("client.jar", &client),
            ],
        );
        let path = Path::new("extension.jar");
        std::fs::write(root.path().join(path), top).unwrap();
        let mods = resolve(root.path(), [path]).unwrap();
        let summary = mods
            .iter()
            .map(|module| {
                (
                    module.id.as_str(),
                    module.version.as_str(),
                    module.source.as_str(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            [
                (
                    "nested",
                    "2.3.4+release",
                    "extension.jar!/META-INF/jars/renamed.jar"
                ),
                ("root_mod", "1", "extension.jar"),
            ]
        );
    }

    #[test]
    fn rejects_unavailable_incompatible_or_conflicting_dependencies() {
        let root = tempfile::tempdir().unwrap();
        let path = Path::new("extension.jar");
        for (requirements, expected) in [
            (r#""depends":{"missing":"*"}"#, "falta missing"),
            (r#""depends":{"minecraft":"~26.4"}"#, "minecraft ~26.4"),
            (r#""depends":{"java":"<25"}"#, "disponible 25"),
            (
                r#""breaks":{"fabricloader":"*"}"#,
                "conflicto con fabricloader",
            ),
            (
                r#""breaks":{"missing":">"}"#,
                "rango Fabric de missing fuera del perfil",
            ),
            (
                r#""jars":[{"file":"missing.jar"}]"#,
                "extension.jar!/missing.jar",
            ),
        ] {
            let metadata =
                format!(r#"{{"schemaVersion":1,"id":"root_mod","version":"1",{requirements}}}"#);
            std::fs::write(root.path().join(path), jar(&metadata, &[])).unwrap();
            let error = resolve(root.path(), [path]).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
            assert!(error.contains("extension.jar"), "{error}");
        }
    }

    #[test]
    fn an_instance_runs_on_its_release_java() {
        let root = tempfile::tempdir().unwrap();
        for (depends, ok) in [
            (r#"{"minecraft":"1.21.1","java":"21"}"#, true),
            (r#"{"minecraft":"26.3","java":">=25"}"#, true),
            (r#"{"minecraft":"26.3","java":"21"}"#, false),
        ] {
            let metadata =
                format!(r#"{{"schemaVersion":1,"id":"m","version":"1","depends":{depends}}}"#);
            std::fs::write(root.path().join("m.jar"), jar(&metadata, &[])).unwrap();
            assert_eq!(resolve(root.path(), [Path::new("m.jar")]).is_ok(), ok, "{depends}");
        }
    }

    #[test]
    fn a_client_mod_is_inactive_on_the_server() {
        let root = tempfile::tempdir().unwrap();
        let client = r#"{"schemaVersion":1,"id":"tips","version":"1","environment":"client"}"#;
        std::fs::write(root.path().join("tips.jar"), jar(client, &[])).unwrap();
        assert!(
            resolve(root.path(), [Path::new("tips.jar")])
                .unwrap()
                .is_empty()
        );
        let user = r#"{"schemaVersion":1,"id":"user","version":"1","depends":{"tips":"*"}}"#;
        std::fs::write(root.path().join("user.jar"), jar(user, &[])).unwrap();
        let error = resolve(root.path(), [Path::new("tips.jar"), Path::new("user.jar")])
            .unwrap_err()
            .to_string();
        assert!(error.contains("falta tips"), "{error}");
    }

    #[test]
    fn selects_compatible_nested_versions_without_loading_an_inactive_parent() {
        let root = tempfile::tempdir().unwrap();
        let path = Path::new("extension.jar");
        let orphan = jar(r#"{"schemaVersion":1,"id":"orphan","version":"1"}"#, &[]);
        let old = jar(
            r#"{"schemaVersion":1,"id":"library","version":"1.9","provides":["legacy"]}"#,
            &[],
        );
        let new = jar(
            r#"{"schemaVersion":1,"id":"library","version":"1.10",
                "jars":[{"file":"orphan.jar"}]}"#,
            &[("orphan.jar", &orphan)],
        );
        let choose = |requirements: &str| {
            let top = jar(
                &format!(
                    r#"{{"schemaVersion":1,"id":"root_mod","version":"1",
                        "jars":[{{"file":"old.jar"}},{{"file":"new.jar"}}],
                        "depends":{requirements}}}"#
                ),
                &[("old.jar", &old), ("new.jar", &new)],
            );
            std::fs::write(root.path().join(path), top).unwrap();
            resolve(root.path(), [path])
        };
        let default = choose(r#"{"library":"*"}"#).unwrap();
        assert_eq!(default[0].version, "1.10");
        assert!(default.iter().any(|module| module.id == "orphan"));
        let constrained = choose(r#"{"legacy":"*","library":"<1.10"}"#).unwrap();
        assert_eq!(constrained[0].version, "1.9");
        assert!(!constrained.iter().any(|module| module.id == "orphan"));
        let error = choose(r#"{"legacy":"*","library":">=1.10"}"#)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("legacy") && error.contains("1.10"),
            "{error}"
        );
    }

    #[test]
    #[ignore = "set PUMPKIN_FABRIC_PORTAL_FIXTURES to the three published portal JARs"]
    fn selects_the_published_portal_dependency_versions() {
        let instance =
            std::path::PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_PORTAL_FIXTURES").unwrap());
        let lock = include_str!("../../worldgen-artifacts.lock");
        let paths = ["desert-dimension", "dimensionfixer", "worldportal"].map(|role| {
            let mut fields = lock
                .lines()
                .find(|line| line.starts_with(&format!("{role} ")))
                .unwrap()
                .split_whitespace();
            assert_eq!(fields.next(), Some(role));
            let path = Path::new(fields.next().unwrap());
            crate::verify(&instance.join(path), fields.next().unwrap()).unwrap();
            path
        });
        let mods = resolve(&instance, paths).unwrap();
        for (id, expected) in [
            ("orenocommons", "0.0.9a+26.1"),
            ("orenoconfig", "0.0.6+26.1"),
            ("orenoevents", "0.0.4+26.1"),
        ] {
            let variants = mods
                .iter()
                .filter(|module| module.id == id)
                .map(|module| module.version.as_str())
                .collect::<Vec<_>>();
            assert_eq!(variants, [expected], "{id}");
        }
    }

    #[test]
    fn rejects_distinct_nested_jars_with_the_same_identity() {
        let root = tempfile::tempdir().unwrap();
        let path = Path::new("extension.jar");
        let first = jar(r#"{"schemaVersion":1,"id":"library","version":"1"}"#, &[]);
        for metadata in [
            r#"{"schemaVersion":1,"id":"library","version":"1","name":"Other archive"}"#,
            r#"{"schemaVersion":1,"id":"other","version":"1","provides":["library"]}"#,
        ] {
            let second = jar(metadata, &[]);
            let top = jar(
                r#"{"schemaVersion":1,"id":"root_mod","version":"1",
                    "jars":[{"file":"first.jar"},{"file":"second.jar"}]}"#,
                &[("first.jar", &first), ("second.jar", &second)],
            );
            std::fs::write(root.path().join(path), top).unwrap();
            let error = resolve(root.path(), [path]).unwrap_err().to_string();
            assert!(
                error.contains("proveedor Fabric duplicado para library"),
                "{error}"
            );
            assert!(error.contains("extension.jar!/first.jar"), "{error}");
            assert!(error.contains("extension.jar!/second.jar"), "{error}");
        }
    }
}
