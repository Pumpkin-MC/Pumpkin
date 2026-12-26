use pumpkin_config::{BasicConfiguration, PumpkinConfig};
use pumpkin_core::block::entities::dynamic_block_entity_ids;
use pumpkin_core::data::VanillaData;
use pumpkin_core::data::datapack::DatapackManager;
use pumpkin_core::plugin::loader::PluginLoader;
use pumpkin_core::server::{AdditionalDimension, ServerContent};
use pumpkin_core::world::{BlockFlags, World};
use pumpkin_core::{PumpkinServer, net::java::install_fabric_registry_payload};
use pumpkin_data::block_properties::BLOCK_ENTITY_TYPES;
use pumpkin_data::{Block, BlockId};
use pumpkin_data::{data_component::DataComponent, item::Item};
use pumpkin_hybrid_compat::{
    Result,
    fabric_sync::{Registry, encode},
};
use pumpkin_nbt::NbtCompound;
use pumpkin_protocol::codec::data_component::{component_wire_id, install_fabric_component_ids};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::chunk::io::converter::{RegionFormat, parse_region_file_name};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions, TryLockError},
    io::{ErrorKind, Write},
    net::SocketAddr,
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{
    add_pot,
    aot_plugins::{BukkitAnnouncements, PilotLoader},
    dimensions::LoadedDimensions,
    fixture_stack, load_test_chunk, place_pot, write_fixture_pot,
};

pub struct Extensions {
    pub has_cooking_pot: bool,
    pub bukkit: Vec<PathBuf>,
    pub clumps: Option<PathBuf>,
    pub blocker: Option<PathBuf>,
    pub teleport: Option<PathBuf>,
    pub random_item: Option<PathBuf>,
    pub fabric_commands: Vec<PathBuf>,
    pub dimensions: LoadedDimensions,
    pub saved_biomes: BTreeMap<String, String>,
    pub saved_structure_sets: BTreeMap<String, String>,
    pub datapacks: DatapackManager,
    pub generator: Option<PathBuf>,
}

const WORLD_PROFILE: &str = ".pumpkin-hybrid-fabric-26.3";
const WORLD_MODS: [&str; 4] = [
    "farmers-delight",
    "tech-reborn",
    "clumps",
    "everyminingdimension",
];

fn save_world_mods(
    world: &Path,
    selected: [bool; 4],
    dimensions: &BTreeMap<String, String>,
    biomes: &BTreeMap<String, String>,
    structure_sets: &BTreeMap<String, String>,
) -> Result<()> {
    let marker = world.join(WORLD_PROFILE);
    let previous = fs::read_to_string(&marker)?;
    let mut required = [false; 4];
    let mut required_entries = BTreeMap::new();
    if previous.is_empty() {
        // Empty markers on saved worlds predate selectable mods and imply the full profile.
        required[..3].fill(world.join("level.dat").try_exists()?);
    } else {
        let mut lines = previous.lines();
        if lines.next() != Some("v1") {
            return Err(format!("{}: versión de perfil desconocida", marker.display()).into());
        }
        for role in lines {
            if let Some((kind @ ("dimension" | "biome" | "structure_set"), entry)) =
                role.split_once(' ')
                && let Some((key, fingerprint)) = entry.split_once(' ')
            {
                if required_entries.insert((kind, key), fingerprint).is_some() {
                    return Err(format!(
                        "{}: clave persistente duplicada {kind} {key}",
                        marker.display()
                    )
                    .into());
                }
                continue;
            }
            let index = WORLD_MODS
                .iter()
                .position(|candidate| *candidate == role)
                .ok_or_else(|| {
                    format!("{}: mod persistente desconocido {role:?}", marker.display())
                })?;
            if std::mem::replace(&mut required[index], true) {
                return Err(
                    format!("{}: mod persistente duplicado {role:?}", marker.display()).into(),
                );
            }
        }
    }
    for ((role, required), present) in WORLD_MODS.into_iter().zip(required).zip(selected) {
        if required && !present {
            return Err(format!(
                "{}: falta el JAR de {role} requerido por el mundo",
                world.display()
            )
            .into());
        }
    }
    for ((kind, key), fingerprint) in &required_entries {
        let (entries, resource, definition) = match *kind {
            "dimension" => (dimensions, "la dimensión", "de la dimensión"),
            "structure_set" => (structure_sets, "el conjunto", "del conjunto"),
            _ => (biomes, "el bioma", "del bioma"),
        };
        match entries.get(*key).map(String::as_str) {
            Some(actual) if actual == *fingerprint => {}
            Some(_) => {
                return Err(format!(
                    "{}: cambió la definición {definition} {key}",
                    world.display()
                )
                .into());
            }
            None => {
                return Err(format!(
                    "{}: falta {resource} {key} en el perfil requerido por el mundo",
                    world.display()
                )
                .into());
            }
        }
    }
    if previous.is_empty()
        || required != selected
        || required_entries.len() != dimensions.len() + biomes.len() + structure_sets.len()
    {
        let mut next = tempfile::NamedTempFile::new_in(world)?;
        writeln!(next, "v1")?;
        for (role, present) in WORLD_MODS.into_iter().zip(selected) {
            if present {
                writeln!(next, "{role}")?;
            }
        }
        for (key, fingerprint) in dimensions {
            writeln!(next, "dimension {key} {fingerprint}")?;
        }
        for (key, fingerprint) in biomes {
            writeln!(next, "biome {key} {fingerprint}")?;
        }
        for (key, fingerprint) in structure_sets {
            writeln!(next, "structure_set {key} {fingerprint}")?;
        }
        next.as_file().sync_all()?;
        next.persist(marker)?;
        File::open(world)?.sync_all()?;
    }
    Ok(())
}

pub struct Demo {
    pub block: &'static Block,
    pub generator: Option<&'static Block>,
    pub reload: bool,
}

pub enum Listen {
    Local(NonZeroU16),
    Online(SocketAddr),
}

impl Listen {
    pub fn parse(value: &str, play: bool) -> Result<Self> {
        if let Ok(port) = value.parse::<NonZeroU16>() {
            return Ok(Self::Local(port));
        }
        if play
            && let Ok(address) = value.parse::<SocketAddr>()
            && address.port() != 0
        {
            return Ok(Self::Online(address));
        }
        Err("El modo local requiere un puerto válido. La escucha autenticada requiere --play y una dirección IP con puerto.".into())
    }

    pub fn configure(self, config: &mut PumpkinConfig) {
        let java = &mut config.advanced.networking.java;
        java.enabled = true;
        match self {
            Self::Local(port) => {
                java.address = ([127, 0, 0, 1], port.get()).into();
                java.online_mode = false;
                java.encryption = false;
            }
            Self::Online(address) => {
                java.address = address;
                java.online_mode = true;
                java.encryption = true;
                java.authentication.enabled = true;
                config.advanced.networking.proxy = Default::default();
            }
        }
    }
}

pub fn prepare_world(
    config: &BasicConfiguration,
    demo_reload: Option<bool>,
    additional: &[AdditionalDimension],
) -> Result<File> {
    let world = config.get_world_path();
    fs::create_dir_all(&world)?;
    let path = world.join(".pumpkin-hybrid.lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(format!(
                "{}: el mundo ya está abierto en Pumpkin Hybrid",
                world.display()
            )
            .into());
        }
        Err(TryLockError::Error(error)) => {
            return Err(format!("{}: {error}", path.display()).into());
        }
    }
    check_anvil_world(&world, config, additional)?;
    let has_level = world.join("level.dat").try_exists()?;
    let profile = world.join(WORLD_PROFILE);
    let owned = profile.try_exists()?;
    match demo_reload {
        None if has_level && !owned => {
            return Err(format!(
                "{}: mundo externo al perfil. Selecciona un directorio nuevo en default_level_name.",
                world.display()
            ).into());
        }
        None if !owned => {
            File::create_new(profile)?;
        }
        Some(reload) if owned || reload != has_level => {
            return Err(format!("Estado inesperado del mundo {}", world.display()).into());
        }
        _ => {}
    }
    Ok(lock)
}

pub fn stop_on_signal() -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::spawn(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        pumpkin_core::stop_server();
    });
    Ok(())
}

fn check_anvil_world(
    world: &Path,
    config: &BasicConfiguration,
    additional: &[AdditionalDimension],
) -> Result<()> {
    let has_level = world.join("level.dat").try_exists()?;
    if !has_level
        && (world.join("level.dat_old").try_exists()?
            || world
                .join("data/minecraft/world_gen_settings.dat")
                .try_exists()?)
    {
        return Err(missing_level(world));
    }
    // Match Pumpkin's canonical layout and its fallbacks before it can convert and remove regions.
    for (enabled, name, legacy) in [
        (true, "overworld", ""),
        (config.allow_nether, "the_nether", "DIM-1"),
        (config.allow_end, "the_end", "DIM1"),
    ] {
        if !enabled {
            continue;
        }
        let canonical = world.join("dimensions").join("minecraft").join(name);
        let legacy = world.join(legacy);
        let dimension = if !canonical.try_exists()? && legacy.join("region").try_exists()? {
            legacy
        } else {
            canonical
        };
        check_dimension_regions(world, &dimension, has_level)?;
    }
    for entry in additional.iter().filter(|entry| {
        entry.registry_entry.is_some() || !entry.dimension.minecraft_name.starts_with("minecraft:")
    }) {
        let (namespace, name) = entry
            .dimension
            .minecraft_name
            .split_once(':')
            .ok_or("Nombre de dimensión sin namespace")?;
        let dimension = world.join("dimensions").join(namespace).join(name);
        check_dimension_regions(world, &dimension, has_level)?;
    }
    Ok(())
}

fn check_dimension_regions(world: &Path, dimension: &Path, has_level: bool) -> Result<()> {
    for storage in ["region", "entities"] {
        let folder = dimension.join(storage);
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{}: {error}", folder.display()).into()),
        };
        for entry in entries {
            let entry = entry?;
            let Some((_, format)) = entry.file_name().to_str().and_then(parse_region_file_name)
            else {
                continue;
            };
            if format != RegionFormat::Anvil {
                return Err(format!(
                    "{}: formato {}. El perfil Fabric 26.3 abre mundos Anvil.",
                    entry.path().display(),
                    format.name()
                )
                .into());
            }
            if !has_level {
                return Err(missing_level(world));
            }
        }
    }
    Ok(())
}

fn missing_level(world: &Path) -> Box<dyn std::error::Error> {
    format!(
        "{}: falta level.dat en un mundo existente. Restaura los metadatos del mundo antes de arrancar.",
        world.display()
    ).into()
}

pub async fn run(
    mut config: PumpkinConfig,
    demo: Option<Demo>,
    extensions: Extensions,
    listen: Listen,
) -> Result<()> {
    listen.configure(&mut config);
    let check_enabled = |name: &str| {
        if !config.advanced.plugins.enabled
            || config
                .advanced
                .plugins
                .overrides
                .get(name)
                .is_some_and(|plugin| !plugin.enabled)
        {
            Err(format!("El piloto {name} está desactivado en pumpkin.toml"))
        } else {
            Ok(())
        }
    };
    let cache = Path::new(".aot-cache");
    let mut loaders = Vec::new();
    let has_generator = extensions.generator.is_some();
    let has_clumps = extensions.clumps.is_some();
    let has_cooking_pot = extensions.has_cooking_pot;
    if let Some(jar) = extensions.generator {
        let loader = super::reborn_payload::loader(jar.canonicalize()?);
        check_enabled(loader.name())?;
        loaders.push(Arc::new(loader));
    }
    let has_bukkit = !extensions.bukkit.is_empty();
    let announcements = Arc::new(BukkitAnnouncements::default());
    for jar in extensions.bukkit {
        let loader = PilotLoader::bukkit(jar.canonicalize()?, cache, &announcements)?;
        check_enabled(loader.name())?;
        loaders.push(Arc::new(loader));
    }
    if let Some(jar) = extensions.blocker {
        check_enabled(super::command_blocker::NAME)?;
        loaders.push(Arc::new(PilotLoader::command_blocker(
            jar.canonicalize()?,
            cache,
        )?));
    }
    if let Some(jar) = extensions.teleport {
        use super::teleport_commands;

        check_enabled(teleport_commands::NAME)?;
        loaders.push(Arc::new(teleport_commands::loader(
            jar.canonicalize()?,
            cache,
            &config.basic.get_world_path(),
        )?));
    }
    if let Some(jar) = extensions.random_item {
        let loader = super::random_item::loader(jar.canonicalize()?, cache)?;
        check_enabled(loader.name())?;
        loaders.push(Arc::new(loader));
    }
    for jar in extensions.fabric_commands {
        let loader = super::fabric_command::loader(jar.canonicalize()?, cache)?;
        check_enabled(loader.name())?;
        loaders.push(Arc::new(loader));
    }
    // The commands a mod's mixins register in `Commands`' constructor.
    if let Some(loader) = super::server_mixins::command_loader()? {
        check_enabled(loader.name())?;
        loaders.push(Arc::new(loader));
    }
    // Bukkit plugins compiled whole, after the mods, in their load order.
    for loader in super::server_mixins::bukkit::loaders() {
        check_enabled(loader.name())?;
        loaders.push(Arc::new(loader));
    }
    if let Some(loader) = super::midnight::loader() {
        check_enabled(loader.name())?;
        loaders.push(Arc::new(loader));
    }
    if let Some(jar) = extensions.clumps {
        check_enabled("Clumps")?;
        super::clumps::install(&jar, cache)?;
    }
    install_fabric_component_ids(has_generator, has_cooking_pot)?;
    // A code mod's component types, which its initializers registered, are synced too.
    let mod_components = !pumpkin_data::mod_component::registered().is_empty();
    if let Some((release, version)) = super::multiversion::pinned()? {
        if let Some((channel, payloads)) = super::multiversion::registry_sync(&release, version)? {
            install_fabric_registry_payload(channel, payloads)?;
        }
    } else if has_generator || has_cooking_pot || extensions.dimensions.has_mining || mod_components {
        let payload = registry_payload()?;
        println!(
            "Fabric registry payload from Pumpkin ({} bytes)",
            payload.len()
        );
        install_fabric_registry_payload("fabric:registry/sync", vec![payload.into_boxed_slice()])?;
    }

    if demo.is_none() {
        save_world_mods(
            &config.basic.get_world_path(),
            [
                has_cooking_pot,
                has_generator,
                has_clumps,
                extensions.dimensions.has_mining,
            ],
            &extensions.dimensions.saved,
            &extensions.saved_biomes,
            &extensions.saved_structure_sets,
        )?;
    }

    config.advanced.networking.bedrock.enabled = false;
    config.advanced.networking.query.enabled = false;
    config.advanced.networking.lan_broadcast.enabled = false;
    config.advanced.networking.management.enabled = false;
    config.telemetry.enabled = false;
    let mut loaders_dyn: Vec<Arc<dyn PluginLoader>> = loaders
        .iter()
        .cloned()
        .map(|loader| loader as Arc<dyn PluginLoader>)
        .collect();
    // Pumpkin's WASM plugins in `plugins/`, through its versioned plugin API, as upstream's
    // binary loads them.
    loaders_dyn.push(Arc::new(pumpkin_wasm_host::WasmPluginLoader::new(
        config.advanced.plugins.verify_signatures,
    )));
    let app = PumpkinServer::new_with_content(
        config.basic,
        config.advanced,
        config.telemetry,
        VanillaData::load(),
        loaders_dyn,
        ServerContent {
            additional_dimensions: extensions.dimensions.entries,
            datapacks: extensions.datapacks,
        },
        true,
    )
    .await?;
    force_difficulty(&app.server);
    if let Some((release, version)) = super::multiversion::pinned()? {
        super::multiversion::register(&app.server, release, version);
    }
    if has_bukkit {
        announcements.register(&app.server);
    }
    for loader in loaders {
        loader.activate(&app).await?;
    }
    // Pumpkin's own plugins in `plugins/` (WASM), which its plugin manager finds by file.
    app.init_plugins().await;
    super::server_mixins::server_started(&app.server);
    if let Some(demo) = demo {
        let world = load_test_chunk(&app.server).await?;
        if !demo.reload {
            seed_demo(&world, demo);
        }
    }
    crate::world_portals::open(&app.server)?;
    pumpkin_hybrid_compat::aot::trim_memory();
    println!("FABRIC_EXPERIMENT_READY");
    let server = app.server.clone();
    app.start().await;
    super::server_mixins::server_stopped(&server);
    Ok(())
}

/// Vanilla's dedicated server applies `difficulty` from its properties on every start
/// (`forceDifficulty`). Pumpkin creates every world at Normal and only reads `default_difficulty`
/// in its management hub, so a "peaceful" server ticked monsters. Hardcore is left alone: Pumpkin
/// already forced Hard and locked it when it loaded the world.
fn force_difficulty(server: &pumpkin_core::server::Server) {
    if server.basic_config.hardcore {
        return;
    }
    let difficulty = server.basic_config.default_difficulty;
    let worlds = server.worlds.load();
    // The ticker already runs and updates the same `LevelData` (map ids, the wandering trader),
    // so a compare-and-retry `rcu`, never load-clone-store, which could drop its update.
    for info in
        std::iter::once(&server.level_info).chain(worlds.iter().map(|world| &world.level_info))
    {
        info.rcu(|current| {
            let mut next = (**current).clone();
            next.difficulty = difficulty;
            next
        });
    }
}

fn seed_demo(
    world: &Arc<World>,
    Demo {
        block, generator, ..
    }: Demo,
) {
    for x in 0..=5 {
        for z in 2..=5 {
            world.set_block_state(
                &BlockPos::new(x, 149, z),
                Block::STONE.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
        }
    }
    add_pot(world, block, 1, true, 99);
    add_pot(world, block, 3, false, 9);
    let pos = place_pot(world, block, 5, false);
    let mut inventory = NbtCompound::new();
    inventory.put_list(
        "Items",
        vec![
            fixture_stack(0, "farmersdelight:rice", 62),
            fixture_stack(6, "farmersdelight:cooked_rice", 1),
            fixture_stack(7, "minecraft:bowl", 62),
            fixture_stack(8, "farmersdelight:cooked_rice", 2),
        ],
    );
    let mut container = NbtCompound::new();
    container.put_string("id", "minecraft:glass_bottle".into());
    container.put_int("count", 1);
    let mut nbt = NbtCompound::new();
    nbt.put_compound("Inventory", inventory);
    nbt.put_compound("Container", container);
    write_fixture_pot(world, pos, nbt);
    if let Some(generator) = generator {
        super::generator::seed(world, generator);
        super::energy::seed(world, generator);
        super::cable::seed_lines(world, generator);
    }
}

fn registry_payload() -> Result<Vec<u8>> {
    let blocks: Vec<_> = (0..Block::vanilla_block_count())
        .filter_map(BlockId::new)
        .map(Block::from_id)
        .chain(Block::dynamic_blocks())
        .map(|block| (block.resource_location(), block.id.as_u16()))
        .collect();
    let block_ids: Vec<_> = blocks.iter().map(|(key, id)| (key.as_ref(), *id)).collect();
    let items: Vec<_> = (0..Item::vanilla_count())
        .filter_map(Item::from_vanilla_id)
        .chain(Item::dynamic_items())
        .map(|item| (item.resource_location(), item.id))
        .collect();
    let item_ids: Vec<_> = items.iter().map(|(key, id)| (key.as_ref(), *id)).collect();
    let vanilla_types: Vec<_> = BLOCK_ENTITY_TYPES
        .iter()
        .map(|name| format!("minecraft:{name}"))
        .collect();
    let mut block_entity_ids: Vec<_> = vanilla_types
        .iter()
        .enumerate()
        .map(|(id, key)| (key.as_str(), id as u16))
        .collect();
    for (key, id) in dynamic_block_entity_ids() {
        block_entity_ids.push((key, id));
    }
    let mut registries = vec![
        Registry {
            key: "minecraft:block",
            optional: false,
            entries: &block_ids,
        },
        Registry {
            key: "minecraft:item",
            optional: false,
            entries: &item_ids,
        },
        Registry {
            key: "minecraft:block_entity_type",
            optional: false,
            entries: &block_entity_ids,
        },
    ];
    let component_ids: Vec<_> = (0..=DataComponent::CookingPotContainer.to_id())
        .filter_map(DataComponent::try_from_id)
        .chain(pumpkin_data::mod_component::registered())
        .filter_map(|component| Some((component.to_name(), component_wire_id(component)?.into())))
        .collect();
    registries.push(Registry {
        key: "minecraft:data_component_type",
        optional: false,
        entries: &component_ids,
    });
    encode(&registries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_keeps_local_trials_and_requires_direct_authentication_on_other_binds() {
        let mut config = PumpkinConfig::default();
        config.advanced.networking.java.motd = "compat".into();
        config.advanced.networking.java.authentication.enabled = false;
        config.advanced.networking.proxy.enabled = true;
        config.advanced.networking.proxy.bungeecord.enabled = true;
        config.advanced.networking.proxy.velocity.enabled = true;
        config.advanced.networking.proxy.vine.enabled = true;

        Listen::parse("25593", false)
            .unwrap()
            .configure(&mut config);
        let java = &config.advanced.networking.java;
        assert_eq!(
            java.address,
            "127.0.0.1:25593".parse::<SocketAddr>().unwrap()
        );
        assert!(!java.online_mode && !java.encryption);

        Listen::parse("[::1]:25594", true)
            .unwrap()
            .configure(&mut config);
        let java = &config.advanced.networking.java;
        assert_eq!(java.address, "[::1]:25594".parse::<SocketAddr>().unwrap());
        assert!(java.enabled && java.online_mode && java.encryption && java.authentication.enabled);
        let proxy = &config.advanced.networking.proxy;
        assert!(
            !proxy.enabled
                && !proxy.bungeecord.enabled
                && !proxy.velocity.enabled
                && !proxy.vine.enabled
        );
        assert_eq!(java.motd, "compat");
        assert!(Listen::parse("0.0.0.0:25595", false).is_err());
        assert!(Listen::parse("0.0.0.0:0", true).is_err());
        assert!(Listen::parse("0", true).is_err());
    }

    #[test]
    fn play_accepts_anvil_and_rejects_regions_pumpkin_would_convert() {
        let world = tempfile::tempdir().unwrap();
        let mut config = BasicConfiguration {
            default_level_name: world.path().display().to_string(),
            allow_nether: false,
            ..Default::default()
        };
        let overworld = world.path().join("region");
        let nether = world.path().join("dimensions/minecraft/the_nether/region");
        fs::create_dir_all(&overworld).unwrap();
        fs::create_dir_all(&nether).unwrap();
        fs::write(world.path().join("level.dat"), b"metadata").unwrap();
        fs::write(overworld.join("r.0.0.mca"), b"anvil").unwrap();
        let foreign = nether.join("r.0.0.pump");
        fs::write(&foreign, b"pump").unwrap();
        check_anvil_world(world.path(), &config, &[]).unwrap();

        config.allow_nether = true;
        let error = check_anvil_world(world.path(), &config, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("r.0.0.pump: formato pump"), "{error}");
        assert_eq!(fs::read(&foreign).unwrap(), b"pump");

        config.allow_nether = false;
        let legacy = overworld.join("r.-1.1.linear");
        fs::write(&legacy, b"linear").unwrap();
        let error = check_anvil_world(world.path(), &config, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("r.-1.1.linear: formato linear"), "{error}");
        assert_eq!(fs::read(&legacy).unwrap(), b"linear");
    }

    #[test]
    fn play_releases_the_exclusive_world_lock_when_stopped() {
        let world = tempfile::tempdir().unwrap();
        let config = BasicConfiguration {
            default_level_name: world.path().display().to_string(),
            ..Default::default()
        };
        let first = prepare_world(&config, None, &[]).unwrap();
        fs::write(world.path().join("level.dat"), b"metadata").unwrap();
        let error = prepare_world(&config, Some(true), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("el mundo ya está abierto"), "{error}");
        drop(first);
        assert!(prepare_world(&config, None, &[]).is_ok());
        assert!(prepare_world(&config, Some(true), &[]).is_err());
    }

    #[test]
    fn world_profile_allows_additions_and_preserves_persistent_mod_requirements() {
        let world = tempfile::tempdir().unwrap();
        let marker = world.path().join(WORLD_PROFILE);
        File::create_new(&marker).unwrap();
        save_world_mods(
            world.path(),
            [false; 4],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&marker).unwrap(), "v1\n");
        fs::write(world.path().join("level.dat"), b"metadata").unwrap();
        save_world_mods(
            world.path(),
            [false, true, false, false],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let error = save_world_mods(
            world.path(),
            [false, false, true, false],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("falta el JAR de tech-reborn"), "{error}");
        assert_eq!(fs::read_to_string(&marker).unwrap(), "v1\ntech-reborn\n");
        save_world_mods(
            world.path(),
            [true, true, true, false],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let full = fs::read_to_string(&marker).unwrap();
        assert_eq!(full, "v1\nfarmers-delight\ntech-reborn\nclumps\n");

        fs::write(&marker, "").unwrap();
        let legacy = save_world_mods(
            world.path(),
            [true, true, false, false],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(legacy.contains("falta el JAR de clumps"), "{legacy}");
        assert_eq!(fs::read_to_string(&marker).unwrap(), "");
        save_world_mods(
            world.path(),
            [true, true, true, false],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&marker).unwrap(), full);
        save_world_mods(
            world.path(),
            [true; 4],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let with_mining = fs::read_to_string(&marker).unwrap();
        let error = save_world_mods(
            world.path(),
            [true, true, true, false],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("falta el JAR de everyminingdimension"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&marker).unwrap(), with_mining);
    }

    #[test]
    fn play_rejects_a_saved_world_without_level_metadata() {
        let world = tempfile::tempdir().unwrap();
        let config = BasicConfiguration::default();
        let region = world.path().join("region");
        fs::create_dir(&region).unwrap();
        let chunk = region.join("r.0.0.mca");
        fs::write(&chunk, b"existing terrain").unwrap();
        let error = check_anvil_world(world.path(), &config, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("falta level.dat"), "{error}");
        assert_eq!(fs::read(&chunk).unwrap(), b"existing terrain");
        assert!(!world.path().join("level.dat").exists());
    }

    #[test]
    fn saved_world_requires_the_same_dimension_definitions() {
        let world = tempfile::tempdir().unwrap();
        let marker = world.path().join(WORLD_PROFILE);
        fs::write(&marker, "v1\n").unwrap();
        let selected = [false; 4];
        let mut dimensions = BTreeMap::from([("demo:flat".into(), "original".into())]);
        save_world_mods(
            world.path(),
            selected,
            &dimensions,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let contents = fs::read_to_string(&marker).unwrap();
        assert_eq!(contents, "v1\ndimension demo:flat original\n");
        save_world_mods(
            world.path(),
            selected,
            &dimensions,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        dimensions.insert("demo:other".into(), "other".into());

        for (supplied, diagnostic) in [
            (None, "falta la dimensión"),
            (Some("different"), "cambió la definición"),
        ] {
            let mut edited = dimensions.clone();
            edited.remove("demo:flat");
            if let Some(fingerprint) = supplied {
                edited.insert("demo:flat".into(), fingerprint.into());
            }
            let error = save_world_mods(
                world.path(),
                selected,
                &edited,
                &BTreeMap::new(),
                &BTreeMap::new(),
            )
            .unwrap_err();
            assert!(error.to_string().contains(diagnostic), "{error}");
            assert_eq!(fs::read_to_string(&marker).unwrap(), contents);
        }
        save_world_mods(
            world.path(),
            selected,
            &dimensions,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&marker).unwrap(),
            format!("{contents}dimension demo:other other\n")
        );
    }

    #[test]
    fn play_leaves_an_external_saved_world_untouched() {
        let world = tempfile::tempdir().unwrap();
        let config = BasicConfiguration {
            default_level_name: world.path().display().to_string(),
            ..Default::default()
        };
        fs::write(world.path().join("level.dat"), b"foreign metadata").unwrap();
        let error = prepare_world(&config, None, &[]).unwrap_err().to_string();
        assert!(error.contains("mundo externo al perfil"), "{error}");
        assert_eq!(
            fs::read(world.path().join("level.dat")).unwrap(),
            b"foreign metadata"
        );
        assert!(!world.path().join(".pumpkin-hybrid-fabric-26.3").exists());
    }
}
