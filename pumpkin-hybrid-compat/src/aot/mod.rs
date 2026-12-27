mod bukkit;
mod bytecode;
mod clumps;
mod command_blocker;
mod cooking_pot;
mod energy;
pub mod config_lib;
pub mod dusk_config;
pub mod midnight_config;
pub mod fabric_command;
pub mod fabric_content;
mod flow;
pub mod general;
#[cfg(target_os = "linux")]
mod general_harness;
#[cfg(target_os = "linux")]
mod general_heap;
#[cfg(target_os = "linux")]
pub mod general_runtime;
mod homes;
pub(crate) mod inert_fabric;
mod integer;
pub mod mining_portal;
mod mixins;
mod native;
pub mod random_item;
mod safe_position;
mod solid_fuel;
mod world_spawn;

pub use bukkit::{
    BukkitYaml, YamlComments, java_double, CommandSpec, PermissionDefault, PermissionSpec, PluginDescriptor, bukkit_load_order, plugin_resource,
    BukkitAnnouncement, BukkitDescriptor, BukkitEvent, BukkitPriority, PreparedBukkit,
    inspect_bukkit, prepare_bukkit,
};
pub use clumps::{PreparedClumps, prepare_clumps};
pub use command_blocker::{CommandFilterMode, PreparedCommandBlocker, prepare_command_blocker};
pub use cooking_pot::{
    AppleCider, CookingProgress, CookingRecipe, CookingRecipes, CookingStack, CookingUpdate,
    MealOutput, PotItem, PreparedCookingPot, prepare_cooking_pot,
};
pub use energy::cable::{PreparedCableTick, prepare_cable_tick};
pub use energy::{PreparedEnergyTransfer, prepare_energy_transfer};
pub use homes::{PreparedHomes, prepare_homes};
pub use general::{
    BUKKIT_PLATFORM, BUKKIT_PRIORITIES, ENTRY_RUNNER, EVENT_PRIORITIES, FEATURE_PLACER, FEATURE_PLACER_DESCRIPTOR, Fml,
    NEOFORGE_RUNNER_DESCRIPTOR, NeoForgeMod, SUPPLIER_GETTER, SUPPLIER_GETTER_DESCRIPTOR, Subscriber,
    neoforge_mods, neoforge_subscribers,
};
pub use inert_fabric::{code_mod_order, fabric_identity, fabric_initializers, verify_code_mod};
pub use safe_position::{BlockSample, PreparedSafePosition, prepare_safe_position};
pub use solid_fuel::{
    GeneratorFuel, GeneratorTick, PreparedSolidFuel, RebornPowerMode, TransferSlot,
    prepare_solid_fuel,
};
pub use world_spawn::{PreparedWorldSpawn, WorldSpawnAction, prepare_world_spawn};

use crate::{
    Result,
    checksum::{digest, digest_hex},
    jar_reader::JarReader,
};
use cranelift_codegen::isa::TargetIsa;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Seek},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
};

#[cfg(test)]
mod tests;

pub struct Execution {
    pub value: Option<[i32; 3]>,
    pub module: PathBuf,
    pub cache_hit: bool,
}

pub struct PreparedModule {
    native: native::CompiledMethod,
    pub module: PathBuf,
    pub cache_hit: bool,
}

impl PreparedModule {
    pub fn invoke(&self, input: Option<[f64; 3]>) -> Result<Option<[i32; 3]>> {
        self.native.invoke(input)
    }
}

pub fn execute(jar: &Path, cache: &Path, input: Option<[f64; 3]>) -> Result<Execution> {
    let prepared = prepare(jar, cache)?;
    Ok(Execution {
        value: prepared.invoke(input)?,
        module: prepared.module,
        cache_hit: prepared.cache_hit,
    })
}

pub fn prepare(jar: &Path, cache: &Path) -> Result<PreparedModule> {
    let (native, module, cache_hit) = prepare_cached(
        jar,
        cache,
        b"teleport-block-position",
        compile_only(|file| bytecode::read_class(file)),
        |class, target| native::emit(&bytecode::translate(class)?, target),
        |path, _| native::CompiledMethod::load(path),
    )?;
    Ok(PreparedModule {
        native,
        module,
        cache_hit,
    })
}

fn compile_only(
    read: impl FnOnce(&mut JarReader) -> Result<Vec<u8>>,
) -> impl FnOnce(&mut JarReader, bool) -> Result<Vec<u8>> {
    |archive, cache_hit| {
        if cache_hit {
            Ok(Vec::new())
        } else {
            read(archive)
        }
    }
}

fn prepare_cached<T>(
    jar: &Path,
    cache: &Path,
    profile: &[u8],
    read_class: impl FnOnce(&mut JarReader, bool) -> Result<Vec<u8>>,
    emit: impl FnOnce(&[u8], Arc<dyn TargetIsa>) -> Result<Vec<u8>>,
    load: impl FnOnce(&Path, &[u8]) -> Result<T>,
) -> Result<(T, PathBuf, bool)> {
    let mut archive = JarReader::open(jar)?;
    let original_metadata = archive.metadata()?;
    let jar_hash = digest(&mut archive)?;
    archive.rewind()?;
    let target = native::target()?;

    static COMPILER_PREFIX: OnceLock<Sha256> = OnceLock::new();
    let mut key = COMPILER_PREFIX
        .get_or_init(|| {
            let mut hash = Sha256::new();
            hash.update(native::ABI_VERSION.to_le_bytes());
            hash.update(include_bytes!("../../Cargo.lock"));
            hash.update(include_bytes!("bytecode.rs"));
            hash.update(include_bytes!("native.rs"));
            hash.update(include_bytes!("../jar_reader.rs"));
            hash.update(include_bytes!("mod.rs"));
            hash
        })
        .clone();
    key.update(Sha256::digest(profile));
    // The complete original archive also covers every derived class and embedded JAR.
    key.update(jar_hash.as_bytes());
    key.update(target.flags().to_string());
    key.update(target.triple().to_string());
    for flag in target.isa_flags() {
        key.update(flag.to_string());
    }
    let key = digest_hex(key);

    let directory = cache.join(&key);
    let existing_entry = directory
        .try_exists()?
        .then(|| open_cache_entry(&directory, &key))
        .transpose()?;
    let cache_hit = existing_entry.as_ref().is_some_and(|(_, _, hit)| *hit);
    let class = read_class(&mut archive, cache_hit)?;
    let metadata = archive.metadata()?;
    // Replace an installed JAR atomically. In-place edits observed during hashing or
    // class extraction must not publish code or metadata under the earlier fingerprint.
    if metadata.len() != original_metadata.len()
        || (metadata.mtime(), metadata.mtime_nsec())
            != (original_metadata.mtime(), original_metadata.mtime_nsec())
        || (metadata.ctime(), metadata.ctime_nsec())
            != (original_metadata.ctime(), original_metadata.ctime_nsec())
    {
        return Err(format!(
            "El JAR cambió durante la preparación AOT: {}",
            jar.display()
        )
        .into());
    }
    let (directory, _lock, cache_hit) = match existing_entry {
        Some(entry) => entry,
        None => {
            fs::create_dir_all(&directory)?;
            // Another process may have published the same module while we read its input.
            open_cache_entry(&directory, &key)?
        }
    };
    let module = directory.join("module.so");
    if !cache_hit {
        let generated = emit(&class, target)?;
        let staging = tempfile::tempdir_in(&directory)?;
        let object = staging.path().join("module.o");
        let library = staging.path().join("module.so");
        fs::write(&object, generated)?;
        let status = Command::new("cc")
            .args(["-shared", "-Wl,-z,defs", "-o"])
            .arg(&library)
            .arg(&object)
            .arg("-lm")
            .status()?;
        if !status.success() {
            return Err(format!("No se pudo enlazar el módulo AOT ({status})").into());
        }
        let hash = digest(File::open(&library)?)?;
        let declaration = staging.path().join("manifest");
        fs::write(&declaration, manifest_text(&key, &hash))?;
        fs::rename(library, &module)?;
        fs::rename(declaration, directory.join("manifest"))?;
    }

    Ok((load(&module, &class)?, module, cache_hit))
}

fn open_cache_entry(directory: &Path, key: &str) -> Result<(PathBuf, File, bool)> {
    let directory = directory.canonicalize()?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join(".lock"))?;
    lock.lock()?;
    let hit = has_valid_artifact(
        &directory.join("module.so"),
        &directory.join("manifest"),
        key,
    )?;
    Ok((directory, lock, hit))
}

fn has_valid_artifact(library: &Path, manifest: &Path, key: &str) -> Result<bool> {
    let files = fs::read_to_string(manifest).and_then(|data| Ok((data, File::open(library)?)));
    match files {
        Ok((data, artifact)) => Ok(data == manifest_text(key, &digest(artifact)?)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

fn manifest_text(key: &str, module_hash: &str) -> String {
    format!(
        "abi={}\nkey={key}\nsha256={module_hash}\n",
        native::ABI_VERSION
    )
}

pub fn print_execution(jar: &Path, cache: &Path, input: Option<[f64; 3]>) -> Result<()> {
    let run = execute(jar, cache, input)?;
    match run.value {
        Some([x, y, z]) => println!("{x},{y},{z}"),
        None => println!("NullPointerException"),
    }
    let cache = if run.cache_hit {
        "reutilizado"
    } else {
        "compilado"
    };
    eprintln!("Módulo AOT {cache} en {}", run.module.display());
    Ok(())
}

/// The identity of a general module: the compiler, the ABI, the target, the link options and
/// the bytes of every JAR in order (the application, then its libraries). Mappings and
/// dependencies are JARs too, so a change to any of them gives another module.
#[cfg(target_os = "linux")]
pub fn general_identity(jars: &[&Path], options: &[&str]) -> Result<String> {
    let target = native::target()?;
    let mut key = Sha256::new();
    key.update(native::ABI_VERSION.to_le_bytes());
    for source in general::COMPILER_SOURCES.into_iter().chain(general::model_bytes()) {
        key.update(Sha256::digest(source));
    }
    key.update(target.triple().to_string());
    key.update(target.flags().to_string());
    for flag in target.isa_flags() {
        key.update(flag.to_string());
    }
    for option in options {
        key.update(option.as_bytes());
        key.update([0]);
    }
    for jar in jars {
        key.update(Sha256::digest(fs::read(jar)?));
    }
    Ok(key
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// The server started: gives the system back what the process freed and its allocator keeps.
#[cfg(target_os = "linux")]
pub fn started() {
    general_runtime::started();
    general_heap::trim();
}

/// The first argument with which a server's own program compiles a module and ends.
pub const COMPILE_ARG: &str = "--compile-general";
static APART: OnceLock<()> = OnceLock::new();

/// From now on this process, a server whose `main` hands `COMPILE_ARG` to `compile_from_args`,
/// compiles in another: a large mod takes gigabytes, which an allocator would keep.
#[cfg(target_os = "linux")]
pub fn compile_apart() {
    let _ = APART.set(());
}

/// Compiles `jars` (as `general_cached` for no `kind`) in another process when this one is to;
/// false when it is not.
#[cfg(target_os = "linux")]
fn compiled_apart(kind: &str, cache: &Path, jars: &[&Path]) -> Result<bool> {
    if APART.get().is_none() {
        return Ok(false);
    }
    let status = Command::new(std::env::current_exe()?).args([COMPILE_ARG, kind]).arg(cache).args(jars).status()?;
    if status.success() { Ok(true) } else { Err(format!("falló la compilación de los mods ({status})").into()) }
}

/// What follows `COMPILE_ARG`: the kind, the cache and the JARs.
#[cfg(target_os = "linux")]
pub fn compile_from_args(args: impl Iterator<Item = std::ffi::OsString>) -> Result<()> {
    let args: Vec<PathBuf> = args.map(PathBuf::from).collect();
    let [kind, cache, jars @ ..] = args.as_slice() else {
        return Err("faltan el tipo, la caché y los JAR".into());
    };
    let jars: Vec<&Path> = jars.iter().map(PathBuf::as_path).collect();
    let fml = match kind.to_str() {
        Some("jar") => {
            let (jar, libraries) = jars.split_first().ok_or("falta el JAR")?;
            return general_cached(jar, cache, libraries).map(drop);
        }
        Some("fabric") => None,
        Some("neoforge") => Some(general::Fml::NeoForge),
        Some("forge") => Some(general::Fml::Forge),
        Some("bukkit") => Some(general::Fml::Bukkit),
        _ => return Err("tipo de mod desconocido".into()),
    };
    general_cached_group(&jars, cache, fml).map(drop)
}

/// The general module of a JAR in `<cache>/<identity>`, compiled only when that directory
/// is missing. It is written beside and renamed into place, so a reader never sees half of it.
/// Returns the directory and whether it was reused.
#[cfg(target_os = "linux")]
pub fn general_cached(jar: &Path, cache: &Path, libraries: &[&Path]) -> Result<(PathBuf, bool)> {
    let jars: Vec<&Path> = std::iter::once(jar)
        .chain(libraries.iter().copied())
        .collect();
    let identity = general_identity(&jars, &general::LINK_OPTIONS)?;
    let out = cache.join(&identity);
    if out.join("manifest.tsv").is_file() && out.join("module.so").is_file() {
        return Ok((out, true));
    }
    if compiled_apart("jar", cache, &jars)? {
        return Ok((out, false));
    }
    fs::create_dir_all(cache)?;
    let partial = cache.join(format!("{identity}.partial-{}", std::process::id()));
    let _ = fs::remove_dir_all(&partial);
    general_compile(jar, &partial, libraries)?;
    let _ = fs::remove_dir_all(&out);
    fs::rename(&partial, &out)?;
    Ok((out, false))
}

/// Compiles every eligible static primitive method of a JAR (see `general`) into
/// `<out>/module.so`, with `<out>/manifest.tsv` naming the symbol, class, method and descriptor.
#[cfg(target_os = "linux")]
pub fn general_compile(jar: &Path, out: &Path, libraries: &[&Path]) -> Result<()> {
    write_module(&general::compile_jars(jar, libraries)?, out)
}

/// As `general_compile`, for JARs that run together as one module (`general::compile_group`).
#[cfg(target_os = "linux")]
pub fn general_compile_group(jars: &[&Path], out: &Path, fml: Option<general::Fml>) -> Result<()> {
    write_module(&general::compile_group(jars, fml)?, out)
}

/// As `general_cached`, for a group of JARs compiled as one module.
#[cfg(target_os = "linux")]
pub fn general_cached_group(
    jars: &[&Path],
    cache: &Path,
    fml: Option<general::Fml>,
) -> Result<(PathBuf, bool)> {
    // An older version's own codecs and buffers join its Fabric mods (`remap::official`).
    let library = std::env::var_os("PUMPKIN_HYBRID_LIBRARY").map(PathBuf::from);
    let own = jars;
    let mut jars = jars.to_vec();
    if fml.is_none() {
        jars.extend(library.as_deref());
    }
    let jars = jars.as_slice();
    let mut options = general::LINK_OPTIONS.to_vec();
    options.push("group");
    let kind = match fml {
        Some(general::Fml::NeoForge) => "neoforge",
        Some(general::Fml::Forge) => "forge",
        Some(general::Fml::Bukkit) => "bukkit",
        None => "fabric",
    };
    if fml.is_some() {
        options.push(kind);
    }
    // The server's type hierarchy the module was compiled with (`general::server_hierarchy`).
    let hierarchy = std::env::var("PUMPKIN_HYBRID_HIERARCHY").unwrap_or_default();
    if !hierarchy.is_empty() {
        options.push(hierarchy.as_str());
    }
    let identity = general_identity(jars, &options)?;
    let out = cache.join(&identity);
    if out.join("manifest.tsv").is_file() && out.join("module.so").is_file() {
        return Ok((out, true));
    }
    if compiled_apart(kind, cache, own)? {
        return Ok((out, false));
    }
    fs::create_dir_all(cache)?;
    let partial = cache.join(format!("{identity}.partial-{}", std::process::id()));
    let _ = fs::remove_dir_all(&partial);
    general_compile_group(jars, &partial, fml)?;
    let _ = fs::remove_dir_all(&out);
    fs::rename(&partial, &out)?;
    Ok((out, false))
}

#[cfg(target_os = "linux")]
fn write_module(compiled: &general::Compiled, out: &Path) -> Result<()> {
    fs::create_dir_all(out)?;
    let object = out.join("module.o");
    fs::write(&object, &compiled.object)?;
    general::link_module(&object, &out.join("module.so"))?;
    let manifest: String = compiled
        .exports
        .iter()
        .map(|export| {
            format!(
                "{}\t{}\t{}\t{}\n",
                export.symbol, export.class, export.name, export.descriptor
            )
        })
        .collect();
    fs::write(out.join("manifest.tsv"), manifest)?;
    let classes: String = compiled
        .classes
        .iter()
        .map(|(id, name)| format!("{id}\t{name}\n"))
        .collect();
    fs::write(out.join("classes.tsv"), classes)?;
    let host: String = compiled
        .host_slots
        .iter()
        .map(|(slot, (class, name, descriptor))| format!("{slot}\t{class}\t{name}\t{descriptor}\n"))
        .collect();
    fs::write(out.join("host.tsv"), host)?;
    let lambdas: String = compiled
        .lambdas
        .iter()
        .map(|(id, (class, name, descriptor), captured)| {
            format!("{id}\t{class}\t{name}\t{descriptor}\t{captured}\n")
        })
        .collect();
    fs::write(out.join("lambdas.tsv"), lambdas)?;
    let hosted: String = compiled
        .hosted_interfaces
        .iter()
        .map(|(class, (parent, interfaces))| {
            let mut row = format!("{class}\t{parent}");
            for interface in interfaces {
                row.push('\t');
                row.push_str(interface);
            }
            row + "\n"
        })
        .collect();
    fs::write(out.join("hosted.tsv"), hosted)?;
    let layouts: String = compiled
        .layouts
        .iter()
        .map(|(class, (id, size, fields))| {
            let fields: String = fields.iter().map(|(name, offset)| format!("\t{name}\t{offset}")).collect();
            format!("{class}\t{id}\t{size}{fields}\n")
        })
        .collect();
    fs::write(out.join("layouts.tsv"), layouts)?;
    let sizes: String = compiled
        .sizes
        .iter()
        .map(|(id, (size, shape))| format!("{id}\t{size}\t{}\n", *shape as i32))
        .collect();
    fs::write(out.join("sizes.tsv"), sizes)?;
    println!("Compilados: {}", compiled.exports.len());
    for (reason, count) in &compiled.rejected {
        println!("Rechazados ({reason}): {count}");
    }
    Ok(())
}

/// Runs cases (`symbol<TAB>hex,hex,…`, raw Java bits) against a module from `general_compile`
/// and prints `symbol<TAB>args<TAB>ok:hex` or `exc:ArithmeticException`.
#[cfg(target_os = "linux")]
pub fn general_run(out: &Path, cases: &Path) -> Result<()> {
    type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;
    let library = native::load_library(&out.join("module.so"))?;
    // A thrown exception's class by id, named as `Class.getSimpleName` names it.
    let classes: std::collections::HashMap<i64, String> =
        fs::read_to_string(out.join("classes.tsv"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let (id, name) = line.split_once('\t')?;
                let simple = name.rsplit(['/', '$']).next().unwrap_or(name);
                Some((id.parse().ok()?, simple.to_owned()))
            })
            .collect();
    general_harness::prepare(&library, out)?;
    let mut text = String::new();
    for line in fs::read_to_string(cases)?.lines() {
        let Some((symbol, args)) = line.split_once('\t') else {
            continue;
        };
        let arguments = general_harness::arguments(args)?;
        // SAFETY: the symbol comes from the module's manifest and takes this ABI.
        let entry: libloading::Symbol<'_, Entry> = unsafe { library.get(symbol.as_bytes())? };
        let mut result = 0i64;
        // SAFETY: a module exports its refusal site as one `i64`.
        let site: Option<libloading::Symbol<'_, *mut i64>> =
            unsafe { library.get(general::REFUSAL_SITE.as_bytes()).ok() };
        if let Some(site) = &site {
            // SAFETY: as above; the module is not running.
            unsafe { (**site).write_unaligned(0) };
        }
        // SAFETY: `arguments` holds one slot per parameter of the compiled method.
        let status = unsafe { entry(arguments.as_ptr(), &raw mut result) };
        // SAFETY: as above.
        let reached = site.as_ref().map_or(0, |site| unsafe { (**site).read_unaligned() });
        if status == 11 && reached != 0 {
            eprintln!("REFUSED {symbol}\t{args}\tSITE {reached}");
        }
        // A `<clinit>` that threw names itself (see `general::INIT_FAILURE`).
        if status == 6
            && let Ok(failure) = unsafe { library.get::<*mut i64>(general::INIT_FAILURE.as_bytes()) }
        {
            // SAFETY: as the refusal site.
            let failed = unsafe { (*failure).read_unaligned() };
            unsafe { (*failure).write_unaligned(0) };
            eprintln!("INITFAILED {symbol}\t{args}\tSITE {} status {}", failed >> 8, failed & 0xff);
        }
        let outcome = match status {
            0 => format!("ok:{:016x}", result as u64),
            1 => "exc:ArithmeticException".to_owned(),
            2 => "exc:NullPointerException".to_owned(),
            4 => "exc:NegativeArraySizeException".to_owned(),
            5 => "exc:ArrayIndexOutOfBoundsException".to_owned(),
            7 => "exc:ClassCastException".to_owned(),
            8 => "exc:StringIndexOutOfBoundsException".to_owned(),
            9 => "exc:IllegalArgumentException".to_owned(),
            12 => "exc:IndexOutOfBoundsException".to_owned(),
            13 => "exc:NoSuchElementException".to_owned(),
            14 => "exc:ConcurrentModificationException".to_owned(),
            15 => "exc:UnsupportedOperationException".to_owned(),
            16 => "exc:IllegalStateException".to_owned(),
            17 => "exc:NumberFormatException".to_owned(),
            6 => "exc:ExceptionInInitializerError".to_owned(),
            10 => classes
                .get(&result)
                .map_or_else(|| "skip".to_owned(), |name| format!("exc:{name}")),
            // The call's objects outgrew the arena, or a refusal: not a Java outcome.
            _ => {
                if std::env::var_os("PUMPKIN_AOT_TRACE").is_some() {
                    eprintln!("SKIPPED {symbol}\t{args}\tstatus {status} site {reached}");
                }
                "skip".to_owned()
            }
        };
        // The server calls the case made, in order, after its outcome.
        let calls = general_harness::finish();
        let outcome = if calls.is_empty() {
            outcome
        } else {
            format!("{outcome};{calls}")
        };
        text.push_str(&format!("{symbol}\t{args}\t{outcome}\n"));
    }
    print!("{text}");
    Ok(())
}
