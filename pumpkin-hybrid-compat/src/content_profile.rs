//! Inventory for the pinned Minecraft 26.3 content profiles.
mod dependencies;
mod loader_mods;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

use pumpkin_hybrid_compat::{
    Result,
    aot::{fabric_command::inspect_fabric_commands, inspect_bukkit},
    jar_reader::{JarReader, read_fabric_metadata},
    worldgen::{BuiltinCarver, FunctionPack, NoiseRegistry, fabric_code_mod_data, fabric_worldgen},
};
use serde::Deserialize;
use zip::ZipArchive;

use super::{Artifact, aot_profile, checksum, verify, write_default};

const PROFILE: &str = "Fabric 26.3 AOT";
const NEOFORGE_PROFILE: &str = "NeoForge 26.3 AOT";
const NEOFORGE_CLUMPS: &str = "clumps-neoforge";
const FORGE_RANDOM_ITEM: &str = "randomitem";
const MINING_DIMENSIONS: &str = "mining";
const BLOCKER_CONFIG: &str = "plugins/CommandBlocker/config.yml";

pub(super) struct ContentProfile {
    content: [Artifact<'static>; 3],
    neoforge_clumps: Artifact<'static>,
    forge_random_item: Artifact<'static>,
    fabric_api: Artifact<'static>,
    teleport: Artifact<'static>,
    mining: Artifact<'static>,
    default_announcement: Artifact<'static>,
    simple_join: Artifact<'static>,
    blocker: Artifact<'static>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Loader {
    Fabric,
    NeoForge,
    Forge,
}

impl Loader {
    fn from_role(role: &str) -> Self {
        match role {
            NEOFORGE_CLUMPS => Self::NeoForge,
            FORGE_RANDOM_ITEM => Self::Forge,
            _ => Self::Fabric,
        }
    }

    fn from_mods(mods: &BTreeMap<&'static str, PathBuf>) -> Self {
        mods.keys()
            .map(|role| Self::from_role(role))
            .find(|loader| *loader != Self::Fabric)
            .unwrap_or(Self::Fabric)
    }

    pub fn profile(self) -> &'static str {
        match self {
            Self::Fabric => PROFILE,
            Self::NeoForge => NEOFORGE_PROFILE,
            Self::Forge => "Forge 26.3 AOT",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Fabric => "Fabric",
            Self::NeoForge => "NeoForge",
            Self::Forge => "Forge",
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Fabric => "fabric",
            Self::NeoForge => "neoforge",
            Self::Forge => "forge",
        }
    }
}

/// Where an instance declares its loader: `[mods] loader` in its `pumpkin.toml`.
const LOADER_SETTING: &str = "pumpkin.toml ([mods] loader)";

/// The loader the instance declares, Fabric when it declares none.
pub(super) fn declared_loader(instance: &Path) -> Result<Loader> {
    let path = instance.join("pumpkin.toml");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Loader::Fabric),
        Err(error) => return Err(format!("{}: {error}", path.display()).into()),
    };
    let table: toml::Table =
        toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    let Some(mods) = table.get("mods") else {
        return Ok(Loader::Fabric);
    };
    let loader = mods
        .as_table()
        .ok_or_else(|| format!("{}: [mods] debe ser una tabla", path.display()))?
        .get("loader");
    match loader.map(|value| value.as_str()) {
        None => Ok(Loader::Fabric),
        Some(Some("fabric")) => Ok(Loader::Fabric),
        Some(Some("neoforge")) => Ok(Loader::NeoForge),
        Some(Some("forge")) => Ok(Loader::Forge),
        Some(_) => Err(format!(
            "{}: [mods] loader debe ser \"fabric\", \"forge\" o \"neoforge\"",
            path.display()
        )
        .into()),
    }
}

/// Declares `loader` in the instance's `pumpkin.toml` when it declares none; an instance that
/// declares another is refused.
fn declare_loader(instance: &Path, loader: Loader) -> Result<()> {
    let declared = declared_loader(instance)?;
    let path = instance.join("pumpkin.toml");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{}: {error}", path.display()).into()),
    };
    let table: toml::Table = toml::from_str(&text).unwrap_or_default();
    let mods = table.get("mods").and_then(toml::Value::as_table);
    if mods.is_some_and(|mods| mods.contains_key("loader")) {
        if declared != loader {
            return Err(format!(
                "{}: la instancia declara {} en {LOADER_SETTING}",
                loader.profile(),
                declared.name()
            )
            .into());
        }
        return Ok(());
    }
    if mods.is_some() {
        return Err(format!(
            "{}: añade loader = \"{}\" a la tabla [mods] de {}",
            loader.profile(),
            loader.key(),
            path.display()
        )
        .into());
    }
    check_jars(instance, loader)?;
    fs::create_dir_all(instance)?;
    let separator = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
    fs::write(
        &path,
        format!("{text}{separator}\n[mods]\nloader = \"{}\"\n", loader.key()),
    )?;
    Ok(())
}

/// The loaders whose metadata a JAR carries: a multi-loader JAR carries several.
fn jar_loaders(path: &Path) -> Result<Vec<Loader>> {
    let archive = ZipArchive::new(JarReader::open(path)?)?;
    let has = |name: &str| archive.index_for_name(name).is_some();
    Ok([
        (has("fabric.mod.json"), Loader::Fabric),
        (has("META-INF/neoforge.mods.toml"), Loader::NeoForge),
        (has("META-INF/mods.toml"), Loader::Forge),
    ]
    .into_iter()
    .filter_map(|(present, loader)| present.then_some(loader))
    .collect())
}

/// Every JAR in `mods/` that belongs to a loader must belong to the declared one.
fn check_loaders(instance: &Path) -> Result<Loader> {
    let declared = declared_loader(instance)?;
    check_jars(instance, declared)?;
    Ok(declared)
}

fn check_jars(instance: &Path, declared: Loader) -> Result<()> {
    for path in jars(instance, "mods")? {
        let loaders = jar_loaders(&instance.join(&path))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if !loaders.is_empty() && !loaders.contains(&declared) {
            let found = loaders
                .iter()
                .map(|loader| loader.name())
                .collect::<Vec<_>>()
                .join(" y ");
            return Err(format!(
                "{}: es un JAR de {found}, pero la instancia declara {} en {LOADER_SETTING}",
                path.display(),
                declared.name()
            )
            .into());
        }
    }
    Ok(())
}

pub(super) struct ContentPlan {
    pub loader: Loader,
    pub pot: Option<PathBuf>,
    pub tech_reborn: Option<PathBuf>,
    pub clumps: Option<PathBuf>,
    pub plugins: Vec<PathBuf>,
    pub fabric_api: Option<PathBuf>,
    pub teleport: Option<PathBuf>,
    pub mining: Option<PathBuf>,
    pub random_item: Option<PathBuf>,
    pub command_blocker: Option<PathBuf>,
    pub fabric_mods: Vec<dependencies::Mod>,
    /// The Minecraft version of the instance: the newest one its mods accept.
    pub minecraft: &'static str,
    pub terrain: Vec<PathBuf>,
    pub commands: Vec<PathBuf>,
    /// JARs whose mixins into Minecraft's classes run as compiled handlers at host hooks.
    pub code: Vec<PathBuf>,
    /// WorldPortal JAR whose portals the host runs natively.
    pub world_portal: Option<PathBuf>,
    /// DimensionFixer JAR whose aliases the host applies natively.
    pub dimension_fixer: Option<PathBuf>,
    /// NeoForge mods the host runs compiled, in load order; Forge's when `forge` (the instance
    /// declares Forge).
    pub neoforge_code: Vec<PathBuf>,
    pub forge: bool,
    /// Bukkit, Spigot and Paper plugins the host runs compiled whole on the platform's API:
    /// those the announcement profile does not take.
    pub bukkit_code: Vec<PathBuf>,
}

struct InstalledMods {
    known: BTreeMap<&'static str, PathBuf>,
    terrain: Vec<PathBuf>,
    commands: Vec<PathBuf>,
    code: Vec<PathBuf>,
    /// Pinned JARs the host implements natively, by role.
    runtimes: BTreeMap<&'static str, PathBuf>,
    /// In an instance that declares NeoForge, the NeoForge mods the host runs compiled.
    neoforge: Vec<PathBuf>,
}

impl ContentProfile {
    pub fn load() -> Result<Self> {
        let entries = include_str!("../content-artifacts.lock")
            .lines()
            .map(Artifact::parse)
            .collect::<Result<Vec<_>>>()?;
        let [pot, tech_reborn, fabric_api, announcements, simple_join] = entries
            .try_into()
            .map_err(|_| "Se esperaban cinco JAR en content-artifacts.lock")?;
        if [
            pot.role,
            tech_reborn.role,
            fabric_api.role,
            announcements.role,
            simple_join.role,
        ] != [
            "farmers-delight",
            "tech-reborn",
            "fabric-api",
            "announcements",
            "simple-join-messages",
        ] {
            return Err("Roles incorrectos en content-artifacts.lock".into());
        }
        let [mut teleport, plugin, blocker, clumps] = aot_profile()?;
        teleport.role = "teleport-commands";
        let neoforge_clumps = Artifact::parse(include_str!("../neoforge-artifacts.lock"))?;
        if neoforge_clumps.role != NEOFORGE_CLUMPS {
            return Err("Rol incorrecto en neoforge-artifacts.lock".into());
        }
        let forge_random_item = Artifact::parse(include_str!("../forge-artifacts.lock"))?;
        if forge_random_item.role != FORGE_RANDOM_ITEM {
            return Err("Rol incorrecto en forge-artifacts.lock".into());
        }
        let [role, path, hash, url] = pumpkin_hybrid_compat::worldgen::mining_artifact();
        if role != MINING_DIMENSIONS {
            return Err("Rol incorrecto en worldgen-artifacts.lock".into());
        }
        Ok(Self {
            mining: Artifact {
                role,
                path,
                hash,
                url,
            },
            content: [pot, tech_reborn, clumps],
            forge_random_item,
            neoforge_clumps,
            fabric_api,
            teleport,
            default_announcement: plugin,
            simple_join,
            blocker,
        })
    }

    pub fn install(&self, instance: &Path, command_blocker: bool, teleport: bool) -> Result<()> {
        let InstalledMods { known: found, .. } = self.installed_mods(instance)?;
        let loader = Loader::from_mods(&found);
        if loader != Loader::Fabric {
            return Err(format!(
                "{PROFILE}: la instancia ya contiene mods del perfil {}",
                loader.profile()
            )
            .into());
        }
        let plugins = self.resolve_plugins(instance, None, Loader::Fabric)?;
        for artifact in &self.content {
            if !found.contains_key(artifact.role) {
                artifact.install(instance)?;
            }
        }
        if teleport && !found.contains_key(self.teleport.role) {
            self.teleport.install(instance)?;
        }
        self.install_plugins(instance, command_blocker, plugins)
    }

    pub fn install_mining(&self, instance: &Path, command_blocker: bool) -> Result<()> {
        let InstalledMods { known: found, .. } = self.installed_mods(instance)?;
        let loader = Loader::from_mods(&found);
        if loader != Loader::Fabric {
            return Err(format!(
                "{PROFILE}: la instancia contiene mods del perfil {}",
                loader.profile()
            )
            .into());
        }
        let plugins = self.resolve_plugins(instance, None, loader)?;
        if !found.contains_key(MINING_DIMENSIONS) {
            self.mining.install(instance)?;
        }
        self.install_plugins(instance, command_blocker, plugins)
    }

    pub fn install_worldgen(&self, instance: &Path, command_blocker: bool) -> Result<()> {
        let amplified_entry = include_str!("../worldgen-artifacts.lock")
            .lines()
            .find(|line| line.starts_with("amplified-nether "))
            .ok_or("Falta Amplified Nether en worldgen-artifacts.lock")?;
        let mut amplified = Artifact::parse(amplified_entry)?;
        let playtime_entry = include_str!("../fabric-command-artifacts.lock")
            .lines()
            .find(|line| line.starts_with("playtime "))
            .ok_or("Falta Simple Playtime Command en fabric-command-artifacts.lock")?;
        let mut playtime = Artifact::parse(playtime_entry)?;
        let amplified_path = format!("mods/{}", amplified.path);
        let playtime_path = format!("mods/{}", playtime.path);
        amplified.path = &amplified_path;
        playtime.path = &playtime_path;

        fs::create_dir_all(instance)?;
        let lock = File::open(instance)?;
        lock.lock()?;
        let existing = self.installed_mods(instance)?;
        let loader = Loader::from_mods(&existing.known);
        if loader != Loader::Fabric {
            return Err(format!(
                "{PROFILE}: la instancia contiene mods del perfil {}",
                loader.profile()
            )
            .into());
        }
        let (_, installed_blocker) = self.resolve_plugins(instance, None, loader)?;
        let configure_blocker = command_blocker || installed_blocker.is_some();
        let config = instance.join(BLOCKER_CONFIG);
        if configure_blocker && config.try_exists()? && !config.is_file() {
            return Err(format!("{} debe ser un archivo", config.display()).into());
        }

        let stage = tempfile::tempdir_in(instance)?;
        let mut hashes = BTreeSet::new();
        for folder in ["mods", "plugins"] {
            fs::create_dir(stage.path().join(folder))?;
            for path in jars(instance, folder)? {
                let source = instance.join(&path).canonicalize()?;
                hashes.insert(checksum(&source)?);
                std::os::unix::fs::symlink(source, stage.path().join(path))?;
            }
        }
        let pending: Vec<_> = [
            &self.mining,
            &amplified,
            &playtime,
            &self.default_announcement,
            &self.simple_join,
        ]
        .into_iter()
        .chain(command_blocker.then_some(&self.blocker))
        .filter(|artifact| !hashes.contains(artifact.hash))
        .collect();
        for artifact in &pending {
            if instance.join(artifact.path).try_exists()? {
                verify(&instance.join(artifact.path), artifact.hash)?;
            }
            artifact.download(&stage.path().join(artifact.path))?;
        }
        if configure_blocker {
            write_blocker_config(stage.path())?;
        }
        self.resolve(stage.path(), None, false)?;

        if configure_blocker {
            write_blocker_config(instance)?;
        }
        for artifact in pending {
            copy_verified_jar(artifact, &stage.path().join(artifact.path), instance)?;
        }
        Ok(())
    }

    pub fn install_neoforge(&self, instance: &Path, command_blocker: bool) -> Result<()> {
        self.install_single_mod(instance, command_blocker, &self.neoforge_clumps)
    }

    pub fn install_forge(&self, instance: &Path, command_blocker: bool) -> Result<()> {
        self.install_single_mod(instance, command_blocker, &self.forge_random_item)
    }

    fn install_single_mod(
        &self,
        instance: &Path,
        command_blocker: bool,
        artifact: &Artifact<'_>,
    ) -> Result<()> {
        let loader = Loader::from_role(artifact.role);
        declare_loader(instance, loader)?;
        let InstalledMods {
            known: found,
            terrain,
            commands,
            code,
            ..
        } = self.installed_mods(instance)?;
        if !terrain.is_empty()
            || !commands.is_empty()
            || !code.is_empty()
            || (!found.is_empty() && !found.contains_key(artifact.role))
        {
            return Err(format!(
                "{}: la instancia ya contiene mods del perfil {}",
                loader.profile(),
                Loader::from_mods(&found).profile()
            )
            .into());
        }
        let plugins = self.resolve_plugins(instance, None, loader)?;
        if !found.contains_key(artifact.role) {
            artifact.install(instance)?;
        }
        self.install_plugins(instance, command_blocker, plugins)
    }

    fn install_plugins(
        &self,
        instance: &Path,
        command_blocker: bool,
        (announcements, blocker): (Vec<PathBuf>, Option<PathBuf>),
    ) -> Result<()> {
        if announcements.is_empty() {
            self.default_announcement.install(instance)?;
        }
        if command_blocker || blocker.is_some() {
            if blocker.is_none() {
                self.blocker.install(instance)?;
            }
            write_blocker_config(instance)?;
        }
        Ok(())
    }

    pub fn install_client(&self, directory: &Path, instance: Option<&Path>) -> Result<Loader> {
        let selected = instance.map(|path| self.installed_mods(path)).transpose()?;
        let loader = selected
            .as_ref()
            .map_or(Loader::Fabric, |mods| Loader::from_mods(&mods.known));
        let wanted: Vec<_> = self
            .content
            .iter()
            .chain([&self.fabric_api])
            .chain(selected.as_ref().and(Some(&self.mining)))
            .filter(|artifact| {
                loader == Loader::Fabric
                    && (artifact.role == self.fabric_api.role
                        || selected
                            .as_ref()
                            .is_none_or(|mods| mods.known.contains_key(artifact.role)))
            })
            .collect();

        fs::create_dir_all(directory)?;
        // Keep the destination inventory and installation under the same lock.
        let lock = File::open(directory)?;
        lock.lock()?;
        let InstalledMods {
            known: found,
            terrain,
            commands,
            code,
            ..
        } = self.installed_mods(directory)?;
        if let Some(path) = terrain
            .first()
            .or_else(|| commands.first())
            .or_else(|| code.first())
        {
            return Err(format!(
                "{}: {} pertenece al perfil del servidor",
                directory.display(),
                path.display()
            )
            .into());
        }
        for (role, path) in &found {
            if (instance.is_some() || Loader::from_role(role) != Loader::Fabric)
                && !wanted.iter().any(|artifact| artifact.role == *role)
            {
                return Err(format!(
                    "{}: {} contiene {} fuera de la selección del cliente. Usa un directorio de juego compatible.",
                    loader.profile(), directory.display(), path.display()
                ).into());
            }
        }
        for artifact in wanted {
            if found.contains_key(artifact.role) {
                continue;
            }
            let source = instance
                .zip(selected.as_ref())
                .and_then(|(instance, mods)| Some(instance.join(mods.known.get(artifact.role)?)));
            match source {
                Some(source) => copy_verified_jar(artifact, &source, directory)?,
                None => artifact.install(directory)?,
            }
        }
        Ok(loader)
    }

    pub fn resolve(
        &self,
        instance: &Path,
        custom_plugin: Option<&str>,
        demo: bool,
    ) -> Result<ContentPlan> {
        let InstalledMods {
            known: mut found,
            terrain,
            commands,
            code,
            runtimes,
            neoforge: neoforge_mods,
        } = self.installed_mods(instance)?;
        let loader = Loader::from_mods(&found);
        if demo && loader != Loader::Fabric {
            return Err(format!(
                "{}: usa el arranque normal para este perfil",
                loader.profile()
            )
            .into());
        }
        let neoforge = found.remove(NEOFORGE_CLUMPS);
        let random_item = found.remove(FORGE_RANDOM_ITEM);
        let mining = found.remove(MINING_DIMENSIONS);
        if demo && (mining.is_some() || !terrain.is_empty()) {
            return Err("Los mods de generación requieren el arranque de un mundo de juego".into());
        }
        let mut take = |role| {
            let path = found.remove(role);
            if demo && path.is_none() {
                return Err(format!("{PROFILE}: falta {role} en mods/"));
            }
            Ok(path)
        };
        let [pot, tech_reborn, clumps] = &self.content;
        let (plugins, command_blocker) = self.resolve_plugins(instance, custom_plugin, loader)?;
        if demo && plugins.is_empty() {
            return Err(format!("{PROFILE}: falta un JAR Bukkit de anuncios en plugins/").into());
        }
        if command_blocker.is_some() && !instance.join(BLOCKER_CONFIG).is_file() {
            return Err(format!("{}: falta {BLOCKER_CONFIG}. Ejecuta prepare-content-aot --command-blocker para prepararlo", loader.profile()).into());
        }
        let pot = take(pot.role)?;
        let tech_reborn = take(tech_reborn.role)?;
        let fabric_clumps = take(clumps.role)?;
        let teleport = found.remove(self.teleport.role);
        let fabric_mods = dependencies::resolve(
            instance,
            [&pot, &tech_reborn, &fabric_clumps, &teleport, &mining]
                .into_iter()
                .filter_map(|path| path.as_deref())
                .chain(
                    // An FML JAR's dependencies are checked by `loader_mods::resolve` below.
                    terrain
                        .iter()
                        .filter(|path| !neoforge_mods.contains(path))
                        .chain(
                            commands
                                .iter()
                                .filter(|path| terrain.binary_search(path).is_err()),
                        )
                        .map(PathBuf::as_path),
                )
                // A code mod with data is already among the terrain JARs.
                .chain(
                    code.iter()
                        .filter(|path| !terrain.contains(path))
                        .map(PathBuf::as_path),
                )
                // A host runtime with data, as Repurposed Structures, is also a terrain JAR.
                .chain(
                    runtimes
                        .values()
                        .filter(|path| !terrain.contains(path))
                        .map(PathBuf::as_path),
                ),
        )?;
        // A Forge or NeoForge instance's mods depend on each other and the platform as their
        // metadata says.
        let declared = declared_loader(instance)?;
        let mut neoforge_code = Vec::new();
        if declared != Loader::Fabric {
            let paths = jars(instance, "mods")?;
            let ordered =
                loader_mods::resolve(instance, declared, paths.iter().map(PathBuf::as_path))?;
            // The compiled NeoForge mods, in load order; a JAR may declare several mods.
            for module in ordered {
                let path = PathBuf::from(&module.source);
                if neoforge_mods.contains(&path) && !neoforge_code.contains(&path) {
                    neoforge_code.push(path);
                }
            }
        }
        let bukkit_code = code_plugins(instance, command_blocker.as_deref())?;
        let minecraft = dependencies::minecraft_version(&fabric_mods)?;
        let mut code = with_nested_libraries(instance, code, &fabric_mods)?;
        if !code.is_empty() {
            code.extend(version_libraries(instance, minecraft)?);
        }
        Ok(ContentPlan {
            loader,
            pot,
            tech_reborn,
            clumps: neoforge.or(fabric_clumps),
            plugins,
            command_blocker,
            fabric_api: found.remove(self.fabric_api.role),
            teleport,
            random_item,
            mining,
            fabric_mods,
            minecraft,
            terrain,
            commands,
            code,
            world_portal: runtimes.get("worldportal").cloned(),
            dimension_fixer: runtimes.get("dimensionfixer").cloned(),
            neoforge_code,
            forge: declared == Loader::Forge,
            bukkit_code,
        })
    }

    fn installed_mods(&self, instance: &Path) -> Result<InstalledMods> {
        let declared = check_loaders(instance)?;
        let mut neoforge = Vec::new();
        pumpkin_hybrid_compat::worldgen::jigsaw_resources::configure_pools(&instance.join("mods"));
        let mut found = BTreeMap::new();
        let mut terrain = Vec::new();
        let mut commands = Vec::new();
        let mut code = Vec::new();
        let mut sources = BTreeMap::new();
        let mut biome_carvers = Vec::new();
        let mut resource_references = Vec::new();
        let mut noise = NoiseRegistry::default();
        let mut functions = FunctionPack::default();
        let mut noise_dimensions = Vec::new();
        let mut runtimes = BTreeMap::new();
        for path in jars(instance, "mods")? {
            let hash = checksum(&instance.join(&path))?;
            if let Some(role) = pumpkin_hybrid_compat::worldgen::host_runtime(&hash) {
                runtimes.insert(role, path.clone());
                // Its code runs natively; its data loads as any data JAR's.
                if role != "repurposed_structures" {
                    continue;
                }
            }
            // Fabric Loader leaves client mods inactive on a server, and the host is the
            // Fabric API of every version.
            if let Some(metadata) = fabric_metadata(&instance.join(&path))
                && (metadata["environment"] == "client"
                    || (metadata["id"] == "fabric-api" && hash != self.fabric_api.hash))
            {
                println!("{}: inactivo en el servidor", path.display());
                continue;
            }
            let artifact = self
                .content
                .iter()
                .chain([
                    &self.fabric_api,
                    &self.teleport,
                    &self.mining,
                    &self.neoforge_clumps,
                    &self.forge_random_item,
                ])
                .find(|artifact| artifact.hash == hash);
            let Some(artifact) = artifact else {
                // A NeoForge or Forge mod runs compiled, from its `@Mod` classes and event bus.
                if matches!(declared, Loader::NeoForge | Loader::Forge)
                    && jar_loaders(&instance.join(&path))?.contains(&declared)
                {
                    // Its data (loot tables, tags, recipes) loads as a data-only JAR's.
                    if fabric_code_mod_data(&instance.join(&path))
                        .map_err(|error| format!("{PROFILE}: {}: {error}", path.display()))?
                        .is_some()
                    {
                        terrain.push(path.clone());
                    }
                    neoforge.push(path);
                    continue;
                }
                // A code mod with data, as XP Tome's recipe: its code runs compiled and its data
                // loads as a data-only JAR's.
                let mut code_with_data = false;
                // A host runtime's code is the host's: only its data is read.
                let hosted = runtimes.values().any(|hosted| *hosted == path);
                let mut worldgen = match fabric_worldgen(&instance.join(&path)) {
                    Ok(worldgen) => worldgen,
                    Err(_) if hosted => {
                        fabric_code_mod_data(&instance.join(&path))
                            .map_err(|error| format!("{PROFILE}: {}: {error}", path.display()))?
                    }
                    Err(error) => {
                        match pumpkin_hybrid_compat::aot::verify_code_mod(&instance.join(&path)) {
                            Ok(true) => {}
                            Ok(false) => {
                                return Err(
                                    format!("{PROFILE}: {}: {error}", path.display()).into()
                                );
                            }
                            Err(code_error) => {
                                return Err(format!(
                                    "{PROFILE}: {}: {error}; código: {code_error}",
                                    path.display()
                                )
                                .into());
                            }
                        }
                        code_with_data = true;
                        fabric_code_mod_data(&instance.join(&path))
                            .map_err(|error| format!("{PROFILE}: {}: {error}", path.display()))?
                    }
                };
                let registrations = match &mut worldgen {
                    Some(resources) => std::mem::take(&mut resources.commands),
                    None => match inspect_fabric_commands(&instance.join(&path)) {
                        Ok(found) => found.unwrap_or_default(),
                        // A mod with code the command translator does not take may be a code
                        // mod, whose commands the host registers from its compiled code.
                        Err(error) => {
                            match pumpkin_hybrid_compat::aot::verify_code_mod(&instance.join(&path))
                            {
                                Ok(true) => {
                                    code.push(path);
                                    continue;
                                }
                                Ok(false) => {
                                    return Err(
                                        format!("{PROFILE}: {}: {error}", path.display()).into()
                                    );
                                }
                                Err(code_error) => {
                                    return Err(format!(
                                        "{PROFILE}: {}: {code_error}",
                                        path.display()
                                    )
                                    .into());
                                }
                            }
                        }
                    },
                };
                let has_commands = !registrations.is_empty();
                if has_commands {
                    let mut registrations = registrations;
                    registrations.dedup_by(|next, previous| next.command == previous.command);
                    for registration in registrations {
                        if let Some(previous) =
                            sources.insert(("comando", registration.command.clone()), path.clone())
                        {
                            return Err(format!(
                                "{PROFILE}: el comando /{} se repite en {} y {}",
                                registration.command,
                                previous.display(),
                                path.display()
                            )
                            .into());
                        }
                    }
                    commands.push(path.clone());
                }
                if let Some(worldgen) = worldgen {
                    functions
                        .extend(worldgen.functions)
                        .map_err(|error| format!("{PROFILE}: {}: {error}", path.display()))?;
                    noise
                        .extend(worldgen.noise)
                        .map_err(|error| format!("{PROFILE}: {}: {error}", path.display()))?;
                    noise_dimensions.extend(worldgen.dimensions.iter().map(|dimension| {
                        (
                            dimension.name.clone(),
                            dimension.noise_settings().map(str::to_owned),
                        )
                    }));
                    biome_carvers.extend(
                        worldgen
                            .biomes
                            .iter()
                            .filter(|biome| !biome.carvers.is_empty())
                            .map(|biome| (path.clone(), biome.name.clone(), biome.carvers.clone())),
                    );
                    let mut record_reference = |owner: &str, kind, target: &str| {
                        if !target.starts_with("minecraft:") {
                            resource_references.push((
                                path.clone(),
                                owner.to_owned(),
                                kind,
                                target.to_owned(),
                            ));
                        }
                    };
                    for entry in &worldgen.placed_features {
                        entry.definition.visit_references(&mut |kind, target| {
                            record_reference(&entry.name, kind, target);
                        });
                    }
                    for (id, entry) in &worldgen.configured_features {
                        entry.definition.visit_references(&mut |kind, target| {
                            record_reference(id, kind, target);
                        });
                    }
                    for (id, structure) in &worldgen.structures {
                        if let Some(pool) = structure.start_pool() {
                            record_reference(id, "template_pool", pool);
                        }
                    }
                    for set in &worldgen.structure_sets {
                        for structure in &set.structures {
                            if structure.structure.contains(':') {
                                record_reference(&set.name, "structure", &structure.structure);
                            }
                        }
                    }
                    for (id, pool) in &worldgen.template_pools {
                        pool.visit_references(&mut |kind, target| {
                            // Vanilla places a missing pool template as an empty one.
                            if kind != "structure_template" {
                                record_reference(id, kind, target);
                            }
                        });
                    }
                    for dimension in &worldgen.dimensions {
                        record_reference(&dimension.name, "dimension_type", &dimension.type_name);
                    }
                    // Vanilla parses every dimension type, used or not, and needs its tag and clock.
                    let types = worldgen.standalone_dimension_types.iter().chain(
                        worldgen.dimensions.iter().filter_map(|dimension| {
                            Some((&dimension.type_name, dimension.properties.as_ref()?))
                        }),
                    );
                    for (id, properties) in types {
                        let tag = properties.infiniburn.trim_start_matches('#');
                        record_reference(id, "block_tag", tag);
                        if let Some(clock) = &properties.default_clock {
                            record_reference(id, "world_clock", clock);
                        }
                    }
                    for biome in &worldgen.biomes {
                        for feature in biome.features.iter().flatten() {
                            if feature.contains(':') && !feature.starts_with("minecraft:") {
                                resource_references.push((
                                    path.clone(),
                                    biome.name.clone(),
                                    "placed_feature",
                                    feature.clone(),
                                ));
                            }
                        }
                    }
                    let keys = worldgen
                        .placed_features
                        .into_iter()
                        .map(|feature| ("placed_feature", feature.name))
                        .chain(
                            worldgen
                                .configured_features
                                .into_keys()
                                .map(|key| ("feature", key)),
                        )
                        .chain(
                            worldgen
                                .biomes
                                .into_iter()
                                .map(|biome| ("biome", biome.name)),
                        )
                        .chain(worldgen.carvers.into_keys().map(|key| ("carver", key)))
                        .chain(
                            worldgen
                                .loot_tables
                                .into_keys()
                                .map(|key| ("loot_table", key)),
                        )
                        .chain(worldgen.recipes.into_keys().map(|key| ("recipe", key)))
                        .chain(
                            worldgen
                                .item_modifiers
                                .into_keys()
                                .map(|id| ("item_modifier", id)),
                        )
                        .chain(
                            worldgen
                                .block_tags
                                .into_iter()
                                .map(|tag| ("block_tag", tag.name)),
                        )
                        .chain(
                            worldgen
                                .world_clocks
                                .into_keys()
                                .map(|id| ("world_clock", id)),
                        )
                        .chain(worldgen.timelines.into_keys().map(|id| ("timeline", id)))
                        .chain(
                            worldgen
                                .damage_types
                                .into_keys()
                                .map(|id| ("damage_type", id)),
                        )
                        .chain(worldgen.dialogs.into_keys().map(|id| ("dialog", id)))
                        .chain(worldgen.predicates.into_keys().map(|id| ("predicate", id)))
                        .chain(
                            worldgen
                                .filament_blocks
                                .into_values()
                                .map(|block| ("block", block.id)),
                        )
                        .chain(
                            worldgen
                                .filament_entities
                                .into_keys()
                                .map(|id| ("entity_type", id)),
                        )
                        .chain(worldgen.filament_items.into_keys().map(|id| ("item", id)))
                        .chain(
                            worldgen
                                .filament_models
                                .into_keys()
                                .map(|id| ("filament_model", id)),
                        )
                        .chain(
                            worldgen
                                .structure_sets
                                .into_iter()
                                .map(|set| ("structure_set", set.name)),
                        )
                        .chain(
                            worldgen
                                .structure_templates
                                .into_keys()
                                .map(|id| ("structure_template", id)),
                        )
                        .chain(
                            worldgen
                                .processor_lists
                                .into_keys()
                                .map(|id| ("processor_list", id)),
                        )
                        .chain(worldgen.structures.into_keys().map(|id| ("structure", id)))
                        .chain(
                            worldgen
                                .template_pools
                                .into_keys()
                                .map(|id| ("template_pool", id)),
                        )
                        .chain(
                            worldgen
                                .advancements
                                .into_keys()
                                .map(|id| ("advancement", id)),
                        )
                        .chain(
                            worldgen
                                .dimension_heights
                                .into_keys()
                                .map(|id| ("dimension_type", id)),
                        )
                        .chain(
                            worldgen
                                .standalone_dimension_types
                                .into_keys()
                                .map(|id| ("dimension_type", id)),
                        )
                        .chain(worldgen.dimensions.into_iter().flat_map(|dimension| {
                            [
                                Some(("dimension", dimension.name)),
                                dimension
                                    .properties
                                    .is_some()
                                    .then_some(("dimension_type", dimension.type_name)),
                            ]
                            .into_iter()
                            .flatten()
                        }));
                    for (kind, key) in keys {
                        // Tags from several JARs merge in vanilla.
                        if let Some(previous) = sources.insert((kind, key.clone()), path.clone())
                            && kind != "block_tag"
                        {
                            return Err(format!(
                                "{PROFILE}: {kind} {key} se repite en {} y {}",
                                previous.display(),
                                path.display()
                            )
                            .into());
                        }
                    }
                    if code_with_data {
                        code.push(path.clone());
                    }
                    terrain.push(path);
                    continue;
                }
                if has_commands {
                    continue;
                }
                if pumpkin_hybrid_compat::aot::verify_code_mod(&instance.join(&path))
                    .map_err(|error| format!("{PROFILE}: {}: {error}", path.display()))?
                {
                    code.push(path);
                    continue;
                }
                let actual =
                    describe_mod(&instance.join(&path)).unwrap_or_else(|error| error.to_string());
                return Err(format!(
                    "{PROFILE}: {}: {actual}. SHA-256 fuera del perfil",
                    path.display()
                )
                .into());
            };
            if let Some(previous) = found.insert(artifact.role, path.clone()) {
                return Err(format!(
                    "{PROFILE}: {} duplicado en {} y {}",
                    artifact.role,
                    previous.display(),
                    path.display()
                )
                .into());
            }
        }
        for (path, biome, carvers) in biome_carvers {
            for id in carvers {
                if BuiltinCarver::from_id(&id).is_none()
                    && !sources.contains_key(&("carver", id.clone()))
                {
                    return Err(format!(
                        "{PROFILE}: {}: bioma {biome} requiere el carver {id}",
                        path.display()
                    )
                    .into());
                }
            }
        }
        for (path, owner, kind, target) in resource_references {
            if !sources.contains_key(&(kind, target.clone())) {
                return Err(format!(
                    "{PROFILE}: {}: {owner} requiere {kind} {target}",
                    path.display()
                )
                .into());
            }
        }
        functions
            .resolve_tags()
            .map_err(|error| format!("{PROFILE}: {error}"))?;
        noise
            .with_vanilla_overworld()
            .map_err(|error| format!("{PROFILE}: {error}"))?;
        noise
            .validate_dimensions(
                noise_dimensions
                    .iter()
                    .map(|(name, settings)| (name.as_str(), settings.as_deref())),
            )
            .and_then(|()| noise.validate())
            .map_err(|error| format!("{PROFILE}: {error}"))?;
        let mixed =
            found.len() > 1 || !terrain.is_empty() || !commands.is_empty() || !code.is_empty();
        if found.contains_key(FORGE_RANDOM_ITEM) && mixed {
            return Err("Una instancia de Minecraft 26.3 requiere un solo cargador. Se encontraron JAR de Forge y otro cargador en mods/".into());
        }
        if found.contains_key(NEOFORGE_CLUMPS) && mixed {
            return Err("Una instancia de Minecraft 26.3 requiere un solo cargador. Se encontraron JAR de Fabric y NeoForge en mods/".into());
        }
        if runtimes.contains_key("architectury") {
            for path in jars(instance, "mods")? {
                if !runtimes.values().any(|runtime| *runtime == path)
                    && uses_architectury(&instance.join(&path))?
                {
                    return Err(format!(
                        "{PROFILE}: {}: usa la API de Architectury, fuera del perfil",
                        path.display()
                    )
                    .into());
                }
            }
        }
        Ok(InstalledMods {
            known: found,
            terrain,
            commands,
            code,
            runtimes,
            neoforge,
        })
    }

    fn resolve_plugins(
        &self,
        instance: &Path,
        explicit: Option<&str>,
        loader: Loader,
    ) -> Result<(Vec<PathBuf>, Option<PathBuf>)> {
        let profile = loader.profile();
        let mut plugins = Vec::new();
        let mut blocker = None;
        for path in jars(instance, "plugins")? {
            let hash = checksum(&instance.join(&path))?;
            if hash == self.blocker.hash {
                if let Some(previous) = blocker.replace(path.clone()) {
                    return Err(format!(
                        "{profile}: CommandBlocker duplicado en {} y {}",
                        Path::display(&previous),
                        path.display()
                    )
                    .into());
                }
            } else if explicit.is_none() {
                plugins.push(path);
            }
        }
        if let Some(path) = explicit {
            let path = PathBuf::from(path);
            if !instance.join(&path).is_file() {
                return Err(format!(
                    "{profile}: {} debe ser un archivo JAR de plugin",
                    path.display()
                )
                .into());
            }
            plugins.push(path);
        }
        let mut names = BTreeMap::new();
        if let Some(path) = &blocker {
            names.insert("commandblocker".to_owned(), path);
        }
        // A plugin the profile does not take runs compiled whole (`code_plugins`).
        plugins.retain(|path| {
            inspect_bukkit(&instance.join(path)).is_ok()
                || crate::aot::PluginDescriptor::read(&instance.join(path)).is_err()
        });
        for path in &plugins {
            let plugin = inspect_bukkit(&instance.join(path))
                .map_err(|error| format!("{profile}: {}: {error}", path.display()))?;
            if let Some(previous) = names.insert(plugin.name.to_ascii_lowercase(), path) {
                return Err(format!(
                    "{profile}: plugin Bukkit {} duplicado en {} y {}",
                    plugin.name,
                    previous.display(),
                    path.display()
                )
                .into());
            }
        }
        Ok((plugins, blocker))
    }
}

/// The plugins of `plugins/` that run compiled whole: a valid `plugin.yml` the announcement
/// profile does not take. A missing dependency or a later `api-version` is an error naming it.
/// `pilot`, the CommandBlocker JAR that its own pilot runs, is not one of them.
fn code_plugins(instance: &Path, pilot: Option<&Path>) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut descriptors = Vec::new();
    for path in jars(instance, "plugins")? {
        let jar = instance.join(&path);
        if inspect_bukkit(&jar).is_ok() || pilot == Some(path.as_path()) {
            continue;
        }
        if let Ok(descriptor) = crate::aot::PluginDescriptor::read(&jar) {
            descriptors.push(descriptor);
            found.push(jar);
        }
    }
    // A hard dependency that no plugin of the folder provides, by the JAR that asks for it.
    for (descriptor, jar) in descriptors.iter().zip(&found) {
        for name in &descriptor.depend {
            if !descriptors.iter().any(|other| other.name.eq_ignore_ascii_case(name)) {
                return Err(format!(
                    "{}: el plugin {} depende de {name}, que no está en plugins/",
                    jar.display(),
                    descriptor.name
                )
                .into());
            }
        }
    }
    crate::aot::bukkit_load_order(&descriptors)?;
    Ok(found)
}

fn write_blocker_config(instance: &Path) -> Result<()> {
    let config = instance.join(BLOCKER_CONFIG);
    fs::create_dir_all(
        config
            .parent()
            .ok_or("Ruta de configuración de CommandBlocker inválida")?,
    )?;
    write_default(
        &config,
        "Mode: BLACKLIST\nCommands:\n  - /msg\n  - /tell\n  - /w\nMessage: \"CommandBlocker blocked that command.\"\n",
    )?;
    Ok(())
}

fn copy_verified_jar(artifact: &Artifact<'_>, source: &Path, directory: &Path) -> Result<()> {
    let destination = directory.join(artifact.path);
    let parent = destination.parent().ok_or("Ruta de JAR sin directorio")?;
    fs::create_dir_all(parent)?;
    let mut staging = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(&mut File::open(source)?, staging.as_file_mut())?;
    if checksum(staging.path())? != artifact.hash {
        return Err(format!("SHA-256 incorrecto al copiar {}", source.display()).into());
    }
    match staging.persist_noclobber(&destination) {
        Ok(_) => println!("Instalado {}", destination.display()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            return verify(&destination, artifact.hash);
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// The Fabric descriptor of a JAR, when it has a readable one.
fn fabric_metadata(path: &Path) -> Option<serde_json::Value> {
    let mut archive = zip::ZipArchive::new(JarReader::open(path).ok()?).ok()?;
    read_fabric_metadata(&mut archive).ok()
}

fn jars(instance: &Path, folder: &str) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let directory = instance.join(folder);
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(paths),
        Err(error) => return Err(format!("{}: {error}", directory.display()).into()),
    };
    for entry in entries {
        let entry = entry?;
        let path = Path::new(folder).join(entry.file_name());
        if !path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("jar"))
            || entry.file_type()?.is_dir()
        {
            continue;
        }
        if !entry.path().is_file() {
            return Err(format!("{} debe ser un archivo JAR", path.display()).into());
        }
        paths.push(path);
    }
    paths.sort();
    if folder == "mods" {
        let mut names = None;
        for path in &mut paths {
            if let Some(remapped) = remapped(instance, path, &mut names)? {
                *path = remapped;
            }
        }
    }
    Ok(paths)
}

/// The active JARs nested in the code mods (Fabric's `jars`, as the dependency resolver chose
/// them) join the code group, extracted once under `.aot-cache/nested` as Fabric Loader
/// extracts them into its cache. `verify_code_mod` took them as libraries.
fn with_nested_libraries(
    instance: &Path,
    mut code: Vec<PathBuf>,
    mods: &[dependencies::Mod],
) -> Result<Vec<PathBuf>> {
    let active: BTreeSet<[u8; 32]> = mods
        .iter()
        .filter_map(dependencies::Mod::nested_sha256)
        .collect();
    if active.is_empty() {
        return Ok(code);
    }
    let mut extracted = BTreeSet::new();
    let mut names = None;
    let mut nested = Vec::new();
    for jar in &code {
        let archive = ZipArchive::new(JarReader::open(&instance.join(jar))?)?;
        extract_nested(instance, archive, &active, &mut extracted, &mut names, &mut nested)
            .map_err(|error| format!("{}: {error}", jar.display()))?;
    }
    code.extend(nested);
    Ok(code)
}

fn extract_nested(
    instance: &Path,
    mut archive: ZipArchive<impl io::Read + io::Seek>,
    active: &BTreeSet<[u8; 32]>,
    extracted: &mut BTreeSet<[u8; 32]>,
    names: &mut Option<pumpkin_hybrid_compat::remap::Names>,
    out: &mut Vec<PathBuf>,
) -> Result<()> {
    use sha2::Digest;
    let metadata: serde_json::Value = read_fabric_metadata(&mut archive)?;
    for file in metadata["jars"].as_array().into_iter().flatten() {
        let file = file["file"].as_str().ok_or("fabric.mod.json: jars sin file")?;
        let mut bytes = Vec::new();
        archive.by_name(file)?.read_to_end(&mut bytes)?;
        let sha256: [u8; 32] = sha2::Sha256::digest(&bytes).into();
        if active.contains(&sha256) && extracted.insert(sha256) {
            let hex: String = sha256[..6].iter().map(|byte| format!("{byte:02x}")).collect();
            let name = Path::new(file).file_name().ok_or("JAR anidado sin nombre")?;
            let path = Path::new(".aot-cache/nested")
                .join(format!("{hex}-{}", name.to_string_lossy()));
            if !instance.join(&path).is_file() {
                fs::create_dir_all(instance.join(".aot-cache/nested"))?;
                fs::write(instance.join(&path), &bytes)?;
            }
            out.push(remapped(instance, &path, names)?.unwrap_or(path));
        }
        extract_nested(
            instance,
            ZipArchive::new(io::Cursor::new(bytes))?,
            active,
            extracted,
            names,
            out,
        )
        .map_err(|error| format!("{file}!/{error}"))?;
    }
    Ok(())
}

/// A Fabric JAR built for 1.21.1 is read through its copy with Mojang's names, which the launcher
/// writes once under `.aot-cache/remapped`, as Fabric Loader remaps a mod once into its cache.
/// The mappings `mappings-artifacts.lock` names `role`, installed in the instance: the tiny
/// file of an intermediary JAR, or Mojang's ProGuard text.
fn mapping(instance: &Path, role: &str) -> Result<String> {
    let line = include_str!("../mappings-artifacts.lock")
        .lines()
        .find(|line| line.split_whitespace().next() == Some(role))
        .ok_or_else(|| format!("mappings-artifacts.lock: falta {role}"))?;
    let artifact = Artifact::parse(line)?;
    artifact.install(instance)?;
    let path = instance.join(artifact.path);
    let mut text = String::new();
    if artifact.path.ends_with(".jar") {
        ZipArchive::new(File::open(path)?)?
            .by_name("mappings/mappings.tiny")?
            .read_to_string(&mut text)?;
    } else {
        text = fs::read_to_string(path)?;
    }
    Ok(text)
}

/// The host serves Minecraft by the names of its own version. A 1.21.1 instance's code calls
/// 1.21.1's, so the host reads their bridge to 1.21.11's names, which 26.3 keeps
/// (`remap::ApiBridge`), from `.aot-cache/api/<release>.tsv`. None for 26.3.
// shortcut: 1.21.1 is the only other release with mappings in the lock; add a release's two
// mappings there to bridge it.
pub(crate) fn api_bridge(instance: &Path, release: &str) -> Result<Option<PathBuf>> {
    if release != "1.21.1" {
        return Ok(None);
    }
    let path = instance.join(".aot-cache/api/1.21.1.tsv");
    if !path.is_file() {
        let bridge = pumpkin_hybrid_compat::remap::ApiBridge::load(
            (&mapping(instance, "intermediary-1.21.1")?, &mapping(instance, "mojang-1.21.1")?),
            (&mapping(instance, "intermediary-1.21.11")?, &mapping(instance, "mojang-1.21.11")?),
        )?;
        fs::create_dir_all(instance.join(".aot-cache/api"))?;
        fs::write(&path, bridge.to_tsv())?;
    }
    Ok(Some(path))
}

/// The libraries of an older version's server that its mods' code compiles with, as a nested
/// library does: those the frontend models for 26.3 only as the configs of 26.3's mods use
/// them. Gson 2.10.1 of 1.21.1, which Cobblemon's data loading uses in full. Taken from the
/// version's official server (`mappings-artifacts.lock`), each checked against the SHA-256 its
/// `META-INF/libraries.list` gives, into `.aot-cache/libraries/`.
// shortcut: 1.21.1 only, as `api_bridge`; a version's libraries go here with its server.
const VERSION_LIBRARIES: [&str; 1] = ["com/google/code/gson/gson/"];

fn version_libraries(instance: &Path, release: &str) -> Result<Vec<PathBuf>> {
    use sha2::Digest;
    if release != "1.21.1" {
        return Ok(Vec::new());
    }
    let line = include_str!("../mappings-artifacts.lock")
        .lines()
        .find(|line| line.split_whitespace().next() == Some("server-1.21.1"))
        .ok_or("mappings-artifacts.lock: falta server-1.21.1")?;
    let server = Artifact::parse(line)?;
    let mut found = Vec::new();
    let mut archive: Option<ZipArchive<File>> = None;
    let mut list = String::new();
    for wanted in VERSION_LIBRARIES {
        if list.is_empty() {
            server.install(instance)?;
            let mut opened = ZipArchive::new(File::open(instance.join(server.path))?)?;
            opened.by_name("META-INF/libraries.list")?.read_to_string(&mut list)?;
            archive = Some(opened);
        }
        let (hash, path) = list
            .lines()
            .filter_map(|line| {
                let fields: Vec<&str> = line.split('\t').collect();
                Some((*fields.first()?, *fields.get(2)?))
            })
            .find(|(_, path)| path.starts_with(wanted))
            .ok_or_else(|| format!("{}: sin la biblioteca {wanted}", server.path))?;
        let name = Path::new(path).file_name().ok_or("biblioteca sin nombre")?;
        let target = Path::new(".aot-cache/libraries").join(name);
        if !instance.join(&target).is_file() {
            let mut bytes = Vec::new();
            archive
                .as_mut()
                .ok_or("servidor sin abrir")?
                .by_name(&format!("META-INF/libraries/{path}"))?
                .read_to_end(&mut bytes)?;
            let digest: String = sha2::Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
            if digest != hash {
                return Err(format!("{path}: SHA-256 {digest}, se esperaba {hash}").into());
            }
            fs::create_dir_all(instance.join(".aot-cache/libraries"))?;
            fs::write(instance.join(&target), bytes)?;
        }
        found.push(target);
    }
    Ok(found)
}

fn remapped(
    instance: &Path,
    path: &Path,
    names: &mut Option<pumpkin_hybrid_compat::remap::Names>,
) -> Result<Option<PathBuf>> {
    let source = instance.join(path);
    let mut archive = ZipArchive::new(JarReader::open(&source)?)?;
    if !pumpkin_hybrid_compat::remap::is_intermediary(&mut archive) {
        return Ok(None);
    }
    let hash = checksum(&source)?;
    let file_name = path.file_name().ok_or("JAR sin nombre")?.to_string_lossy();
    let remapped = Path::new(".aot-cache/remapped").join(format!("{}-{file_name}", &hash[..12]));
    if instance.join(&remapped).is_file() {
        return Ok(Some(remapped));
    }
    if names.is_none() {
        *names = Some(pumpkin_hybrid_compat::remap::Names::load(
            &mapping(instance, "intermediary-1.21.1")?,
            &mapping(instance, "mojang-1.21.1")?,
        )?);
    }
    fs::create_dir_all(instance.join(".aot-cache/remapped"))?;
    let names = names.as_ref().ok_or("mapeos sin cargar")?;
    pumpkin_hybrid_compat::remap::remap_jar(&source, &instance.join(&remapped), names)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    println!("{}: nombres de Minecraft 1.21.1 traducidos", path.display());
    Ok(Some(remapped))
}

pub(crate) fn inspect_fabric_dependencies(instance: &Path) -> Result<Vec<dependencies::Mod>> {
    let profile = ContentProfile::load()?;
    let mut installed = Vec::new();
    for path in jars(instance, "mods")? {
        if checksum(&instance.join(&path))? != profile.fabric_api.hash {
            installed.push(path);
        }
    }
    dependencies::resolve(instance, installed.iter().map(PathBuf::as_path))
}

/// The Forge or NeoForge mods of an instance that declares one of them, checked against each
/// other and the platform, in load order; the loader is the declared one.
pub(crate) fn inspect_loader_dependencies(
    instance: &Path,
) -> Result<(Loader, Vec<loader_mods::LoaderMod>)> {
    let loader = check_loaders(instance)?;
    if loader == Loader::Fabric {
        return Err(format!(
            "{}: la instancia declara Fabric; usa check-fabric-dependencies",
            instance.display()
        )
        .into());
    }
    let paths = jars(instance, "mods")?;
    let mods = loader_mods::resolve(instance, loader, paths.iter().map(PathBuf::as_path))?;
    Ok((loader, mods))
}

/// Whether a class of the JAR names an Architectury class: a mod that only declares the
/// dependency, as Flat Savanna, has none.
fn uses_architectury(path: &Path) -> Result<bool> {
    let mut archive = ZipArchive::new(JarReader::open(path)?)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if !entry.name().ends_with(".class") {
            continue;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        if bytes
            .windows(b"dev/architectury/".len())
            .any(|window| window == b"dev/architectury/")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Deserialize)]
struct FabricIdentity {
    id: String,
    version: String,
}

fn describe_mod(path: &Path) -> Result<String> {
    let mut archive = ZipArchive::new(JarReader::open(path)?)?;
    if archive.file_names().any(|name| name == "fabric.mod.json") {
        let identity: FabricIdentity = read_fabric_metadata(&mut archive)?;
        return Ok(format!(
            "mod Fabric {:?} (versión {:?})",
            identity.id, identity.version
        ));
    }
    if archive
        .file_names()
        .any(|name| name == "META-INF/neoforge.mods.toml")
    {
        return Ok("JAR de NeoForge".into());
    }
    if archive
        .file_names()
        .any(|name| name == "META-INF/mods.toml")
    {
        return Ok("JAR de Forge".into());
    }
    Ok("JAR sin metadatos Fabric, NeoForge o Forge".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// A JAR with only the metadata files `names`.
    fn metadata_jar(path: &Path, names: &[&str]) {
        let mut jar = zip::ZipWriter::new(File::create(path).unwrap());
        for name in names {
            jar.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            jar.write_all(b"{}").unwrap();
        }
        jar.finish().unwrap();
    }

    #[test]
    fn the_instance_declares_its_loader_and_refuses_other_loaders_jars() {
        let scratch = tempfile::tempdir().unwrap();
        let instance = scratch.path();
        fs::create_dir_all(instance.join("mods")).unwrap();
        // No pumpkin.toml, or one without [mods] loader: Fabric.
        assert_eq!(declared_loader(instance).unwrap(), Loader::Fabric);
        fs::write(instance.join("pumpkin.toml"), "seed = \"1\"\n").unwrap();
        assert_eq!(declared_loader(instance).unwrap(), Loader::Fabric);

        metadata_jar(&instance.join("mods/fabric.jar"), &["fabric.mod.json"]);
        metadata_jar(&instance.join("mods/library.jar"), &["a/B.class"]);
        metadata_jar(
            &instance.join("mods/both.jar"),
            &["fabric.mod.json", "META-INF/neoforge.mods.toml"],
        );
        assert_eq!(check_loaders(instance).unwrap(), Loader::Fabric);

        metadata_jar(&instance.join("mods/neo.jar"), &["META-INF/neoforge.mods.toml"]);
        let error = check_loaders(instance).unwrap_err().to_string();
        assert!(
            error.contains("mods/neo.jar") && error.contains("JAR de NeoForge") && error.contains("declara Fabric"),
            "{error}"
        );

        // Declaring NeoForge: the Fabric-only JAR is the one refused now, and nothing is written.
        let before = fs::read_to_string(instance.join("pumpkin.toml")).unwrap();
        let error = declare_loader(instance, Loader::NeoForge).unwrap_err().to_string();
        assert!(error.contains("mods/fabric.jar") && error.contains("declara NeoForge"), "{error}");
        assert_eq!(fs::read_to_string(instance.join("pumpkin.toml")).unwrap(), before);

        fs::remove_file(instance.join("mods/fabric.jar")).unwrap();
        declare_loader(instance, Loader::NeoForge).unwrap();
        let text = fs::read_to_string(instance.join("pumpkin.toml")).unwrap();
        assert!(text.starts_with("seed = \"1\"\n") && text.contains("[mods]\nloader = \"neoforge\""), "{text}");
        assert_eq!(check_loaders(instance).unwrap(), Loader::NeoForge);
        // Declaring it again is fine; another loader is refused.
        declare_loader(instance, Loader::NeoForge).unwrap();
        assert!(declare_loader(instance, Loader::Forge).unwrap_err().to_string().contains("declara NeoForge"));

        fs::write(instance.join("pumpkin.toml"), "[mods]\nloader = \"quilt\"\n").unwrap();
        assert!(declared_loader(instance).unwrap_err().to_string().contains("\"fabric\", \"forge\" o \"neoforge\""));
        fs::write(instance.join("pumpkin.toml"), "[mods]\n").unwrap();
        assert!(declare_loader(instance, Loader::Forge).unwrap_err().to_string().contains("añade loader = \"forge\""));
    }

    #[test]
    #[ignore = "set PUMPKIN_FABRIC_COMMAND_FIXTURES to the output of fabric_commands.py"]
    fn loads_unlisted_fabric_commands_with_dependency_resolution() {
        let source = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_COMMAND_FIXTURES").unwrap());
        let instance = tempfile::tempdir().unwrap();
        let directory = instance.path().join("mods");
        fs::create_dir(&directory).unwrap();
        fs::copy(source.join("seedling.jar"), directory.join("a.jar")).unwrap();
        fs::copy(source.join("caldera.jar"), directory.join("b.jar")).unwrap();
        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(instance.path(), None, false).unwrap();
        assert_eq!(
            plan.commands,
            [Path::new("mods/a.jar"), Path::new("mods/b.jar")]
        );
        assert_eq!(
            plan.fabric_mods
                .iter()
                .map(|module| module.id.as_str())
                .collect::<Vec<_>>(),
            ["caldera", "seedling"]
        );
        fs::copy(source.join("seedling.jar"), directory.join("c.jar")).unwrap();
        let error = profile
            .resolve(instance.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("comando /atlasnote se repite"), "{error}");
        assert!(!instance.path().join(".aot-cache").exists());

        fs::remove_file(directory.join("c.jar")).unwrap();
        fs::copy(source.join("command_bundle.jar"), directory.join("c.jar")).unwrap();
        let plan = profile.resolve(instance.path(), None, false).unwrap();
        assert_eq!(plan.commands.len(), 3);
        fs::copy(source.join("echo_collision.jar"), directory.join("d.jar")).unwrap();
        let error = profile
            .resolve(instance.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("comando /bundleecho se repite en mods/c.jar y mods/d.jar"),
            "{error}"
        );
        assert!(!instance.path().join(".aot-cache").exists());

        fs::copy(source.join("command_tree.jar"), directory.join("d.jar")).unwrap();
        let plan = profile.resolve(instance.path(), None, false).unwrap();
        assert_eq!(plan.commands.len(), 4);
        fs::remove_file(directory.join("c.jar")).unwrap();
        fs::copy(source.join("tree_collision.jar"), directory.join("e.jar")).unwrap();
        let error = profile
            .resolve(instance.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("comando /branchtree se repite en mods/d.jar y mods/e.jar"),
            "{error}"
        );
    }

    #[test]
    fn discovers_vegetation_patches_with_inline_columns() {
        let instance = tempfile::tempdir().unwrap();
        let mods = instance.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let feature_path = "data/example/worldgen/feature/patch.json";
        let patch = r##"{
            "type":"minecraft:vegetation_patch","surface":"floor","depth":2,
            "vertical_range":32,"extra_bottom_block_chance":0.5,"extra_edge_column_chance":0.5,
            "vegetation_chance":1,"xz_radius":3,"replaceable":"#minecraft:base_stone_overworld",
            "ground_state":{"type":"minecraft:weighted","entries":[
                {"weight":8,"data":{"id":"minecraft:amethyst_block"}},
                {"weight":1,"data":{"id":"minecraft:crying_obsidian"}}]},
            "vegetation_feature":{"feature":{"type":"minecraft:block_column","direction":"up",
                "allowed_placement":{"type":"minecraft:matching_blocks","blocks":["minecraft:air"]},
                "prioritize_tip":true,"layers":[{"height":{"type":"minecraft:weighted_list",
                    "distribution":[{"weight":1,"data":2}]},"provider":{"type":"minecraft:simple",
                    "state":{"id":"minecraft:amethyst_block"}}}]},"placement":[]}
        }"##;
        let jar = mods.join("plants.jar");
        let write = |patch: &str| {
            let mut archive = zip::ZipWriter::new(File::create(&jar).unwrap());
            for (path, data) in [
                (
                    "fabric.mod.json",
                    r#"{"schemaVersion":1,"id":"plants","version":"1"}"#,
                ),
                (feature_path, patch),
                (
                    "data/example/worldgen/placed_feature/patch.json",
                    r#"{"feature":"example:patch","placement":[]}"#,
                ),
            ] {
                archive
                    .start_file(path, zip::write::SimpleFileOptions::default())
                    .unwrap();
                archive.write_all(data.as_bytes()).unwrap();
            }
            archive.finish().unwrap();
        };
        let profile = ContentProfile::load().unwrap();
        write(patch);
        assert_eq!(
            profile
                .resolve(instance.path(), None, false)
                .unwrap()
                .terrain,
            [Path::new("mods/plants.jar")]
        );
        write(&patch.replace(r#""weight":1,"data":2"#, r#""weight":-1,"data":2"#));
        let error = profile.resolve(instance.path(), None, false).err().unwrap();
        assert!(
            error.to_string().contains(feature_path) && error.to_string().contains("weight"),
            "{error}"
        );
    }

    #[test]
    fn resolves_placed_decorations_across_fabric_jars() {
        let instance = tempfile::tempdir().unwrap();
        let mods = instance.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let write = |id: &str, entries: &[(&str, &str)]| {
            let mut jar =
                zip::ZipWriter::new(File::create(mods.join(format!("{id}.jar"))).unwrap());
            let metadata = format!(r#"{{"schemaVersion":1,"id":"{id}","version":"1"}}"#);
            for (path, data) in std::iter::once(("fabric.mod.json", metadata.as_str()))
                .chain(entries.iter().copied())
            {
                jar.start_file(path, zip::write::SimpleFileOptions::default())
                    .unwrap();
                jar.write_all(data.as_bytes()).unwrap();
            }
            jar.finish().unwrap();
        };
        write(
            "decorations",
            &[
                (
                    "data/pack/worldgen/configured_surface_builder/obsolete.json",
                    "{}",
                ),
                (
                    "data/pack/worldgen/placed_feature/caves/plant.json",
                    r#"{"feature":"library:caves/plant","placement":[{"type":"minecraft:count_on_every_layer","count":8},{"type":"minecraft:biome"}]}"#,
                ),
                (
                    "data/pack/worldgen/biome/garden.json",
                    r#"{"has_precipitation":false,"temperature":0.5,"downfall":0.5,"effects":{"water_color":0},"features":[["pack:caves/plant"]],"carvers":[]}"#,
                ),
            ],
        );
        let profile = ContentProfile::load().unwrap();
        let error = profile.resolve(instance.path(), None, false).err().unwrap();
        assert!(error.to_string().contains("library:caves/plant"), "{error}");
        write(
            "library",
            &[(
                "data/library/worldgen/feature/caves/plant.json",
                r#"{"type":"minecraft:chorus_plant"}"#,
            )],
        );
        let plan = profile.resolve(instance.path(), None, false).unwrap();
        assert_eq!(
            plan.terrain,
            [
                Path::new("mods/decorations.jar"),
                Path::new("mods/library.jar")
            ]
        );
    }

    #[test]
    fn resolves_random_selector_branches_across_fabric_jars() {
        let instance = tempfile::tempdir().unwrap();
        let mods = instance.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let write = |id: &str, entries: &[(&str, &str)]| {
            let mut jar =
                zip::ZipWriter::new(File::create(mods.join(format!("{id}.jar"))).unwrap());
            let metadata = format!(r#"{{"schemaVersion":1,"id":"{id}","version":"1"}}"#);
            for (path, data) in std::iter::once(("fabric.mod.json", metadata.as_str()))
                .chain(entries.iter().copied())
            {
                jar.start_file(path, zip::write::SimpleFileOptions::default())
                    .unwrap();
                jar.write_all(data.as_bytes()).unwrap();
            }
            jar.finish().unwrap();
        };
        let selector = r#"{"type":"minecraft:random_selector","features":[
            {"chance":0.25,"feature":"library:branch"},
            {"chance":0.75,"feature":{"feature":"library:inline","placement":[]}}
        ],"default":"end_island_decorated"}"#;
        let path = "data/pack/worldgen/feature/selector.json";
        write("selector", &[(path, selector)]);
        let profile = ContentProfile::load().unwrap();
        let error = profile.resolve(instance.path(), None, false).err().unwrap();
        assert!(
            error.to_string().contains("placed_feature library:branch"),
            "{error}"
        );
        write(
            "library",
            &[
                (
                    "data/library/worldgen/placed_feature/branch.json",
                    r#"{"feature":{"type":"minecraft:no_op"},"placement":[]}"#,
                ),
                (
                    "data/library/worldgen/feature/inline.json",
                    r#"{"type":"minecraft:no_op"}"#,
                ),
            ],
        );
        assert_eq!(
            profile
                .resolve(instance.path(), None, false)
                .unwrap()
                .terrain,
            [
                Path::new("mods/library.jar"),
                Path::new("mods/selector.jar")
            ]
        );
        write("selector", &[(path, &selector.replace("0.25", "1.01"))]);
        let error = profile.resolve(instance.path(), None, false).err().unwrap();
        assert!(
            error.to_string().contains(path) && error.to_string().contains("chance"),
            "{error}"
        );
    }

    #[test]
    fn resolves_canyon_carvers_across_fabric_jars() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let write = |id: &str, resource: &str, content: &str| {
            let mut jar =
                zip::ZipWriter::new(File::create(mods.join(format!("{id}.jar"))).unwrap());
            for (name, text) in [
                (
                    "fabric.mod.json",
                    format!(r#"{{"schemaVersion":1,"id":"{id}","version":"1"}}"#),
                ),
                (resource, content.to_owned()),
            ] {
                jar.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                jar.write_all(text.as_bytes()).unwrap();
            }
            jar.finish().unwrap();
        };
        write(
            "terrain",
            "data/terrain/worldgen/biome/ravine.json",
            r#"{"effects":{"water_color":0},"features":[],"carvers":["minecraft:cave","shared:ravine"],"has_precipitation":false,"temperature":0.5,"downfall":0.5}"#,
        );
        let path = "data/shared/worldgen/carver/ravine.json";
        let canyon = r#"{"type":"minecraft:canyon","probability":0.25,"y":{"type":"minecraft:biased_to_bottom","min_inclusive":{"absolute":20},"max_inclusive":{"absolute":67},"inner":8},"vertical_rotation":0,"shape":{"width_smoothness":3,"y_scale":3,"horizontal_radius_factor":1,"vertical_radius_default_factor":1,"vertical_radius_center_factor":0,"distance_factor":1,"thickness":4}}"#;
        let profile = ContentProfile::load().unwrap();
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("bioma terrain:ravine requiere el carver shared:ravine"),
            "{error}"
        );
        write("shared", path, canyon);
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(
            plan.terrain,
            [Path::new("mods/shared.jar"), Path::new("mods/terrain.jar")]
        );
        let replacement = "data/minecraft/worldgen/carver/nether_cave.json";
        write("replacement", replacement, canyon);
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(
            plan.terrain,
            [
                Path::new("mods/replacement.jar"),
                Path::new("mods/shared.jar"),
                Path::new("mods/terrain.jar"),
            ]
        );
        write("duplicate", replacement, canyon);
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("carver minecraft:nether_cave se repite"),
            "{error}"
        );
        fs::remove_file(mods.join("duplicate.jar")).unwrap();
        let unknown = "data/minecraft/worldgen/carver/unknown.json";
        write("replacement", unknown, canyon);
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(error.to_string().contains(unknown), "{error}");
        fs::remove_file(mods.join("replacement.jar")).unwrap();
        write(
            "shared",
            path,
            &canyon.replace(r#""width_smoothness":3"#, r#""width_smoothness":0"#),
        );
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error.to_string().contains(path) && error.to_string().contains("width_smoothness"),
            "{error}"
        );
    }

    #[test]
    fn discovers_namespaced_biomes_from_fabric_packages() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let path = mods.join("renamed.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        for (name, content) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"biome_definition","version":"1.0","depends":{"minecraft":"26.3"}}"#,
            ),
            (
                "data/terrain/worldgen/biome/orchard/bloom.json",
                r##"{"attributes":{"minecraft:visual/sky_color":"#336633"},"effects":{"water_color":"#3f76e4"},"carvers":[],"features":[],"temperature":0.6,"downfall":0.4,"has_precipitation":true}"##,
            ),
        ] {
            jar.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            jar.write_all(content.as_bytes()).unwrap();
        }
        jar.finish().unwrap();
        let profile = ContentProfile::load().unwrap();
        assert_eq!(
            profile
                .resolve(scratch.path(), None, false)
                .unwrap()
                .terrain,
            [Path::new("mods/renamed.jar")]
        );
        fs::copy(path, mods.join("duplicate.jar")).unwrap();
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("biome terrain:orchard/bloom se repite"),
            "{error}"
        );
    }

    #[test]
    fn discovers_a_fabric_jar_with_a_block_loot_table() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let jar = mods.join("renamed.jar");
        let mut archive = zip::ZipWriter::new(File::create(&jar).unwrap());
        for (path, data) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"regional_drops","version":"1.0","depends":{"minecraft":"26.3"}}"#,
            ),
            (
                "data/minecraft/loot_table/blocks/amethyst_block.json",
                r#"{"type":"minecraft:block","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:amethyst_block","condition":{"type":"minecraft:location_check","predicate":{"dimension":"minecraft:the_end"}}}]}]}"#,
            ),
        ] {
            archive
                .start_file(path, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(data.as_bytes()).unwrap();
        }
        archive.finish().unwrap();

        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/renamed.jar")]);
        assert_eq!(plan.fabric_mods[0].id, "regional_drops");

        fs::copy(&jar, mods.join("duplicate.jar")).unwrap();
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("loot_table minecraft:blocks/amethyst_block se repite"),
            "{error}"
        );
    }

    #[test]
    fn discovers_a_vanilla_biome_replacement_from_a_fabric_jar() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let jar = mods.join("renamed.jar");
        let mut archive = zip::ZipWriter::new(File::create(&jar).unwrap());
        for (path, data) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"end_palette","version":"1","depends":{"minecraft":"26.3"}}"#,
            ),
            (
                "data/minecraft/worldgen/biome/end_barrens.json",
                r#"{"temperature":0.5,"downfall":0.5,"has_precipitation":false,"effects":{"water_color":9995221},"carvers":[],"features":[]}"#,
            ),
        ] {
            archive
                .start_file(path, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(data.as_bytes()).unwrap();
        }
        archive.finish().unwrap();
        let plan = ContentProfile::load()
            .unwrap()
            .resolve(scratch.path(), None, false)
            .unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/renamed.jar")]);
        let resources = fabric_worldgen(&jar).unwrap().unwrap();
        assert_eq!(resources.biomes[0].name, "minecraft:end_barrens");
    }

    #[test]
    fn discovers_fabric_datapack_functions_and_tags() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let entry = "data/example/function/setup.mcfunction";
        let write = |file: &str, id: &str, line: &str| {
            let mut archive = zip::ZipWriter::new(File::create(mods.join(file)).unwrap());
            let descriptor = format!(
                r#"{{"schemaVersion":1,"id":"{id}","version":"1","depends":{{"minecraft":"26.3"}}}}"#
            );
            for (name, body) in [
                ("fabric.mod.json", descriptor.as_str()),
                (entry, line),
                (
                    "data/minecraft/tags/function/load.json",
                    r##"{"values":["#example:bootstrap","example:setup",{"id":"missing:optional","required":false}]}"##,
                ),
                (
                    "data/example/tags/function/bootstrap.json",
                    r#"{"values":["example:setup"]}"#,
                ),
            ] {
                archive
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                archive.write_all(body.as_bytes()).unwrap();
            }
            archive.finish().unwrap();
        };
        write("startup.jar", "datapack_startup", "say \\\n  ready\n");
        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/startup.jar")]);
        let resource = fabric_worldgen(&mods.join("startup.jar")).unwrap().unwrap();
        assert_eq!(resource.functions.bodies["example:setup"], ["say ready"]);
        assert_eq!(
            resource.functions.resolve_tags().unwrap()["minecraft:load"],
            ["example:setup"]
        );

        write("duplicate.jar", "datapack_duplicate", "say duplicate\n");
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("function example:setup se repite"),
            "{error}"
        );
        fs::remove_file(mods.join("duplicate.jar")).unwrap();

        write(
            "startup.jar",
            "datapack_startup",
            "# comment\n$say $(value)\n",
        );
        profile.resolve(scratch.path(), None, false).unwrap();
        let resource = fabric_worldgen(&mods.join("startup.jar")).unwrap().unwrap();
        assert_eq!(
            resource.functions.bodies["example:setup"],
            ["$say $(value)"]
        );

        write(
            "startup.jar",
            "datapack_startup",
            "# comment\n$say $(value\n",
        );
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error.to_string().contains(&format!("{entry}:2: macro")),
            "{error}"
        );
    }

    #[test]
    fn discovers_a_fabric_jar_with_block_tags_and_a_utf8_bom() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let jar = mods.join("renamed.jar");
        let mut archive = zip::ZipWriter::new(File::create(&jar).unwrap());
        for (path, data) in [
            (
                "fabric.mod.json",
                "\u{feff}{\"schemaVersion\":1,\"id\":\"regional_stone\",\"version\":\"1.0\",\"depends\":{\"minecraft\":\"26.3\"}}",
            ),
            (
                "data/minecraft/tags/block/base_stone_overworld.json",
                r#"{"values":["minecraft:end_stone"]}"#,
            ),
            (
                "data/example/tags/block/cave_stone.json",
                r##"{"values":["#minecraft:base_stone_overworld",{"id":"missing:block","required":false}]}"##,
            ),
        ] {
            archive
                .start_file(path, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(data.as_bytes()).unwrap();
        }
        archive.finish().unwrap();

        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/renamed.jar")]);
        assert_eq!(plan.fabric_mods[0].id, "regional_stone");
    }

    #[test]
    fn discovers_a_fabric_jar_with_biome_tags() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let path = mods.join("renamed.jar");
        let mut jar = zip::ZipWriter::new(File::create(&path).unwrap());
        for (name, content) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"biome_group","version":"1.0","depends":{"minecraft":"26.3"}}"#,
            ),
            (
                "data/terrain/tags/worldgen/biome/end/islands.json",
                r##"{"values":["minecraft:end_midlands","#minecraft:is_end",{"id":"example:optional_biome","required":false}]}"##,
            ),
        ] {
            jar.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            jar.write_all(content.as_bytes()).unwrap();
        }
        jar.finish().unwrap();
        let plan = ContentProfile::load()
            .unwrap()
            .resolve(scratch.path(), None, false)
            .unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/renamed.jar")]);
    }

    #[test]
    fn resolves_worldgen_overlays_in_server_pack_order() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let jar = mods.join("renamed.jar");
        let mut archive = zip::ZipWriter::new(File::create(&jar).unwrap());
        for (name, content) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"layered_terrain","version":"1.0","depends":{"minecraft":"26.3"}}"#,
            ),
            (
                "pack.mcmeta",
                r#"{"pack":{"min_format":121,"max_format":121,"description":"test"},"overlays":{"entries":[{"directory":"First","min_format":[121,0],"max_format":121},{"directory":"Last.26","min_format":121,"max_format":[121,0]},{"directory":"future","min_format":[121,1],"max_format":121}]}}"#,
            ),
            (
                "First/data/minecraft/worldgen/placed_feature/spring_lava.json",
                r#"{"feature":"minecraft:spring_lava","placement":[{"type":"minecraft:count","count":3}]}"#,
            ),
            (
                "Last.26/data/minecraft/worldgen/placed_feature/spring_lava.json",
                r#"{"feature":"minecraft:spring_lava","placement":[{"type":"minecraft:count","count":0}]}"#,
            ),
            (
                "future/data/minecraft/worldgen/placed_feature/spring_lava.json",
                "not JSON",
            ),
            ("future/data/minecraft/worldgen/biome/plains.json", "{}"),
        ] {
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(content.as_bytes()).unwrap();
        }
        archive.finish().unwrap();
        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/renamed.jar")]);
        let terrain = fabric_worldgen(&jar).unwrap().unwrap();
        let [spring] = terrain.placed_features.as_slice() else {
            panic!("expected one replacement");
        };
        assert_eq!(spring.name, "minecraft:spring_lava");
        assert!(matches!(
            spring.definition.placement[..],
            [pumpkin_hybrid_compat::worldgen::Placement::Count {
                count: pumpkin_util::math::int_provider::IntProvider::Constant(0)
            }]
        ));
    }

    #[test]
    fn discovers_noise_settings_and_density_references_across_fabric_jars() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let write = |file: &str, id: &str, entries: &[(&str, &str)]| {
            let mut jar = zip::ZipWriter::new(File::create(mods.join(file)).unwrap());
            jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            write!(jar, r#"{{"schemaVersion":1,"id":"{id}","version":"1.0"}}"#).unwrap();
            for (name, data) in entries {
                jar.start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                jar.write_all(data.as_bytes()).unwrap();
            }
            jar.finish().unwrap();
        };
        write(
            "terrain.jar",
            "custom_terrain",
            &[
                (
                    "data/minecraft/dimension/the_end.json",
                    r#"{"type":"minecraft:the_end","generator":{"type":"minecraft:noise","settings":"minecraft:end","biome_source":{"type":"minecraft:fixed","biome":"minecraft:the_void"}}}"#,
                ),
                (
                    "data/minecraft/worldgen/noise_settings/end.json",
                    r#"{"sea_level":0,"default_block":{"id":"minecraft:end_stone"},"default_fluid":{"id":"minecraft:air"},"noise":{"min_y":0,"height":128},"material_rule":"shared:surface","noise_router":{"final_density":"minecraft:terrain_library/ridge","chunk_surface_level":0,"temperature":0,"vegetation":0,"continents":0,"erosion":0,"depth":0,"ridges":0},"spawn_target":[{"minecraft:terrain_library/ridge":[-1,1]}]}"#,
                ),
            ],
        );
        write(
            "library.jar",
            "noise_library",
            &[
                ("data/minecraft/worldgen/density_function/y.json", "12"),
                (
                    "data/minecraft/worldgen/density_function/terrain_library/ridge.json",
                    r#"{
                    "type":"minecraft:cache",
                    "input":{"type":"minecraft:add",
                      "left":{"type":"minecraft:noise","noise":"sampling:ridge","xz_scale":1,"y_scale":0,
                              "shift_x":"minecraft:shift_x","shift_z":"minecraft:shift_z"},
                      "right":{"type":"minecraft:spline","spline":{
                        "coordinate":"minecraft:y",
                        "points":[
                          {"location":0,"derivative":0,"value":{
                            "coordinate":{"type":"minecraft:distance_to_point","point":[0,0,0],"metric":"euclidean"},
                            "points":[{"location":0,"derivative":0,"value":0}]
                          }},
                          {"location":32,"derivative":0,"value":2}
                        ]
                      }}
                    }
                }"#,
                ),
            ],
        );
        write(
            "sampling.jar",
            "noise_sampling",
            &[(
                "data/sampling/worldgen/noise/ridge.json",
                r#"{"base_octave":-5,"base_amplitude":2,"octave_count":3,"amplitude_modifiers":[1,0,0.5]}"#,
            )],
        );
        write(
            "surface.jar",
            "noise_surface",
            &[
                (
                    "data/shared/worldgen/material_rule/surface.json",
                    r#"{"type":"minecraft:condition","if_true":"shared:match","then_run":{"type":"minecraft:block","result_state":{"id":"minecraft:basalt","properties":{"axis":"x"}}}}"#,
                ),
                (
                    "data/shared/worldgen/material_condition/match.json",
                    r#"{"type":"minecraft:noise_threshold","noise":"sampling:ridge","min_threshold":-0.5,"max_threshold":0.5}"#,
                ),
            ],
        );
        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        let mut registry = NoiseRegistry::default();
        for jar in &plan.terrain {
            registry
                .extend(
                    fabric_worldgen(&scratch.path().join(jar))
                        .unwrap()
                        .unwrap()
                        .noise,
                )
                .unwrap();
        }
        let settings = &registry.settings["minecraft:end"];
        let compiled = settings.compile(&registry).unwrap();
        assert!(compiled.terrain.iter().any(|node| matches!(
            node,
            pumpkin_hybrid_compat::worldgen::DensityNode::Constant(value) if *value == 12.0
        )));
        let previous = compiled.fingerprint;
        registry.functions.remove("minecraft:y");
        assert_ne!(settings.compile(&registry).unwrap().fingerprint, previous);
        assert_eq!(
            plan.terrain,
            [
                Path::new("mods/library.jar"),
                Path::new("mods/sampling.jar"),
                Path::new("mods/surface.jar"),
                Path::new("mods/terrain.jar"),
            ]
        );
        let worldgen = fabric_worldgen(&mods.join("terrain.jar")).unwrap().unwrap();
        worldgen.noise.validate_dimensions([]).unwrap();
        let error = worldgen
            .noise
            .validate_dimensions([("minecraft:the_end", None)])
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("definición explícita de minecraft:the_end")
        );
        let error = worldgen
            .noise
            .validate_dimensions([
                ("minecraft:the_end", Some("end")),
                ("minecraft:overworld", Some("minecraft:end")),
            ])
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("minecraft:overworld: minecraft:end usa spawn_target"),
            "{error}"
        );

        let material_condition = "data/shared/worldgen/material_condition/match.json";
        write(
            "surface.jar",
            "noise_surface",
            &[(material_condition, r#""shared:match""#)],
        );
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("regla de material desconocida shared:surface"),
            "{error}"
        );
        write(
            "surface.jar",
            "noise_surface",
            &[
                (
                    "data/shared/worldgen/material_rule/surface.json",
                    r#"{"type":"minecraft:condition","if_true":"shared:match","then_run":{"type":"minecraft:block","result_state":"minecraft:basalt"}}"#,
                ),
                (material_condition, r#""shared:match""#),
            ],
        );
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("ciclo en la condición de material"),
            "{error}"
        );
        write(
            "surface.jar",
            "noise_surface",
            &[(
                "data/shared/worldgen/material_rule/surface.json",
                r#"{"type":"minecraft:block","result_state":"minecraft:basalt"}"#,
            )],
        );

        fs::remove_file(mods.join("sampling.jar")).unwrap();
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("parámetros de ruido desconocidos sampling:ridge"),
            "{error}"
        );
        write(
            "sampling.jar",
            "noise_sampling",
            &[(
                "data/sampling/worldgen/noise/ridge.json",
                r#"{"base_octave":-5,"octave_count":2,"amplitude_modifiers":[1]}"#,
            )],
        );
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("sampling:ridge: parámetros de octavas"),
            "{error}"
        );
        write(
            "sampling.jar",
            "noise_sampling",
            &[(
                "data/sampling/worldgen/noise/ridge.json",
                r#"{"base_octave":-5,"base_amplitude":2,"octave_count":3,"amplitude_modifiers":[1,0,0.5]}"#,
            )],
        );

        let write_ridge = |source| {
            write(
                "library.jar",
                "noise_library",
                &[(
                    "data/minecraft/worldgen/density_function/terrain_library/ridge.json",
                    source,
                )],
            );
        };
        write_ridge(
            r#"{"type":"minecraft:spline","spline":{"coordinate":"minecraft:y","points":[
                {"location":5,"derivative":0,"value":1},
                {"location":5,"derivative":0,"value":2}
            ]}}"#,
        );
        profile.resolve(scratch.path(), None, false).unwrap();
        write_ridge(
            r#"{"type":"minecraft:spline","spline":{"coordinate":"minecraft:y","points":[{"location":0.75,"derivative":0,"value":1},{"location":-0.6,"derivative":0,"value":2}]}}"#,
        );
        profile.resolve(scratch.path(), None, false).unwrap();
        write_ridge(
            r#"{"type":"minecraft:spline","spline":{"coordinate":"minecraft:y","points":[]}}"#,
        );
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("el spline requiere puntos finitos"),
            "{error}"
        );
        write_ridge(
            r#"{"type":"minecraft:add","left":1,"right":"minecraft:terrain_library/ridge"}"#,
        );
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(error.to_string().contains("ciclo"), "{error}");
        fs::remove_file(mods.join("library.jar")).unwrap();
        let error = profile.resolve(scratch.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("función de densidad desconocida minecraft:terrain_library/ridge"),
            "{error}"
        );
    }

    #[test]
    fn discovers_fabric_location_advancement() {
        let root = tempfile::tempdir().unwrap();
        let mods = root.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let jar = mods.join("travel.jar");
        let write = |predicate: serde_json::Value| {
            let mut archive = zip::ZipWriter::new(File::create(&jar).unwrap());
            for (name, value) in [
                (
                    "fabric.mod.json",
                    serde_json::json!({"schemaVersion":1,"id":"travel","version":"1"}),
                ),
                (
                    "data/travel/advancement/end/visit.json",
                    serde_json::json!({
                        "parent":"minecraft:end/enter_end_gateway",
                        "criteria":{"visit":{"trigger":"minecraft:location","conditions":{
                            "player":{"type":"minecraft:location_check","predicate":predicate}
                        }}}
                    }),
                ),
            ] {
                archive
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                serde_json::to_writer(&mut archive, &value).unwrap();
            }
            archive.finish().unwrap();
        };
        let profile = ContentProfile::load().unwrap();
        write(serde_json::json!({"biomes":"#travel:where","dimension":"minecraft:the_end"}));
        let plan = profile.resolve(root.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/travel.jar")]);
        write(serde_json::json!({"biomes":"#travel:where","structures":"minecraft:end_city"}));
        let plan = profile.resolve(root.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/travel.jar")]);
        write(serde_json::json!({"structures":"minecraft:Invalid"}));
        let error = profile.resolve(root.path(), None, false).err().unwrap();
        assert!(error.to_string().contains("estructura inválida"), "{error}");
        assert!(
            error
                .to_string()
                .contains("data/travel/advancement/end/visit.json"),
            "{error}"
        );
    }

    #[test]
    fn discovers_fabric_structure_templates() {
        use pumpkin_nbt::{
            NbtCompound, nbt_compress::write_gzip_compound_tag_to_bytes, tag::NbtTag,
        };

        let root = tempfile::tempdir().unwrap();
        let mods = root.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let jar = mods.join("buildings.jar");
        let template_path = "data/fixtures/structure/ships/hold.nbt";
        let write = |path: &Path, id: &str, bytes: &[u8]| {
            let mut archive = zip::ZipWriter::new(File::create(path).unwrap());
            let descriptor = format!(r#"{{"schemaVersion":1,"id":"{id}","version":"1"}}"#);
            for (name, content) in [
                ("fabric.mod.json", descriptor.as_bytes()),
                (template_path, bytes),
            ] {
                archive
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                archive.write_all(content).unwrap();
            }
            archive.finish().unwrap();
        };
        let mut template = NbtCompound::new();
        template.put("size", NbtTag::List(vec![NbtTag::Int(1); 3]));
        template.put("palette", NbtTag::List(Vec::new()));
        template.put("blocks", NbtTag::List(Vec::new()));
        let bytes = write_gzip_compound_tag_to_bytes(template).unwrap();
        let profile = ContentProfile::load().unwrap();
        write(&jar, "buildings", &bytes);
        let plan = profile.resolve(root.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/buildings.jar")]);
        let conflicting_jar = mods.join("conflict.jar");
        write(&conflicting_jar, "conflict", &bytes);
        let error = profile.resolve(root.path(), None, false).err().unwrap();
        assert!(
            error.to_string().contains(
                "structure_template fixtures:ships/hold se repite en mods/buildings.jar y mods/conflict.jar"
            ),
            "{error}"
        );
        fs::remove_file(conflicting_jar).unwrap();
        write(&jar, "buildings", b"invalid gzip");
        let error = profile.resolve(root.path(), None, false).err().unwrap();
        assert!(error.to_string().contains(template_path), "{error}");
    }

    #[test]
    fn discovers_fabric_pools_and_checks_named_processor_references() {
        let root = tempfile::tempdir().unwrap();
        let mods = root.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let write = |id: &str, name: &str, data: serde_json::Value| {
            let mut jar =
                zip::ZipWriter::new(File::create(mods.join(format!("{id}.jar"))).unwrap());
            for (name, value) in [
                (
                    "fabric.mod.json",
                    serde_json::json!({"schemaVersion":1,"id":id,"version":"1"}),
                ),
                (name, data),
            ] {
                jar.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                serde_json::to_writer(&mut jar, &value).unwrap();
            }
            jar.finish().unwrap();
        };
        write(
            "pools",
            "data/fixtures/worldgen/template_pool/start.json",
            serde_json::json!({
                "fallback":"minecraft:empty", "elements":[{"weight":1,"element":{
                    "element_type":"minecraft:single_pool_element", "projection":"rigid",
                    "location":"minecraft:end_city/base_floor", "processors":"fixtures:weather"
                }}]
            }),
        );
        let profile = ContentProfile::load().unwrap();
        let error = profile.resolve(root.path(), None, false).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("fixtures:start requiere processor_list fixtures:weather"),
            "{error}"
        );
        let processors = "data/fixtures/worldgen/processor_list/weather.json";
        let mut definition = serde_json::json!({"processors":[{"processor_type":"minecraft:rule","rules":[{
            "input_predicate":{"predicate_type":"minecraft:random_block_match","block":"minecraft:bone_block","probability":0.1},
            "location_predicate":{"predicate_type":"minecraft:always_true"}, "output_state":{"id":"minecraft:air"}
        }]}]});
        write("weather", processors, definition.clone());
        assert_eq!(
            profile
                .resolve(root.path(), None, false)
                .unwrap()
                .terrain
                .len(),
            2
        );
        definition["processors"][0]["rules"][0]["input_predicate"]["probability"] =
            serde_json::json!(1.1);
        write("weather", processors, definition);
        let error = profile
            .resolve(root.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains(processors) && error.contains("probability"),
            "{error}"
        );
    }

    #[test]
    #[ignore = "set PUMPKIN_FABRIC_FIELDS_JAR to the published Fields 1.1.0 JAR"]
    fn discovers_the_published_fields_structures() {
        let source = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_FIELDS_JAR").unwrap());
        let entry = include_str!("../worldgen-artifacts.lock")
            .lines()
            .find(|line| line.starts_with("fields "))
            .unwrap();
        verify(&source, Artifact::parse(entry).unwrap().hash).unwrap();
        let instance = tempfile::tempdir().unwrap();
        let jar = instance.path().join("mods/renamed.jar");
        fs::create_dir(jar.parent().unwrap()).unwrap();
        fs::copy(source, &jar).unwrap();

        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(instance.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/renamed.jar")]);
        assert_eq!(plan.fabric_mods[0].id, "fields");
        let data = fabric_worldgen(&jar).unwrap().unwrap();
        assert!(data.structures.contains_key("fields:field"));
        assert!(data.template_pools.contains_key("fields:field/start"));
        assert_eq!(data.structure_sets[0].name, "fields:fields");
        assert_eq!(data.structure_templates.len(), 8);
        for letter in 'a'..='h' {
            assert!(
                data.structure_templates
                    .contains_key(&format!("fields:field_{letter}"))
            );
        }
    }

    #[test]
    #[ignore = "set PUMPKIN_FABRIC_BEDROCK_TO_OBSIDIAN_JAR to the published Bedrock to Obsidian 2.1 JAR"]
    fn discovers_the_published_wrapped_tick_datapack() {
        let source =
            PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_BEDROCK_TO_OBSIDIAN_JAR").unwrap());
        let entry = include_str!("../worldgen-artifacts.lock")
            .lines()
            .find(|line| line.starts_with("bedrock-to-obsidian "))
            .unwrap();
        verify(&source, Artifact::parse(entry).unwrap().hash).unwrap();
        let instance = tempfile::tempdir().unwrap();
        let jar = instance.path().join("mods/renamed.jar");
        fs::create_dir(jar.parent().unwrap()).unwrap();
        fs::copy(&source, &jar).unwrap();

        let plan = ContentProfile::load()
            .unwrap()
            .resolve(instance.path(), None, false)
            .unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/renamed.jar")]);
        assert!(plan.commands.is_empty());
        assert_eq!(plan.fabric_mods[0].id, "mr_bedrock_toobsidian");
        let pack = fabric_worldgen(&jar).unwrap().unwrap().functions;
        assert_eq!(pack.bodies.len(), 1);
        assert_eq!(pack.bodies["bto:tick"].len(), 3);
        assert_eq!(pack.resolve_tags().unwrap()["minecraft:tick"], ["bto:tick"]);

        let mut original = zip::ZipArchive::new(File::open(source).unwrap()).unwrap();
        let mut modified = zip::ZipWriter::new(File::create(&jar).unwrap());
        for index in 0..original.len() {
            let mut entry = original.by_index(index).unwrap();
            if !entry.name().ends_with("/ModrinthWrapper.class") {
                modified.raw_copy_file(entry).unwrap();
                continue;
            }
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            // Insert a different opcode in the otherwise empty constructor.
            let code = bytes
                .windows(5)
                .position(|bytes| matches!(bytes, [0x2a, 0xb7, _, _, 0xb1]))
                .unwrap();
            bytes[code] = 0x01;
            modified
                .start_file(entry.name(), zip::write::SimpleFileOptions::default())
                .unwrap();
            modified.write_all(&bytes).unwrap();
        }
        modified.finish().unwrap();
        let error = fabric_worldgen(&jar).err().unwrap().to_string();
        assert!(
            error.contains("ModrinthWrapper.class: código Java"),
            "{error}"
        );
    }

    #[test]
    fn discovers_fabric_structure_set_placement() {
        let root = tempfile::tempdir().unwrap();
        let mods = root.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let jar = mods.join("structures.jar");
        let write = |spacing, separation| {
            let mut archive = zip::ZipWriter::new(File::create(&jar).unwrap());
            for (name, value) in [
                (
                    "fabric.mod.json",
                    serde_json::json!({"schemaVersion":1,"id":"structure_grid","version":"1"}),
                ),
                (
                    "data/minecraft/worldgen/structure_set/end_cities.json",
                    serde_json::json!({
                        "structures":[{"structure":"minecraft:end_city","weight":1}],
                        "placement":{"type":"minecraft:random_spread","spacing":spacing,"separation":separation,
                                     "spread_type":"triangular","salt":10387313,"frequency_reduction_method":"default"}
                    }),
                ),
            ] {
                archive
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                serde_json::to_writer(&mut archive, &value).unwrap();
            }
            archive.finish().unwrap();
        };
        let profile = ContentProfile::load().unwrap();
        write(26, 18);
        let plan = profile.resolve(root.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/structures.jar")]);
        write(18, 18);
        let error = profile.resolve(root.path(), None, false).err().unwrap();
        assert!(
            error.to_string().contains("separation < spacing"),
            "{error}"
        );
    }

    #[test]
    fn discovers_a_standalone_vanilla_dimension_type() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let jar_path = mods.join("height.jar");
        let write = |entry: &str, height: i32| {
            let mut jar = zip::ZipWriter::new(File::create(&jar_path).unwrap());
            for (path, data) in [
                (
                    "fabric.mod.json",
                    serde_json::json!({"schemaVersion":1,"id":"taller","version":"1"}),
                ),
                (
                    entry,
                    if entry.starts_with("data/minecraft/") {
                        serde_json::json!({"height":height,"logical_height":256,"min_y":0})
                    } else {
                        serde_json::json!({
                            "min_y":0,"height":height,"logical_height":256,"coordinate_scale":1,
                            "has_skylight":true,"has_ceiling":false,"ambient_light":0,
                            "infiniburn":if entry.contains("orphan") {
                                "#quiz:missing"
                            } else {
                                "#minecraft:infiniburn_overworld"
                            },
                            "monster_spawn_light_level":0,"monster_spawn_block_light_limit":0
                        })
                    },
                ),
            ] {
                jar.start_file(path, zip::write::SimpleFileOptions::default())
                    .unwrap();
                serde_json::to_writer(&mut jar, &data).unwrap();
            }
            jar.finish().unwrap();
        };
        let profile = ContentProfile::load().unwrap();
        let entry = "data/minecraft/dimension_type/the_nether.json";
        write(entry, 384);
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/height.jar")]);
        let duplicate = mods.join("duplicate.jar");
        fs::copy(&jar_path, &duplicate).unwrap();
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("dimension_type minecraft:the_nether se repite"),
            "{error}"
        );
        fs::remove_file(duplicate).unwrap();
        write(entry, 383);
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("height") && error.contains(entry), "{error}");
        // Vanilla keeps a dimension type that no dimension uses as a plain registry entry.
        write("data/quiz/dimension_type/island.json", 384);
        profile.resolve(scratch.path(), None, false).unwrap();
        // Like Fabric, an unused type still needs the tag it names.
        write("data/quiz/dimension_type/orphan.json", 384);
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("requiere block_tag quiz:missing"), "{error}");
    }

    #[test]
    fn discovers_a_vanilla_dimension_generator_override() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let jar_path = mods.join("renamed.jar");
        let write_jar = |dimension_type: &str| {
            let mut jar = zip::ZipWriter::new(File::create(&jar_path).unwrap());
            for (path, data) in [
                ("fabric.mod.json", r#"{"schemaVersion":1,"id":"end_terrain","version":"1.0","depends":{"minecraft":"26.3"}}"#.to_owned()),
                ("data/minecraft/dimension/the_end.json", format!(r#"{{"type":"{dimension_type}","generator":{{"type":"minecraft:noise","settings":"minecraft:end","biome_source":{{"type":"minecraft:fixed","biome":"minecraft:the_void"}}}}}}"#)),
                ("data/minecraft/dimension_type/the_end.json", r##"{"ambient_light":0.1,"attributes":{"minecraft:visual/fog_color":"#181318"},"coordinate_scale":1.0,"default_clock":"minecraft:the_end","has_ceiling":false,"has_ender_dragon_fight":true,"has_fixed_time":true,"has_skylight":true,"height":384,"infiniburn":"#minecraft:infiniburn_end","logical_height":384,"min_y":0,"monster_spawn_block_light_limit":0,"monster_spawn_light_level":15,"skybox":"end","timelines":"#minecraft:in_end"}"##.to_owned()),
            ] {
                jar.start_file(path, zip::write::SimpleFileOptions::default()).unwrap();
                jar.write_all(data.as_bytes()).unwrap();
            }
            jar.finish().unwrap();
        };
        let profile = ContentProfile::load().unwrap();
        write_jar("minecraft:the_end");
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/renamed.jar")]);
        assert_eq!(plan.fabric_mods[0].id, "end_terrain");
        let worldgen = fabric_worldgen(&jar_path).unwrap().unwrap();
        assert_eq!(
            worldgen.dimensions[0].properties.as_ref().unwrap().height,
            384
        );

        let duplicate = mods.join("duplicate.jar");
        fs::copy(&jar_path, &duplicate).unwrap();
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("dimension minecraft:the_end se repite"),
            "{error}"
        );
        fs::remove_file(duplicate).unwrap();

        write_jar("minecraft:overworld");
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("se requiere el tipo original minecraft:the_end"),
            "{error}"
        );
    }

    #[test]
    fn discovers_unlisted_dimensions_reusing_a_vanilla_type() {
        let scratch = tempfile::tempdir().unwrap();
        let jar = scratch.path().join("mods/new-dimensions.jar");
        fs::create_dir(jar.parent().unwrap()).unwrap();
        let write = |second_type: &str| {
            let mut archive = zip::ZipWriter::new(File::create(&jar).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            archive.start_file("fabric.mod.json", options).unwrap();
            archive
                .write_all(br#"{"schemaVersion":1,"id":"worlds","version":"1"}"#)
                .unwrap();
            for (name, type_name) in [("north", "minecraft:overworld"), ("south", second_type)] {
                archive
                    .start_file(format!("data/worlds/dimension/{name}.json"), options)
                    .unwrap();
                serde_json::to_writer(
                    &mut archive,
                    &serde_json::json!({
                        "type": type_name,
                        "generator": {
                            "type": "minecraft:flat",
                            "settings": {"layers":[{"block":"minecraft:stone","height":1}],
                                "biome":"minecraft:plains","structure_overrides":[]}
                        }
                    }),
                )
                .unwrap();
            }
            archive.finish().unwrap();
        };
        write("overworld");
        let plan = ContentProfile::load()
            .unwrap()
            .resolve(scratch.path(), None, false)
            .unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/new-dimensions.jar")]);
        let pack = fabric_worldgen(&jar).unwrap().unwrap();
        assert_eq!(pack.dimensions.len(), 2);
        assert!(pack.dimensions.iter().all(|dimension| {
            dimension.type_name == "minecraft:overworld" && dimension.properties.is_none()
        }));

        write("worlds:missing");
        let error = ContentProfile::load()
            .unwrap()
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("worlds:south requiere dimension_type worlds:missing"),
            "{error}"
        );
    }

    #[test]
    fn discovers_dimensions_sharing_a_custom_type_in_one_jar() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let mut jar = zip::ZipWriter::new(File::create(mods.join("renamed.jar")).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (path, data) in [
            (
                "fabric.mod.json",
                r#"{"schemaVersion":1,"id":"worlds","version":"1"}"#,
            ),
            (
                "data/worlds/dimension/north.json",
                r#"{"type":"worlds:shared","generator":{"type":"minecraft:flat","settings":{"biome":"minecraft:plains","layers":[{"block":"minecraft:stone","height":1}]}}}"#,
            ),
            (
                "data/worlds/dimension/shared.json",
                r#"{"type":"worlds:shared","generator":{"type":"minecraft:flat","settings":{"biome":"minecraft:plains","layers":[{"block":"minecraft:granite","height":1}]}}}"#,
            ),
            (
                "data/worlds/dimension_type/shared.json",
                r##"{"min_y":0,"height":128,"logical_height":128,"coordinate_scale":1,"has_skylight":true,"has_ceiling":false,"ambient_light":0,"infiniburn":"#minecraft:infiniburn_overworld","monster_spawn_light_level":0,"monster_spawn_block_light_limit":0}"##,
            ),
        ] {
            jar.start_file(path, options).unwrap();
            jar.write_all(data.as_bytes()).unwrap();
        }
        jar.finish().unwrap();

        let plan = ContentProfile::load()
            .unwrap()
            .resolve(scratch.path(), None, false)
            .unwrap();
        assert_eq!(plan.terrain, [Path::new("mods/renamed.jar")]);
        let pack = fabric_worldgen(&mods.join("renamed.jar")).unwrap().unwrap();
        let [first, second] = pack.dimensions.as_slice() else {
            panic!("expected two dimensions");
        };
        assert_eq!(first.name, "worlds:north");
        assert_eq!(second.name, "worlds:shared");
        assert_eq!(first.type_name, second.type_name);
        assert_eq!(first.properties.as_ref().unwrap().height, 128);
        assert!(second.properties.is_none());
    }

    #[test]
    fn resolves_a_custom_dimension_type_from_another_jar() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let write = |name: &str, metadata: &str, entry: &str, data: &str| {
            let mut jar = zip::ZipWriter::new(File::create(mods.join(name)).unwrap());
            for (path, bytes) in [("fabric.mod.json", metadata), (entry, data)] {
                jar.start_file(path, zip::write::SimpleFileOptions::default())
                    .unwrap();
                jar.write_all(bytes.as_bytes()).unwrap();
            }
            jar.finish().unwrap();
        };
        let world_jar = "a-terrain.jar";
        let type_jar = "z-library.jar";
        let custom_type = "data/library/dimension_type/shared.json";
        let attributes = r##"{"min_y":0,"height":128,"logical_height":128,"coordinate_scale":1,"has_skylight":true,"has_ceiling":false,"ambient_light":0,"infiniburn":"#minecraft:infiniburn_overworld","monster_spawn_light_level":0,"monster_spawn_block_light_limit":0}"##;
        write(
            world_jar,
            r#"{"schemaVersion":1,"id":"worlds","version":"1","depends":{"library":"^1.0.0"}}"#,
            "data/worlds/dimension/field.json",
            r#"{"type":"library:shared","generator":{"type":"minecraft:flat","settings":{"biome":"minecraft:plains","layers":[{"block":"minecraft:stone","height":1}]}}}"#,
        );
        write(
            type_jar,
            r#"{"schemaVersion":1,"id":"library","version":"1.0.0"}"#,
            custom_type,
            attributes,
        );

        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(
            plan.terrain,
            [
                Path::new("mods/a-terrain.jar"),
                Path::new("mods/z-library.jar")
            ]
        );
        assert!(plan.fabric_mods.iter().any(|entry| entry.id == "library"));

        write(
            "duplicate.jar",
            r#"{"schemaVersion":1,"id":"duplicate","version":"1"}"#,
            custom_type,
            attributes,
        );
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("dimension_type library:shared se repite")
                && error.contains("duplicate.jar")
                && error.contains(type_jar),
            "{error}"
        );
        fs::remove_file(mods.join("duplicate.jar")).unwrap();

        fs::remove_file(mods.join(type_jar)).unwrap();
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains(world_jar)
                && error.contains("worlds:field requiere dimension_type library:shared"),
            "{error}"
        );
    }

    #[test]
    fn discovers_flat_and_noise_dimensions_from_unlisted_fabric_jars() {
        let scratch = tempfile::tempdir().unwrap();
        let mods = scratch.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let flat = r#"{"type":"minecraft:flat","settings":{"layers":[{"block":"minecraft:stone","height":1}],"biome":"minecraft:plains","structure_overrides":[]}}"#;
        let noise = r#"{"type":"minecraft:noise","settings":"minecraft:amplified","biome_source":{"type":"minecraft:multi_noise","biomes":[{"biome":"minecraft:badlands","parameters":{"temperature":[-2,2],"humidity":0,"continentalness":[-2,2],"erosion":[-2,2],"depth":[-2,2],"weirdness":[-2,2],"offset":0}},{"biome":"minecraft:forest","parameters":{"temperature":[-2,2],"humidity":[0.1,2],"continentalness":[-2,2],"erosion":[-2,2],"depth":[-2,2],"weirdness":[-2,2],"offset":0}}]}}"#;
        for (id, generator) in [("garnet", flat), ("sapphire", noise)] {
            let mut jar =
                zip::ZipWriter::new(File::create(mods.join(format!("{id}.jar"))).unwrap());
            for (path, data) in [
                ("fabric.mod.json".into(), format!(r#"{{"schemaVersion":1,"id":"{id}","version":"1.0","depends":{{"minecraft":"26.3"}}}}"#)),
                (format!("data/{id}/dimension/field.json"), format!(r#"{{"type":"{id}:field_type","generator":{generator}}}"#)),
                (format!("data/{id}/dimension_type/field_type.json"), r##"{"min_y":-64,"height":384,"logical_height":384,"coordinate_scale":1,"has_skylight":true,"has_ceiling":false,"ambient_light":0,"infiniburn":"#minecraft:infiniburn_overworld","monster_spawn_light_level":0,"monster_spawn_block_light_limit":0}"##.into()),
            ] {
                jar.start_file(path, zip::write::SimpleFileOptions::default()).unwrap();
                jar.write_all(data.as_bytes()).unwrap();
            }
            jar.finish().unwrap();
        }
        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(
            plan.terrain,
            [Path::new("mods/garnet.jar"), Path::new("mods/sapphire.jar")]
        );
        assert_eq!(
            plan.fabric_mods
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["garnet", "sapphire"]
        );
    }

    #[test]
    fn discovers_unlisted_fabric_worldgen_and_rejects_executable_content() {
        let scratch = tempfile::tempdir().unwrap();
        let relative = Path::new("mods/custom-terrain.jar");
        let jar = scratch.path().join(relative);
        fs::create_dir(jar.parent().unwrap()).unwrap();
        let placement = r#"[
            {"type":"minecraft:count","count":4},
            {"type":"minecraft:in_square"},
            {"type":"minecraft:rarity_filter","chance":2},
            {"type":"minecraft:height_range","height":{"type":"minecraft:trapezoid","min_inclusive":{"absolute":-80},"max_inclusive":{"above_bottom":96}}},
            {"type":"minecraft:biome"}
        ]"#;
        let map_metadata = [
            (
                "data/c/worldgen/biome_colors.json",
                r#"{"minecraft:plains":{"r":1,"g":2,"b":3}}"#,
            ),
            ("data/c/worldgen/structure_icons.json", "{}"),
        ];
        let write_jar = |placement: &str, extra: Option<(&str, &str)>| {
            let mut archive = zip::ZipWriter::new(File::create(&jar).unwrap());
            let feature =
                format!(r#"{{"feature":"minecraft:ore_diamond_small","placement":{placement}}}"#);
            let entries = [
                (
                    "fabric.mod.json",
                    r#"{"schemaVersion":1,"id":"test_worldgen","version":"1.0","depends":{"minecraft":"26.3"}}"#,
                ),
                (
                    "data/minecraft/worldgen/placed_feature/ore_diamond.json",
                    feature.as_str(),
                ),
            ];
            for (name, data) in entries.into_iter().chain(map_metadata).chain(extra) {
                archive
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                archive.write_all(data.as_bytes()).unwrap();
            }
            archive.finish().unwrap();
        };
        let profile = ContentProfile::load().unwrap();
        write_jar(placement, None);
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(plan.fabric_mods[0].id, "test_worldgen");
        assert_eq!(plan.fabric_mods[0].source, relative.to_string_lossy());
        assert_eq!(plan.terrain, [relative]);

        let duplicate = jar.with_file_name("duplicate.jar");
        fs::copy(&jar, &duplicate).unwrap();
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("minecraft:ore_diamond se repite"), "{error}");
        fs::remove_file(duplicate).unwrap();

        for (name, detail) in [
            ("Injected.class", ".class"),
            ("data/c/worldgen/unrecognized.json", "unrecognized.json"),
            (
                "data/minecraft/worldgen/biome/plains.json",
                "biome/plains.json",
            ),
        ] {
            write_jar(placement, Some((name, "{}")));
            let error = profile
                .resolve(scratch.path(), None, false)
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains(detail), "{error}");
        }

        for (placement, detail) in [
            (
                r#"[{"type":"minecraft:count","count":256},{"type":"minecraft:count","count":256},{"type":"minecraft:count","count":5}]"#,
                "262144",
            ),
            (
                r#"[{"type":"minecraft:rarity_filter","chance":0}]"#,
                "chance",
            ),
            (
                r#"[{"type":"minecraft:height_range","height":{"type":"minecraft:uniform","min_inclusive":{"absolute":0,"above_bottom":0},"max_inclusive":{"absolute":8}}}]"#,
                "VerticalAnchor",
            ),
        ] {
            write_jar(placement, None);
            let error = profile
                .resolve(scratch.path(), None, false)
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains("ore_diamond.json"), "{error}");
            assert!(error.contains(detail), "{error}");
        }
    }

    #[test]
    fn describes_fabric_identity_in_a_multiloader_jar() {
        let scratch = tempfile::tempdir().unwrap();
        let jar = scratch.path().join("multiloader.jar");
        let mut archive = zip::ZipWriter::new(File::create(&jar).unwrap());
        for (name, data) in [
            ("META-INF/neoforge.mods.toml", "modLoader=\"javafml\""),
            ("fabric.mod.json", r#"{"id":"example","version":"1.2.3"}"#),
        ] {
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(data.as_bytes()).unwrap();
        }
        archive.finish().unwrap();
        assert_eq!(
            describe_mod(&jar).unwrap(),
            r#"mod Fabric "example" (versión "1.2.3")"#
        );
    }

    #[test]
    fn code_plugins_are_ordered_and_a_missing_dependency_names_its_jar() {
        let scratch = tempfile::tempdir().unwrap();
        let plugins = scratch.path().join("plugins");
        fs::create_dir(&plugins).unwrap();
        let write = |file: &str, descriptor: &str| {
            let mut jar = zip::ZipWriter::new(File::create(plugins.join(file)).unwrap());
            jar.start_file("plugin.yml", zip::write::SimpleFileOptions::default()).unwrap();
            jar.write_all(descriptor.as_bytes()).unwrap();
            jar.finish().unwrap();
        };
        write("addon.jar", "name: Addon\nmain: a.Addon\nversion: '1'\napi-version: '1.20'\ndepend: [Base]\n");
        let error = code_plugins(scratch.path(), None).unwrap_err().to_string();
        assert!(error.contains("addon.jar") && error.contains("Base"), "{error}");
        write("base.jar", "name: Base\nmain: b.Base\nversion: '1'\n");
        assert_eq!(code_plugins(scratch.path(), None).unwrap().len(), 2);
        write("future.jar", "name: Future\nmain: c.Future\nversion: '1'\napi-version: '27.1'\n");
        // A later `api-version` is not a plugin this server runs: it is left for the profile.
        assert_eq!(code_plugins(scratch.path(), None).unwrap().len(), 2);
        // The JAR of the CommandBlocker pilot runs through that pilot only.
        let pilot = Path::new("plugins/base.jar");
        let error = code_plugins(scratch.path(), Some(pilot)).unwrap_err().to_string();
        assert!(error.contains("addon.jar") && error.contains("Base"), "{error}");
        fs::remove_file(plugins.join("addon.jar")).unwrap();
        assert!(code_plugins(scratch.path(), Some(pilot)).unwrap().is_empty());
    }

    #[test]
    #[ignore = "set PUMPKIN_AOT_CONCAT_BUKKIT_JAR to the published SimpleJoinMessages 1.0 JAR"]
    fn discovers_an_unlisted_bukkit_jar_by_its_bytecode() {
        let path = std::env::var_os("PUMPKIN_AOT_CONCAT_BUKKIT_JAR").unwrap();
        let mut original = ZipArchive::new(File::open(path).unwrap()).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let relative = Path::new("plugins/renamed.jar");
        let destination = scratch.path().join(relative);
        fs::create_dir(destination.parent().unwrap()).unwrap();
        let create_variant = |dependency: bool, original: &mut ZipArchive<File>| {
            let mut jar = zip::ZipWriter::new(File::create(&destination).unwrap());
            for index in 0..original.len() {
                let mut entry = original.by_index(index).unwrap();
                if !entry.is_file() {
                    continue;
                }
                let descriptor = entry.name() == "plugin.yml";
                jar.start_file(entry.name(), zip::write::SimpleFileOptions::default())
                    .unwrap();
                io::copy(&mut entry, &mut jar).unwrap();
                if descriptor && dependency {
                    jar.write_all(b"\ndepend: [PluginNotInstalled]\n").unwrap();
                }
            }
            jar.set_comment("Different archive, same event code")
                .unwrap();
            jar.finish().unwrap();
        };
        create_variant(false, &mut original);
        let profile = ContentProfile::load().unwrap();
        let first = Path::new("plugins/first.jar");
        fs::copy(
            std::env::var_os("PUMPKIN_AOT_BUKKIT_JAR").unwrap(),
            scratch.path().join(first),
        )
        .unwrap();
        let plan = profile.resolve(scratch.path(), None, false).unwrap();
        assert_eq!(plan.plugins, [first, relative]);
        fs::copy(
            scratch.path().join(relative),
            scratch.path().join("plugins/copy.jar"),
        )
        .unwrap();
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("duplicado")
                && error.contains("plugins/copy.jar")
                && error.contains("plugins/renamed.jar"),
            "{error}"
        );
        fs::remove_file(scratch.path().join("plugins/copy.jar")).unwrap();
        fs::remove_file(scratch.path().join(first)).unwrap();
        assert_eq!(
            profile
                .resolve(scratch.path(), None, false)
                .unwrap()
                .plugins,
            [relative]
        );
        create_variant(true, &mut original);
        let error = profile
            .resolve(scratch.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("plugins/renamed.jar") && error.contains("depend"),
            "{error}"
        );
        assert!(!scratch.path().join(".aot-cache").exists());
    }

    #[test]
    #[ignore = "set PUMPKIN_FABRIC_COMMAND_FIXTURES to the output of fabric_commands.py"]
    fn discovers_commands_and_dimensions_in_the_same_jar() {
        let source = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_COMMAND_FIXTURES").unwrap());
        let instance = tempfile::tempdir().unwrap();
        let mods = instance.path().join("mods");
        fs::create_dir(&mods).unwrap();
        let jar = Path::new("mods/renamed.jar");
        fs::copy(
            source.join("hybrid_dimension.jar"),
            instance.path().join(jar),
        )
        .unwrap();
        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(instance.path(), None, false).unwrap();
        assert_eq!(plan.commands, [jar]);
        assert_eq!(plan.terrain, [jar]);
        assert_eq!(plan.fabric_mods.len(), 1);
        assert_eq!(plan.fabric_mods[0].id, "hybrid_dimension");
        let cache = tempfile::tempdir().unwrap();
        let module = pumpkin_hybrid_compat::aot::fabric_command::prepare_fabric_command(
            &instance.path().join(jar),
            cache.path(),
        )
        .unwrap();
        assert_eq!(module.identity.command, "commonentry");

        fs::copy(source.join("split_entries.jar"), mods.join("commands.jar")).unwrap();
        let error = profile
            .resolve(instance.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("comando /commonentry se repite"), "{error}");
        fs::remove_file(mods.join("commands.jar")).unwrap();
        fs::copy(
            source.join("hybrid_unknown_data.jar"),
            instance.path().join(jar),
        )
        .unwrap();
        let error = profile
            .resolve(instance.path(), None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("data/split/recipe/unknown.json"), "{error}");
        assert!(!instance.path().join(".aot-cache").exists());
        let error = pumpkin_hybrid_compat::aot::fabric_command::prepare_fabric_command(
            &instance.path().join(jar),
            cache.path(),
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("data/split/recipe/unknown.json"), "{error}");
        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 1);
    }

    #[test]
    fn empty_game_profile_is_valid_but_demo_requires_content() {
        let instance = tempfile::tempdir().unwrap();
        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(instance.path(), None, false).unwrap();
        assert!(plan.pot.is_none() && plan.tech_reborn.is_none() && plan.clumps.is_none());
        assert!(plan.plugins.is_empty() && plan.command_blocker.is_none());
        assert!(plan.fabric_mods.is_empty());
        assert!(profile.resolve(instance.path(), None, true).is_err());
    }

    #[test]
    fn copy_does_not_publish_changed_source_or_replace_a_target() {
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("source.jar");
        fs::write(&source, b"original").unwrap();
        let hash = checksum(&source).unwrap();
        let artifact = Artifact {
            role: "test",
            path: "mods/target.jar",
            hash: &hash,
            url: "",
        };
        let destination = scratch.path().join(artifact.path);

        fs::write(&source, b"changed").unwrap();
        let error = copy_verified_jar(&artifact, &source, scratch.path()).unwrap_err();
        assert!(error.to_string().contains("SHA-256 incorrecto al copiar"));
        assert!(!destination.exists());
        assert!(
            fs::read_dir(destination.parent().unwrap())
                .unwrap()
                .next()
                .is_none()
        );

        fs::write(&source, b"original").unwrap();
        fs::write(&destination, b"existing").unwrap();
        assert!(copy_verified_jar(&artifact, &source, scratch.path()).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"existing");
        fs::write(&destination, b"original").unwrap();
        copy_verified_jar(&artifact, &source, scratch.path()).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"original");
    }

    #[test]
    #[ignore = "set PUMPKIN_AOT_CONTENT_TEST_DIR and PUMPKIN_AOT_FABRIC_API_JAR"]
    fn client_copies_selected_jars_and_rejects_leftovers_before_installation() {
        let source = PathBuf::from(std::env::var_os("PUMPKIN_AOT_CONTENT_TEST_DIR").unwrap());
        let api = PathBuf::from(std::env::var_os("PUMPKIN_AOT_FABRIC_API_JAR").unwrap());
        let scratch = tempfile::tempdir().unwrap();
        let instance = scratch.path().join("server");
        let client = scratch.path().join("client");
        fs::create_dir_all(instance.join("mods")).unwrap();
        fs::create_dir_all(client.join("mods")).unwrap();
        fs::write(client.join("options.txt"), b"keep").unwrap();

        let mut profile = ContentProfile::load().unwrap();
        let [pot, machinery, _] = &profile.content;
        let original_pot = source.join(pot.path);
        fs::copy(&original_pot, instance.join("mods/renamed-pot.jar")).unwrap();
        fs::copy(&api, instance.join("mods/renamed-api.jar")).unwrap();
        let stale = client.join("mods/old-machinery.jar");
        fs::copy(source.join(machinery.path), &stale).unwrap();

        let error = profile
            .install_client(&client, Some(&instance))
            .unwrap_err()
            .to_string();
        assert!(error.contains("mods/old-machinery.jar"), "{error}");
        assert!(stale.exists());
        assert!(!client.join(pot.path).exists());
        assert!(!client.join(profile.fabric_api.path).exists());

        fs::remove_file(stale).unwrap();
        profile.content[0].url = "https://invalid.invalid/should-not-download.jar";
        profile.fabric_api.url = "https://invalid.invalid/should-not-download.jar";
        assert_eq!(
            profile.install_client(&client, Some(&instance)).unwrap(),
            Loader::Fabric
        );
        let pot = client.join(profile.content[0].path);
        assert_eq!(checksum(&pot).unwrap(), checksum(&original_pot).unwrap());
        assert_eq!(
            checksum(&client.join(profile.fabric_api.path)).unwrap(),
            checksum(&api).unwrap()
        );

        let renamed = client.join("mods/keep-renamed.jar");
        fs::rename(&pot, &renamed).unwrap();
        profile.install_client(&client, Some(&instance)).unwrap();
        assert!(renamed.is_file() && !pot.exists());
        assert_eq!(fs::read(client.join("options.txt")).unwrap(), b"keep");
    }

    #[test]
    #[ignore = "set PUMPKIN_AOT_FORGE_RANDOM_ITEM_JAR, PUMPKIN_AOT_CLUMPS_JAR and PUMPKIN_AOT_NEOFORGE_CLUMPS_JAR"]
    fn forge_discovers_the_original_jar_and_refuses_other_loaders() {
        let original = std::env::var_os("PUMPKIN_AOT_FORGE_RANDOM_ITEM_JAR").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let instance = scratch.path().join("server");
        fs::create_dir_all(instance.join("mods")).unwrap();
        let renamed = Path::new("mods/renamed.jar");
        fs::copy(original, instance.join(renamed)).unwrap();
        fs::write(instance.join("pumpkin.toml"), "[mods]\nloader = \"forge\"\n").unwrap();
        let profiles = ContentProfile::load().unwrap();
        let plan = profiles.resolve(&instance, None, false).unwrap();
        assert_eq!(plan.loader, Loader::Forge);
        assert_eq!(plan.random_item.as_deref(), Some(renamed));
        assert!(plan.fabric_mods.is_empty());
        assert!(profiles.resolve(&instance, None, true).is_err());
        let client = scratch.path().join("client");
        assert_eq!(
            profiles.install_client(&client, Some(&instance)).unwrap(),
            Loader::Forge
        );
        assert!(!client.join("mods").exists());

        let mixed = instance.join("mods/other.jar");
        for variable in ["PUMPKIN_AOT_CLUMPS_JAR", "PUMPKIN_AOT_NEOFORGE_CLUMPS_JAR"] {
            fs::copy(std::env::var_os(variable).unwrap(), &mixed).unwrap();
            let error = profiles.resolve(&instance, None, false).err().unwrap();
            assert!(
                error.to_string().contains("mods/other.jar") && error.to_string().contains("declara Forge"),
                "{error}"
            );
            assert!(profiles.install_forge(&instance, false).is_err());
        }
    }

    #[test]
    #[ignore = "set PUMPKIN_AOT_NEOFORGE_CLUMPS_JAR and PUMPKIN_AOT_CLUMPS_JAR"]
    fn discovers_clumps_neoforge_and_rejects_a_mixed_loader_instance() {
        let source = PathBuf::from(std::env::var_os("PUMPKIN_AOT_NEOFORGE_CLUMPS_JAR").unwrap());
        let fabric = PathBuf::from(std::env::var_os("PUMPKIN_AOT_CLUMPS_JAR").unwrap());
        let scratch = tempfile::tempdir().unwrap();
        let instance = scratch.path().join("instance");
        fs::create_dir_all(instance.join("mods")).unwrap();
        let renamed = Path::new("mods/experiencia.jar");
        fs::copy(source, instance.join(renamed)).unwrap();
        fs::write(instance.join("pumpkin.toml"), "[mods]\nloader = \"neoforge\"\n").unwrap();

        let profile = ContentProfile::load().unwrap();
        let plan = profile.resolve(&instance, None, false).unwrap();
        assert_eq!(plan.loader, Loader::NeoForge);
        assert_eq!(plan.clumps.as_deref(), Some(renamed));
        assert!(plan.fabric_mods.is_empty());
        assert!(profile.resolve(&instance, None, true).is_err());
        let client = scratch.path().join("client");
        assert_eq!(
            profile.install_client(&client, Some(&instance)).unwrap(),
            Loader::NeoForge
        );
        assert!(!client.join("mods").exists());

        fs::copy(fabric, instance.join("mods/fabric.jar")).unwrap();
        let error = profile.resolve(&instance, None, false).err().unwrap();
        assert!(
            error.to_string().contains("mods/fabric.jar") && error.to_string().contains("declara NeoForge"),
            "{error}"
        );
        assert!(profile.install_neoforge(&instance, false).is_err());
        assert!(profile.install(&instance, false, false).is_err());
        assert!(!instance.join("plugins").exists());
    }

    #[test]
    #[ignore = "set PUMPKIN_AOT_CONTENT_TEST_DIR to an instance prepared with prepare-content-aot --command-blocker --teleport-commands"]
    fn resolves_original_jars_after_rename_and_rejects_conflicts() {
        let source = PathBuf::from(std::env::var_os("PUMPKIN_AOT_CONTENT_TEST_DIR").unwrap());
        let scratch = tempfile::tempdir().unwrap();
        let world = scratch.path();
        let profile = ContentProfile::load().unwrap();
        fs::create_dir(world.join("mods")).unwrap();
        fs::create_dir(world.join("plugins")).unwrap();
        for (artifact, local_name) in profile.content.iter().zip([
            "mods/cocina.jar",
            "mods/maquinas.jar",
            "mods/experiencia.JAR",
        ]) {
            fs::copy(source.join(artifact.path), world.join(local_name)).unwrap();
        }
        let plugin = "plugins/anuncios.jar";
        fs::copy(
            source.join(profile.default_announcement.path),
            world.join(plugin),
        )
        .unwrap();

        let plan = profile.resolve(world, None, false).unwrap();
        assert_eq!(plan.pot.as_deref(), Some(Path::new("mods/cocina.jar")));
        assert_eq!(
            plan.tech_reborn.as_deref(),
            Some(Path::new("mods/maquinas.jar"))
        );
        assert_eq!(
            plan.clumps.as_deref(),
            Some(Path::new("mods/experiencia.JAR"))
        );
        assert_eq!(plan.plugins, [Path::new(plugin)]);
        assert_eq!(plan.teleport, None);
        assert!(plan.fabric_mods.iter().any(|module| {
            module.id == "reborncore"
                && module.version == "6.2.1"
                && module.source == "mods/maquinas.jar!/META-INF/jars/RebornCore-6.2.1.jar"
        }));
        assert!(plan.fabric_mods.iter().any(|module| {
            module.id == "team_reborn_energy"
                && module.version == "5.0.0"
                && module.source == "mods/maquinas.jar!/META-INF/jars/energy-5.0.0.jar"
        }));
        profile.install(world, false, false).unwrap();
        assert!(!world.join(profile.content[0].path).exists());
        assert!(!world.join(profile.default_announcement.path).exists());

        let homes = "mods/hogares.jar";
        fs::copy(source.join(profile.teleport.path), world.join(homes)).unwrap();
        let plan = profile.resolve(world, None, false).unwrap();
        assert_eq!(plan.teleport, Some(PathBuf::from(homes)));
        profile.install(world, false, true).unwrap();
        assert!(!world.join(profile.teleport.path).exists());
        fs::copy(world.join(homes), world.join(profile.teleport.path)).unwrap();
        let error = profile
            .resolve(world, None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("teleport-commands duplicado"), "{error}");
        fs::remove_file(world.join(profile.teleport.path)).unwrap();

        let duplicate = world.join("mods/copia.jar");
        fs::copy(world.join(plan.pot.as_ref().unwrap()), &duplicate).unwrap();
        let error = profile
            .resolve(world, None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("farmers-delight duplicado"), "{error}");
        fs::remove_file(duplicate).unwrap();

        let other = world.join("mods/otro.jar");
        let mut archive = zip::ZipWriter::new(File::create(&other).unwrap());
        archive
            .start_file(
                "META-INF/neoforge.mods.toml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        archive.write_all(b"modLoader=\"javafml\"").unwrap();
        archive.finish().unwrap();
        let error = profile
            .resolve(world, None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("mods/otro.jar: JAR de NeoForge"), "{error}");
        fs::remove_file(other).unwrap();

        let blocker = "plugins/filtro.jar";
        fs::copy(source.join(profile.blocker.path), world.join(blocker)).unwrap();
        let error = profile
            .resolve(world, None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(BLOCKER_CONFIG), "{error}");
        profile.install(world, true, false).unwrap();
        let config = world.join(BLOCKER_CONFIG);
        let custom = "Mode: BLACKLIST\nCommands: [/tell]\n";
        fs::write(&config, custom).unwrap();
        profile.install(world, true, false).unwrap();
        assert_eq!(fs::read_to_string(config).unwrap(), custom);
        let plan = profile.resolve(world, None, false).unwrap();
        assert_eq!(plan.command_blocker, Some(PathBuf::from(blocker)));
        assert_eq!(plan.plugins, [Path::new(plugin)]);
        let duplicate = world.join("plugins/duplicado.jar");
        fs::copy(world.join(blocker), &duplicate).unwrap();
        let error = profile
            .resolve(world, Some(plugin), false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("CommandBlocker duplicado"), "{error}");
        fs::remove_file(duplicate).unwrap();

        fs::copy(world.join(plugin), world.join("plugins/segundo.jar")).unwrap();
        let error = profile
            .resolve(world, None, false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("plugin Bukkit HNoJoinMessage duplicado"),
            "{error}"
        );
        assert_eq!(
            profile.resolve(world, Some(plugin), false).unwrap().plugins,
            [Path::new(plugin)]
        );
        fs::remove_file(world.join(plan.clumps.unwrap())).unwrap();
        let error = profile
            .resolve(world, Some(plugin), true)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("falta clumps"), "{error}");
        let selected = profile.resolve(world, Some(plugin), false).unwrap();
        assert!(selected.clumps.is_none());
        assert_eq!(selected.fabric_mods.len(), 5);
        assert!(!world.join(".aot-cache").exists());
    }
}
