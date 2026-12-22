#[cfg(target_os = "linux")]
use pumpkin_hybrid_compat::aot;
use pumpkin_hybrid_compat::{Result, checksum::digest};
#[cfg(target_os = "linux")]
use std::net::{IpAddr, SocketAddr};
use std::{
    env,
    fs::{self, File},
    io::{self, Write},
    path::Path,
    process::{Command, ExitCode},
};

#[cfg(target_os = "linux")]
mod content_profile;
#[cfg(target_os = "linux")]
mod host_probe;
mod teleport;

const PROFILE: &str = include_str!("../artifacts.lock");
const PROPERTIES: &str = "server-ip=127.0.0.1\nserver-port=25575\nonline-mode=true\nenable-rcon=false\nenable-query=false\nview-distance=4\nsimulation-distance=4\nmax-players=5\nmotd=Pumpkin Hybrid Compat - NeoForge 1.21.1\n";

fn main() -> ExitCode {
    match execute() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn execute() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let artifacts = PROFILE
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .map(Artifact::parse)
        .collect::<Result<Vec<_>>>()?;
    let instance = Path::new(".instance");
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        #[cfg(target_os = "linux")]
        ["prepare-aot", instance, options @ ..] => {
            let options = AotOptions::parse(options)?;
            let instance = Path::new(instance);
            let [mod_jar, plugin, blocker, clumps] = aot_profile()?;
            mod_jar.install(instance)?;
            plugin.install(instance)?;
            if options.command_blocker {
                blocker.install(instance)?;
                let directory = instance.join("plugins/CommandBlocker");
                fs::create_dir_all(&directory)?;
                write_default(
                    &directory.join("config.yml"),
                    "Mode: BLACKLIST\nCommands:\n  - /worldspawn\nMessage: \"You do not have access to that command.\"\n",
                )?;
            }
            if options.clumps {
                clumps.install(instance)?;
            }
        }
        #[cfg(target_os = "linux")]
        ["run-aot", instance, binary, options @ ..] => {
            use std::os::unix::process::CommandExt;

            let options = AotOptions::parse(options)?;
            let instance = Path::new(instance).canonicalize()?;
            let [mod_jar, plugin, blocker, clumps] = aot_profile()?;
            verify(&instance.join(mod_jar.path), mod_jar.hash)?;
            verify(&instance.join(plugin.path), plugin.hash)?;
            let mut process = Command::new(Path::new(binary).canonicalize()?);
            process
                .current_dir(&instance)
                .args([mod_jar.path, "--bukkit", plugin.path]);
            if options.command_blocker {
                verify(&instance.join(blocker.path), blocker.hash)?;
                process.args(["--command-blocker", blocker.path]);
            }
            if options.clumps {
                verify(&instance.join(clumps.path), clumps.hash)?;
                process.args(["--clumps", clumps.path]);
            }
            return Err(process.exec().into());
        }
        #[cfg(target_os = "linux")]
        ["prepare-content-aot", instance, options @ ..] => {
            const USAGE: &str = "Uso: prepare-content-aot <instancia> [--command-blocker] [--teleport-commands | --neoforge | --forge | --mining-dimensions | --worldgen]";
            let mut blocker = false;
            let mut selection = None;
            for &option in options {
                match option {
                    "--command-blocker" if !blocker => blocker = true,
                    "--teleport-commands"
                    | "--neoforge"
                    | "--forge"
                    | "--mining-dimensions"
                    | "--worldgen"
                        if selection.is_none() =>
                    {
                        selection = Some(option)
                    }
                    _ => return Err(USAGE.into()),
                }
            }
            let profile = content_profile::ContentProfile::load()?;
            let instance = Path::new(instance);
            match selection {
                Some("--neoforge") => profile.install_neoforge(instance, blocker)?,
                Some("--forge") => profile.install_forge(instance, blocker)?,
                Some("--mining-dimensions") => profile.install_mining(instance, blocker)?,
                Some("--worldgen") => profile.install_worldgen(instance, blocker)?,
                _ => {
                    profile.install(instance, blocker, selection == Some("--teleport-commands"))?
                }
            }
        }
        #[cfg(target_os = "linux")]
        ["prepare-content-client", directory, options @ ..] => {
            let instance =
                match options {
                    [] => None,
                    ["--instance", path] => Some(Path::new(path)),
                    _ => return Err(
                        "Uso: prepare-content-client <directorio-cliente> [--instance <instancia>]"
                            .into(),
                    ),
                };
            let loader = content_profile::ContentProfile::load()?
                .install_client(Path::new(directory), instance)?;
            match loader {
                content_profile::Loader::NeoForge => {
                    println!(
                        "Cliente Minecraft Java 26.3 · Clumps NeoForge funciona sin mods de cliente"
                    )
                }
                content_profile::Loader::Forge => {
                    println!(
                        "Cliente Minecraft Java 26.3 · Random Items Command funciona sin mods de cliente"
                    )
                }
                content_profile::Loader::Fabric => println!(
                    "Cliente Minecraft 26.3 · Fabric Loader 0.20.1 · mods en {directory}/mods"
                ),
            }
        }
        #[cfg(target_os = "linux")]
        ["check-fabric-dependencies", instance] => {
            let mods = content_profile::inspect_fabric_dependencies(Path::new(instance))?;
            for module in mods {
                println!("Fabric {} {}  {}", module.id, module.version, module.source);
            }
        }
        #[cfg(target_os = "linux")]
        ["check-loader-dependencies", instance] => {
            let (loader, mods) =
                content_profile::inspect_loader_dependencies(Path::new(instance))?;
            for module in mods {
                println!("{loader:?} {} {}  {}", module.id, module.version, module.source);
            }
        }
        #[cfg(target_os = "linux")]
        ["check-content-aot", instance] => {
            let plan = content_profile::ContentProfile::load()?.resolve(
                Path::new(instance),
                None,
                false,
            )?;
            println!("{}", plan.loader.profile());
            for (role, path) in [
                ("Farmer’s Delight", &plan.pot),
                ("Tech Reborn", &plan.tech_reborn),
                ("Clumps", &plan.clumps),
                ("Random Items Command", &plan.random_item),
                ("Every Mining Dimension", &plan.mining),
            ] {
                if let Some(path) = path {
                    println!("{role}  {}", path.display());
                }
            }
            for path in plan.plugins {
                println!("Bukkit  {}", path.display());
            }
            if let Some(blocker) = plan.command_blocker {
                println!("CommandBlocker  {}", blocker.display());
            }
            if let Some(teleport) = plan.teleport {
                println!("Teleport Commands  {}", teleport.display());
            }
            if let Some(api) = plan.fabric_api {
                println!("Fabric API para el cliente  {}", api.display());
            }
            for path in plan.terrain {
                println!("Generación Fabric  {}", path.display());
            }
            for path in plan.commands {
                println!("Comando Fabric  {}", path.display());
            }
            for path in plan.code {
                println!("Mixins Fabric  {}", path.display());
            }
            for path in &plan.neoforge_code {
                println!("{}  {}", if plan.forge { "Forge" } else { "NeoForge" }, path.display());
            }
            for module in plan.fabric_mods {
                println!("Fabric {} {}  {}", module.id, module.version, module.source);
            }
        }
        #[cfg(target_os = "linux")]
        ["run-content-aot", instance, binary, port, options @ ..] => {
            use std::os::unix::process::CommandExt;

            let options = ContentOptions::parse(options)?;
            let port = port
                .parse::<std::num::NonZeroU16>()
                .map_err(|_| CONTENT_USAGE)?;
            let endpoint = match options.listen {
                Some(ip) => SocketAddr::new(ip, port.get()).to_string(),
                None => port.to_string(),
            };
            let instance = Path::new(instance).canonicalize()?;
            let plan = content_profile::ContentProfile::load()?.resolve(
                &instance,
                options.custom_plugin,
                options.mode != Some("--play"),
            )?;
            let binary = Path::new(binary).canonicalize()?;
            host_probe::verify(&binary)?;
            let mut process = Command::new(binary);
            // The host admits only clients of the instance's version.
            process.env("PUMPKIN_HYBRID_MINECRAFT", plan.minecraft);
            if let Some(api) = content_profile::api_bridge(&instance, plan.minecraft)? {
                process.env("PUMPKIN_HYBRID_API", api);
            }
            if let Some(hierarchy) = content_profile::minecraft_hierarchy(&instance, plan.minecraft)? {
                process.env("PUMPKIN_HYBRID_HIERARCHY", hierarchy);
            }
            if let Some(library) = content_profile::minecraft_library(&instance, plan.minecraft)? {
                process.env("PUMPKIN_HYBRID_LIBRARY", library);
            }
            process.current_dir(&instance).arg(
                plan.pot
                    .as_deref()
                    .unwrap_or_else(|| Path::new("--no-cooking-pot")),
            );
            if let Some(jar) = plan.tech_reborn {
                process.arg("--generator").arg(jar);
            }
            for jar in plan.plugins {
                process.arg("--bukkit").arg(jar);
            }
            if let Some(jar) = plan.clumps {
                process.arg("--clumps").arg(jar);
            }
            if let Some(blocker) = plan.command_blocker {
                process.arg("--command-blocker").arg(blocker);
            }
            if let Some(teleport) = plan.teleport {
                process.arg("--teleport-commands").arg(teleport);
            }
            if let Some(random_item) = plan.random_item {
                process.arg("--randomitem").arg(random_item);
            }
            if let Some(mining) = plan.mining {
                process.arg("--mining-dimensions").arg(mining);
            }
            if let Some(jar) = &plan.world_portal {
                process.arg("--world-portal").arg(jar);
            }
            if let Some(jar) = &plan.dimension_fixer {
                process.arg("--dimension-fixer").arg(jar);
            }
            for jar in &plan.terrain {
                process.arg("--worldgen").arg(jar);
            }
            for jar in plan.commands {
                if plan.terrain.binary_search(&jar).is_err() {
                    process.arg("--fabric-command").arg(jar);
                }
            }
            for jar in plan.code {
                process.arg("--fabric-code").arg(jar);
            }
            let fml = if plan.forge { "--forge-code" } else { "--neoforge-code" };
            for jar in plan.neoforge_code {
                process.arg(fml).arg(jar);
            }
            for jar in plan.bukkit_code {
                process.arg("--bukkit-code").arg(jar);
            }
            process.args(options.mode);
            process.args(["--serve", &endpoint]);
            return Err(process.exec().into());
        }
        #[cfg(target_os = "linux")]
        ["aot-general-compile-group", out, jars @ ..] => {
            // `--neoforge` or `--forge` first: the JARs are FML mods, run from their `@Mod` classes.
            let (fml, jars) = match jars {
                ["--neoforge", rest @ ..] => (Some(aot::Fml::NeoForge), rest),
                ["--forge", rest @ ..] => (Some(aot::Fml::Forge), rest),
                ["--bukkit", rest @ ..] => (Some(aot::Fml::Bukkit), rest),
                _ => (None, jars),
            };
            let jars: Vec<&Path> = jars.iter().map(Path::new).collect();
            aot::general_compile_group(&jars, Path::new(out), fml)?;
        }
        #[cfg(target_os = "linux")]
        ["aot-general-compile", jar, out, libraries @ ..] => {
            let libraries: Vec<&Path> = libraries.iter().map(Path::new).collect();
            aot::general_compile(Path::new(jar), Path::new(out), &libraries)?;
        }
        #[cfg(target_os = "linux")]
        ["aot-general-cache", jar, cache, libraries @ ..] => {
            let libraries: Vec<&Path> = libraries.iter().map(Path::new).collect();
            let (module, reused) =
                aot::general_cached(Path::new(jar), Path::new(cache), &libraries)?;
            let state = if reused { "reutilizado" } else { "compilado" };
            println!("Módulo general {state} en {}", module.display());
        }
        #[cfg(target_os = "linux")]
        ["aot-general-run", out, cases] => {
            aot::general_run(Path::new(out), Path::new(cases))?;
        }
        #[cfg(target_os = "linux")]
        ["aot-pilot", jar, cache, "--null"] => {
            aot::print_execution(Path::new(jar), Path::new(cache), None)?;
        }
        #[cfg(target_os = "linux")]
        ["aot-pilot", jar, cache, x, y, z] => {
            aot::print_execution(
                Path::new(jar),
                Path::new(cache),
                Some([x.parse()?, y.parse()?, z.parse()?]),
            )?;
        }
        #[cfg(target_os = "linux")]
        ["aot-clumps-resolve", jar, cache, pairs @ ..] => {
            let mut entries = std::collections::BTreeMap::new();
            for pair in pairs {
                let (value, count) = pair.split_once(':').ok_or("Se esperaba <xp>:<cantidad>")?;
                if entries
                    .insert(value.parse::<i32>()?, count.parse::<i32>()?)
                    .is_some()
                {
                    return Err(format!("Valor de orbe repetido: {value}").into());
                }
            }
            let entries = entries
                .into_iter()
                .map(|(value, count)| [value, count])
                .collect::<Vec<_>>();
            let module = aot::prepare_clumps(Path::new(jar), Path::new(cache))?;
            let (total, positive) = module.resolve(&entries);
            println!("{total}:{positive}");
            let status = if module.cache_hit {
                "reutilizado"
            } else {
                "compilado"
            };
            eprintln!("Módulo AOT {status} en {}", module.module.display());
        }
        #[cfg(target_os = "linux")]
        [
            "aot-pot-tick",
            jar,
            cache,
            elapsed,
            duration,
            heated,
            inputs,
            recipe,
        ] => {
            let state = aot::CookingProgress {
                elapsed: elapsed.parse()?,
                duration: duration.parse()?,
            };
            let heated = heated.parse()?;
            let inputs = inputs.parse()?;
            let recipe = (*recipe != "-")
                .then(|| recipe.parse::<i32>())
                .transpose()?;
            let pot = aot::prepare_cooking_pot(Path::new(jar), Path::new(cache))?;
            let tick = pot.progress(state, heated, inputs, recipe);
            println!(
                "{}:{}:{}",
                tick.progress.elapsed, tick.progress.duration, tick.finish_recipe
            );
            let status = if pot.cache_hit {
                "reutilizado"
            } else {
                "compilado"
            };
            eprintln!("Módulo AOT {status} en {}", pot.module.display());
        }
        ["prepare-teleport", instance] => teleport::prepare(Path::new(instance))?,
        ["check-fabric", instance] => teleport::check(Path::new(instance))?,
        ["run-fabric", instance, binary] => {
            teleport::run_fabric(Path::new(instance), Path::new(binary))?
        }
        ["prepare"] | ["prepare", "--accept-eula"] => {
            fs::create_dir_all(instance)?;
            write_default(&instance.join("server.properties"), PROPERTIES)?;
            for artifact in &artifacts {
                artifact.install(instance)?;
            }
            if args.len() == 2 {
                fs::write(instance.join("eula.txt"), "eula=true\n")?;
            }
        }
        ["prepare-client"] => {
            for artifact in artifacts.iter().filter(|entry| entry.role == "mod") {
                artifact.install(Path::new(".client"))?;
            }
        }
        ["run"] => {
            let eula = match fs::read_to_string(instance.join("eula.txt")) {
                Ok(value) => value,
                Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
                Err(error) => return Err(error.into()),
            };
            if !eula.lines().any(|line| line.trim() == "eula=true") {
                return Err("Lee https://www.minecraft.net/eula y, si aceptas, ejecuta prepare --accept-eula".into());
            }
            for artifact in &artifacts {
                verify(&instance.join(artifact.path), artifact.hash)?;
            }
            let server = artifacts
                .iter()
                .find(|entry| entry.role == "server")
                .ok_or("El perfil no contiene un servidor")?;
            let local_java = Path::new(".local/java/bin/java");
            let java = match env::var_os("PUMPKIN_COMPAT_JAVA") {
                Some(value) if Path::new(&value).components().count() > 1 => {
                    fs::canonicalize(value)?.into_os_string()
                }
                Some(value) => value,
                None if local_java.is_file() => local_java.canonicalize()?.into_os_string(),
                None => "java".into(),
            };
            let exit = Command::new(java)
                .current_dir(instance)
                .args([
                    "-Duser.language=en",
                    "-Duser.country=US",
                    "-Dterminal.ansi=false",
                    "-Xms512M",
                    "-Xmx4G",
                    "-jar",
                    server.path,
                    "nogui",
                ])
                .status()?;
            if !exit.success() {
                return Err(format!("Arclight terminó con {exit}").into());
            }
        }
        _ => {
            return Err(
                "Uso: pumpkin-hybrid-compat prepare [--accept-eula] | prepare-client | run | prepare-teleport <instancia> | check-fabric <instancia> | run-fabric <instancia> <binario-pumpkin> | prepare-aot <instancia> [--command-blocker] [--clumps] | run-aot <instancia> <binario-host> [--command-blocker] [--clumps] | prepare-content-aot <instancia> [--command-blocker] [--teleport-commands | --neoforge | --forge | --mining-dimensions | --worldgen] | prepare-content-client <directorio-cliente> [--instance <instancia>] | check-fabric-dependencies <instancia> | check-loader-dependencies <instancia> | check-content-aot <instancia> | run-content-aot <instancia> <binario-host> <puerto> [--bukkit <JAR>] [--listen <IP> | --demo | --reload] | aot-pilot <jar> <caché> <x y z | --null> | aot-clumps-resolve <jar> <caché> [<xp>:<cantidad>...] | aot-pot-tick <jar> <caché> <progreso> <duración> <calor> <ingredientes> <duración-receta|->".into(),
            );
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct AotOptions {
    command_blocker: bool,
    clumps: bool,
}

#[cfg(target_os = "linux")]
const CONTENT_USAGE: &str = "Uso: run-content-aot <instancia> <binario-host> <puerto> [--bukkit <JAR>] [--listen <IP> | --demo | --reload]";

#[cfg(target_os = "linux")]
struct ContentOptions<'a> {
    custom_plugin: Option<&'a str>,
    mode: Option<&'static str>,
    listen: Option<IpAddr>,
}

#[cfg(target_os = "linux")]
impl<'a> ContentOptions<'a> {
    fn parse(args: &[&'a str]) -> Result<Self> {
        let mut options = Self {
            custom_plugin: None,
            mode: Some("--play"),
            listen: None,
        };
        let mut args = args.iter().copied();
        while let Some(flag) = args.next() {
            match flag {
                "--bukkit" if options.custom_plugin.is_none() => {
                    options.custom_plugin = Some(
                        args.next()
                            .filter(|jar| !jar.is_empty() && !jar.starts_with("--"))
                            .ok_or(CONTENT_USAGE)?,
                    );
                }
                "--listen" if options.listen.is_none() && options.mode == Some("--play") => {
                    options.listen = Some(args.next().ok_or(CONTENT_USAGE)?.parse().map_err(|_| {
                        "--listen requiere una dirección IPv4 o IPv6. El puerto se indica por separado."
                    })?);
                }
                "--demo" | "--reload"
                    if options.mode == Some("--play") && options.listen.is_none() =>
                {
                    options.mode = (flag == "--reload").then_some("--reload");
                }
                _ => return Err(CONTENT_USAGE.into()),
            }
        }
        Ok(options)
    }
}

#[cfg(target_os = "linux")]
impl AotOptions {
    fn parse(args: &[&str]) -> Result<Self> {
        let mut options = Self::default();
        for &arg in args {
            let enabled = match arg {
                "--command-blocker" => &mut options.command_blocker,
                "--clumps" => &mut options.clumps,
                _ => return Err(format!("Opción AOT desconocida: {arg}").into()),
            };
            if std::mem::replace(enabled, true) {
                return Err(format!("Opción AOT repetida: {arg}").into());
            }
        }
        Ok(options)
    }
}

#[cfg(target_os = "linux")]
fn aot_profile() -> Result<[Artifact<'static>; 4]> {
    let entries = include_str!("../aot-artifacts.lock")
        .lines()
        .map(Artifact::parse)
        .collect::<Result<Vec<_>>>()?;
    let [mod_jar, plugin, blocker, clumps] = entries
        .try_into()
        .map_err(|_| "Se esperaban cuatro JAR en aot-artifacts.lock")?;
    if [mod_jar.role, plugin.role, blocker.role, clumps.role]
        != ["mod", "plugin", "command-blocker", "clumps"]
    {
        return Err("Roles incorrectos en aot-artifacts.lock".into());
    }
    Ok([mod_jar, plugin, blocker, clumps])
}

struct Artifact<'a> {
    role: &'a str,
    path: &'a str,
    hash: &'a str,
    url: &'a str,
}

impl<'a> Artifact<'a> {
    fn parse(line: &'a str) -> Result<Self> {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        let [role, path, hash, url] = fields.as_slice() else {
            return Err(format!("Entrada incorrecta en artifacts.lock: {line}").into());
        };
        Ok(Self {
            role,
            path,
            hash,
            url,
        })
    }

    fn install(&self, directory: &Path) -> Result<()> {
        let path = directory.join(self.path);
        if path.try_exists()? {
            return verify(&path, self.hash);
        }
        self.download(&path)?;
        println!("Instalado {}", path.display());
        Ok(())
    }

    fn download(&self, path: &Path) -> Result<()> {
        fs::create_dir_all(path.parent().ok_or("Ruta de descarga sin directorio")?)?;
        let partial = path.with_extension(format!("jar.part-{}", std::process::id()));
        let result = (|| {
            let exit = Command::new("curl")
                .args([
                    "--fail",
                    "--silent",
                    "--show-error",
                    "--location",
                    "--retry",
                    "2",
                    "--max-time",
                    "180",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--output",
                ])
                .arg(&partial)
                .arg(self.url)
                .status()?;
            if !exit.success() {
                return Err(format!("Error al descargar {} ({exit})", self.url).into());
            }
            verify(&partial, self.hash)?;
            fs::rename(&partial, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(partial);
        }
        result
    }
}

fn write_default(path: &Path, text: &str) -> io::Result<()> {
    match File::create_new(path) {
        Ok(mut file) => file.write_all(text.as_bytes()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

fn verify(path: &Path, expected: &str) -> Result<()> {
    if checksum(path)? != expected {
        return Err(format!("SHA-256 incorrecto para {}", path.display()).into());
    }
    Ok(())
}

fn checksum(path: &Path) -> Result<String> {
    File::open(path)
        .and_then(digest)
        .map_err(|error| format!("{}: {error}", path.display()).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[cfg(target_os = "linux")]
    #[test]
    fn aot_options_accept_both_extensions_and_reject_ambiguous_input() {
        let both = AotOptions::parse(&["--clumps", "--command-blocker"]).unwrap();
        assert!(both.clumps && both.command_blocker);
        let original = AotOptions::parse(&[]).unwrap();
        assert!(!original.clumps && !original.command_blocker);
        assert!(AotOptions::parse(&["--clumps", "--clumps"]).is_err());
        assert!(AotOptions::parse(&["--fabric"]).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn content_listen_requires_play_and_accepts_both_ip_families() {
        let local = ContentOptions::parse(&["--bukkit", "plugin.jar"]).unwrap();
        assert!(local.listen.is_none());
        assert_eq!(local.mode, Some("--play"));
        let online = ContentOptions::parse(&["--bukkit", "plugin.jar", "--listen", "::"]).unwrap();
        assert_eq!(online.custom_plugin, Some("plugin.jar"));
        assert_eq!(online.listen, Some(std::net::Ipv6Addr::UNSPECIFIED.into()));
        assert_eq!(
            ContentOptions::parse(&["--listen", "192.0.2.1"])
                .unwrap()
                .listen,
            Some(std::net::Ipv4Addr::new(192, 0, 2, 1).into())
        );
        for bad in [
            &["--listen"][..],
            &["--listen", "localhost"],
            &["--listen", "127.0.0.1:25565"],
            &["--demo", "--listen", "127.0.0.1"],
            &["--listen", "127.0.0.1", "--reload"],
            &["--listen", "::", "--listen", "::1"],
        ] {
            assert!(ContentOptions::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn preparation_preserves_existing_configuration() {
        let path = workspace_path("keep-config");
        fs::write(&path, "custom=true\n").unwrap();
        write_default(&path, "custom=false\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "custom=true\n");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_bytes_that_do_not_match_the_lock() {
        let path = workspace_path("checksum");
        fs::write(&path, b"abc").unwrap();
        let checksum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify(&path, checksum).is_ok());
        fs::write(&path, b"tampered").unwrap();
        assert!(verify(&path, checksum).is_err());
        fs::remove_file(path).unwrap();
    }

    fn workspace_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "pumpkin-hybrid-compat-{}-{name}",
            std::process::id()
        ))
    }
}
