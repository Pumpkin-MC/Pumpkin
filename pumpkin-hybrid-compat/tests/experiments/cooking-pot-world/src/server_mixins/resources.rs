//! `SERVER_DATA` reload listeners (`ResourceManagerHelper`), `ResourceManager`, and `Resource`
//! backed by the loaded mod JARs.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use pumpkin_hybrid_compat::aot::general_runtime::{
    array_list, list_push, read_string, retain,
};
use zip::ZipArchive;

use super::{JARS, MODULE, Object, add, argument, constant, together};

const RELOAD_DESCRIPTOR: &str = "(Lnet/minecraft/server/packs/resources/PreparableReloadListener$PreparationBarrier;Lnet/minecraft/server/packs/resources/ResourceManager;Lnet/minecraft/util/profiling/ProfilerFiller;Lnet/minecraft/util/profiling/ProfilerFiller;Ljava/util/concurrent/Executor;Ljava/util/concurrent/Executor;)Ljava/util/concurrent/CompletableFuture;";
const HOST_STREAMS: &str = "pumpkin/library/HostStreams";

enum ServerReloader {
    Listener(i64),
    Factory(String, i64),
}

static RELOADERS: Mutex<Vec<ServerReloader>> = Mutex::new(Vec::new());

struct DataIndex {
    /// Keyed by `(namespace, relative_path)` inside `data/`, storing `(jar_path, zip_entry)` in
    /// JAR load order.
    stacks: BTreeMap<(String, String), Vec<(PathBuf, String)>>,
}

static DATA_INDEX: OnceLock<DataIndex> = OnceLock::new();

thread_local! {
    static CACHED_ARCHIVE: RefCell<Option<(PathBuf, ZipArchive<File>)>> = const { RefCell::new(None) };
}

fn data_index() -> Option<&'static DataIndex> {
    if let Some(index) = DATA_INDEX.get() {
        return Some(index);
    }
    let jars = JARS.get()?;
    let mut stacks: BTreeMap<(String, String), Vec<(PathBuf, String)>> = BTreeMap::new();
    for jar in jars {
        let Ok(file) = File::open(jar) else {
            continue;
        };
        let Ok(mut archive) = ZipArchive::new(file) else {
            continue;
        };
        for index in 0..archive.len() {
            let Ok(entry) = archive.by_index(index) else {
                continue;
            };
            if entry.is_dir() {
                continue;
            }
            let name = entry.name();
            if let Some(rest) = name.strip_prefix("data/")
                && let Some((ns, rel_path)) = rest.split_once('/')
                && !ns.is_empty()
                && !rel_path.is_empty()
            {
                stacks
                    .entry((ns.to_owned(), rel_path.to_owned()))
                    .or_default()
                    .push((jar.clone(), name.to_owned()));
            }
        }
    }
    Some(DATA_INDEX.get_or_init(|| DataIndex { stacks }))
}

/// The data file of that path the last JAR has.
pub(super) fn data(namespace: &str, path: &str) -> Option<Vec<u8>> {
    let (jar, entry) = data_index()?.stacks.get(&(namespace.to_owned(), path.to_owned()))?.last()?;
    read_jar_entry(jar, entry)
}

fn read_jar_entry(jar: &Path, entry_name: &str) -> Option<Vec<u8>> {
    CACHED_ARCHIVE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let needs_open = cache
            .as_ref()
            .is_none_or(|(cached_path, _)| cached_path != jar);
        if needs_open {
            let file = File::open(jar).ok()?;
            let archive = ZipArchive::new(file).ok()?;
            *cache = Some((jar.to_path_buf(), archive));
        }
        let (_, archive) = cache.as_mut()?;
        let mut entry = archive.by_name(entry_name).ok()?;
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut bytes).ok()?;
        Some(bytes)
    })
}

/// The English texts of a mod's JAR, a file for each of its namespaces.
pub(super) fn languages(jar: &Path) -> Vec<Vec<u8>> {
    let names: Vec<String> = File::open(jar)
        .ok()
        .and_then(|file| ZipArchive::new(file).ok())
        .map(|archive| {
            let named = archive.file_names().filter(|name| name.starts_with("assets/") && name.ends_with("/lang/en_us.json"));
            named.map(str::to_owned).collect()
        })
        .unwrap_or_default();
    names.iter().filter_map(|name| read_jar_entry(jar, name)).collect()
}

fn identifier_key(id: &str) -> (String, String) {
    match id.split_once(':') {
        Some((ns, path)) => (ns.to_owned(), path.trim_start_matches('/').to_owned()),
        None => (
            "minecraft".to_owned(),
            id.trim_start_matches('/').to_owned(),
        ),
    }
}

pub(super) fn serve(
    class: &str,
    name: &str,
    this: Option<Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    let first = || argument(arguments.first().copied().unwrap_or(0));
    let answer = match (class, name) {
        ("ResourceManagerHelper", "get") => match first()? {
            Object::PackType(is_client) => {
                Some(constant(Object::ResourceManagerHelper(is_client), move |known| {
                    matches!(known, Object::ResourceManagerHelper(other) if *other == is_client)
                }))
            }
            _ => None,
        },
        ("ResourceManagerHelper", "registerReloadListener") => {
            let Some(Object::ResourceManagerHelper(is_client)) = this else {
                return Some(None);
            };
            if is_client {
                return Some(Some(0));
            }
            retain();
            let mut reloaders = RELOADERS.lock().unwrap_or_else(PoisonError::into_inner);
            if arguments.len() == 1 {
                reloaders.push(ServerReloader::Listener(arguments[0]));
            } else if arguments.len() >= 2 {
                let id = match first() {
                    Some(Object::Identifier(id)) => id,
                    _ => String::new(),
                };
                reloaders.push(ServerReloader::Factory(id, arguments[1]));
            } else {
                return Some(None);
            }
            Some(0)
        }
        ("ResourceManager", "listResources") if matches!(this, Some(Object::ResourceManager)) => {
            let module = MODULE.get()?;
            let index = data_index()?;
            let prefix = read_string(arguments[0])?;
            let prefix = prefix.trim_matches('/');
            let map = match module.call(HOST_STREAMS, "newLinkedHashMap", "()Ljava/util/Map;", &[])
            {
                Ok((0, word)) => word,
                _ => return Some(None),
            };
            let predicate = arguments[1];
            for ((ns, rel_path), stack) in &index.stacks {
                let matches = prefix.is_empty()
                    || rel_path == prefix
                    || rel_path
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with('/'));
                if !matches {
                    continue;
                }
                let Some((jar, entry)) = stack.last() else {
                    continue;
                };
                let id_word = add(Object::Identifier(format!("{ns}:{rel_path}")));
                let keep = match module.run_lambda(predicate, &[id_word]) {
                    Some(Ok((0, value))) => value != 0,
                    _ => return Some(None),
                };
                if keep {
                    let res_word = add(Object::PackResource(jar.clone(), entry.clone()));
                    match module.call(
                        HOST_STREAMS,
                        "mapPut",
                        "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
                        &[map, id_word, res_word],
                    ) {
                        Ok((0, _)) => {}
                        _ => return Some(None),
                    }
                }
            }
            Some(map)
        }
        ("ResourceManager", "getResource" | "getResourceOrThrow")
            if matches!(this, Some(Object::ResourceManager)) =>
        {
            let Some(Object::Identifier(id)) = first() else {
                return Some(None);
            };
            let key = identifier_key(&id);
            let found = data_index().and_then(|idx| idx.stacks.get(&key)?.last().cloned());
            match (name, found) {
                (_, Some((jar, entry))) => Some(add(Object::PackResource(jar, entry))),
                ("getResource", None) => Some(0),
                (_, None) => return Some(None),
            }
        }
        ("ResourceManager", "getResourceStack")
            if matches!(this, Some(Object::ResourceManager)) =>
        {
            let Some(Object::Identifier(id)) = first() else {
                return Some(None);
            };
            let key = identifier_key(&id);
            let list = array_list()?;
            if let Some(stack) = data_index().and_then(|idx| idx.stacks.get(&key)) {
                for (jar, entry) in stack {
                    list_push(list, add(Object::PackResource(jar.clone(), entry.clone())))?;
                }
            }
            Some(list)
        }
        ("Resource", "open" | "openAsReader") => {
            let Some(Object::PackResource(jar, entry)) = this else {
                return Some(None);
            };
            let bytes = read_jar_entry(&jar, &entry)?;
            let handle = super::streams::open_memory_handle(bytes);
            let (method, descriptor) = if name == "open" {
                ("openHandle", "(I)Ljava/io/InputStream;")
            } else {
                ("openReader", "(I)Ljava/io/BufferedReader;")
            };
            let module = MODULE.get()?;
            match module.call(HOST_STREAMS, method, descriptor, &[i64::from(handle)]) {
                Ok((0, word)) => Some(word),
                _ => None,
            }
        }
        ("Resource", "instanceof") => {
            Some(i64::from(matches!(this, Some(Object::PackResource(..)))))
        }
        ("PreparableReloadListener$PreparationBarrier", "wait") => {
            Some(super::futures::completed(arguments[0]))
        }
        ("ProfilerFiller", _) => Some(0),
        _ => return None,
    };
    Some(answer)
}

/// Runs all registered `PackType.SERVER_DATA` reload listeners in registration order inside the
/// module's permanent arena (without reclaiming, so loaded registries stay alive).
pub(super) fn run_server_reloaders() {
    let Some(module) = MODULE.get() else {
        return;
    };
    let reloaders = {
        let mut locked = RELOADERS.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *locked)
    };
    if reloaders.is_empty() {
        return;
    }
    let count = reloaders.len();
    let _ = module.in_permanent_arena(|| {
        together(|| {
            let resource_manager =
                constant(Object::ResourceManager, |known| matches!(known, Object::ResourceManager));
            let barrier = constant(Object::PreparationBarrier, |known| {
                matches!(known, Object::PreparationBarrier)
            });
            let profiler =
                constant(Object::ProfilerFiller, |known| matches!(known, Object::ProfilerFiller));
            let registry_access =
                constant(Object::RegistryAccess, |known| matches!(known, Object::RegistryAccess));
            let executor = constant(Object::Inert, |known| matches!(known, Object::Inert));

            for reloader in reloaders {
                let listener = match reloader {
                    ServerReloader::Listener(word) => word,
                    ServerReloader::Factory(id, factory) => {
                        match module.run_lambda(factory, &[registry_access]) {
                            Some(Ok((0, word))) if word != 0 => word,
                            other => {
                                tracing::warn!(
                                    "Recarga SERVER_DATA: fábrica {id} falló ({other:?})"
                                );
                                continue;
                            }
                        }
                    }
                };
                let Some((class, _)) = module.class_of(listener) else {
                    tracing::warn!("Recarga SERVER_DATA: oyente sin clase");
                    continue;
                };
                let class = class.to_owned();
                match module.call(
                    &class,
                    "reload",
                    RELOAD_DESCRIPTOR,
                    &[
                        listener,
                        barrier,
                        resource_manager,
                        profiler,
                        profiler,
                        executor,
                        executor,
                    ],
                ) {
                    Ok((0, future_word)) => {
                        let async_failed = matches!(
                            argument(future_word),
                            Some(Object::ModFuture(future))
                                if matches!(future.borrow().outcome, super::futures::Outcome::Failed(_))
                        );
                        if async_failed {
                            tracing::warn!(
                                "Recarga SERVER_DATA: {class} completó futuro con error"
                            );
                        } else {
                            println!("Recarga SERVER_DATA: {class} listo");
                        }
                    }
                    other => {
                        tracing::warn!("Recarga SERVER_DATA: {class} falló ({other:?})");
                    }
                }
            }
        });
    });
    println!("Recarga SERVER_DATA: {count} oyentes procesados");
}
