//! The server's side of a general module: it loads `module.so`, fills the table of its host
//! slots with one dispatcher and calls the exports. The server names its objects by handles;
//! the module sees each as one wrapper `[FOREIGN id, handle]`, kept for the process, so `==`
//! is Java's identity. Strings cross with the module's layout and live until the call ends.
//!
//! A slot may call the module again, as a block update does when it reaches another block of
//! the mod. That call runs in the arena of the one it is inside, so the outer call's objects
//! may keep what the inner one makes, and the strings of both live until the outer one ends.

use super::general::Shape;
use super::general_heap as heap;
use crate::Result;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex, OnceLock, PoisonError};

/// Whether a module was loaded in this process, whose collector reads all the process's memory:
/// from then on the server's allocator zeroes what it frees.
pub static COLLECTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A slot of the module's host table: the class, name and descriptor the module calls.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HostSlot {
    pub class: String,
    pub name: String,
    pub descriptor: String,
}

/// What the server answers a slot with: the slot, the receiver's handle (`None` for `null`
/// and for statics) and the raw argument words. It returns the raw result word, or `None` for
/// a slot it does not model, which the module reports as `UNSUPPORTED`.
pub type Dispatch = dyn Fn(&HostSlot, Option<u64>, &[i64]) -> Option<i64> + Send + Sync;

/// The module's status for an operation the server does not model.
const UNSUPPORTED: i32 = 11;

/// The handles from here on, `CODED_COUNT` of them, stand for a value by themselves: the server
/// needs no table to read them, nor `wrap` a lock to find their wrapper.
pub const CODED: u64 = 1 << 48;
pub const CODED_COUNT: usize = 5 << 16;

/// The wrapper of each server handle, and the handle of each wrapper's address, inverted: a
/// collection finds in memory only the addresses something else holds (`heap::Weak`).
#[derive(Default)]
struct Wrappers(HashMap<u64, usize>, HashMap<usize, u64>);

struct Runtime {
    slots: Vec<HostSlot>,
    string_id: i64,
    foreign_id: i64,
    dispatch: Box<Dispatch>,
    wrappers: Mutex<Wrappers>,
    /// The wrappers of the handles from `CODED` on, found without a lock; 0 for one not made yet.
    coded: Box<[std::sync::atomic::AtomicI64]>,
    /// What the server keeps about each slot (`slot_note`).
    notes: Vec<OnceLock<Box<dyn std::any::Any + Send + Sync>>>,
    /// `java.lang.Integer`'s class id and the module's cached boxes, from -128.
    integer_id: i64,
    integer_cache: usize,
    /// The module's `Boolean.FALSE` and `TRUE`, one after the other, or 0 without them.
    boolean_cache: usize,
    /// `java.util.ArrayList`'s and `java.lang.Double`'s class ids, 0 when the module has none.
    list_id: i64,
    double_id: i64,
    /// `java.lang.Float`'s, 0 when the module has none.
    float_id: i64,
    /// The immutable lists' class ids (`List.of`, `Arrays.asList`), laid out as `ArrayList`.
    other_list_ids: [i64; 4],
    /// The module's count of `<clinit>`s running, or null for a module without one.
    initializing: usize,
    /// The module's call depth and `toString` depth (`pumpkin_aot_depth`,
    /// `pumpkin_aot_string_depth`), each null when the module has none.
    depths: [usize; 2],
}

thread_local! {
    /// The objects the server built for the current outer call: strings and arrays.
    static BUILT: RefCell<Vec<Box<[u64]>>> = const { RefCell::new(Vec::new()) };
    /// The arena header of the outer call that runs on this thread, or null.
    static ARENA: Cell<*mut Header> = const { Cell::new(std::ptr::null_mut()) };
    /// Whether the calls run in the module's permanent arena, whose objects keep what the server
    /// builds for them.
    static PERMANENT: Cell<bool> = const { Cell::new(false) };
    /// The permanent arena's header while a reclaimable run goes on (see `in_reclaimable_arena`),
    /// or null, and the objects the server built for that run.
    static TRACKED: Cell<*mut Header> = const { Cell::new(std::ptr::null_mut()) };
    static TRACKED_BUILT: RefCell<Vec<Box<[u64]>>> = const { RefCell::new(Vec::new()) };
    /// The objects of that run the server keeps (`retain_word`).
    static RETAINED: RefCell<Vec<i64>> = const { RefCell::new(Vec::new()) };
}

/// The reclaimable runs of a module that go on: some gave way to another thread's
/// (`yield_to_others`). One that never did holds the module from its start to its end, so it
/// gives back its own objects then; those that did end together, as the last of them does.
#[derive(Default)]
struct Runs {
    open: usize,
    /// What the others made before the current one, and what stayed of those between.
    ranges: Vec<(usize, usize)>,
    built: Vec<Box<[u64]>>,
    retained: Vec<i64>,
    /// Where the arena's front was when the first of them started, when, and how many there were.
    began: Option<(usize, std::time::Instant, usize)>,
}

thread_local! {
    /// Whether this thread's reclaimable run gave way to another thread.
    static YIELDED: Cell<bool> = const { Cell::new(false) };
}

/// The outer calls so far, and the reclaimable runs among them: with others between, a run that
/// gave way does not know what those keep.
static OUTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The outer calls so far that were no reclaimable run; under `CALLS`.
fn untracked_calls() -> u64 {
    use std::sync::atomic::Ordering::Relaxed;
    OUTER.load(Relaxed) - RUNS.load(Relaxed)
}

/// Reclaimable runs looked through at their end, runs kept whole, the bytes of those, and the
/// bytes the first kept.
static RECLAIM_STATS: [std::sync::atomic::AtomicU64; 4] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// `RECLAIM_STATS` so far.
pub fn reclaim_stats() -> [u64; 4] {
    RECLAIM_STATS.each_ref().map(|count| count.load(std::sync::atomic::Ordering::Relaxed))
}

/// Keeps what the current reclaimable run made: the server holds one of its objects.
#[track_caller]
pub fn retain() {
    let header = TRACKED.with(Cell::get);
    if !header.is_null() {
        // SAFETY: the permanent arena's header has its escaped word; module data may be unaligned.
        let before = unsafe {
            let escaped = header.cast::<i64>().add(heap::ESCAPED);
            let before = escaped.read_unaligned();
            escaped.write_unaligned(1);
            before
        };
        static NAMED: Mutex<Vec<&std::panic::Location<'_>>> = Mutex::new(Vec::new());
        if std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some() {
            // Each place once, and what starts each run that stays whole.
            let place = std::panic::Location::caller();
            let mut named = NAMED.lock().unwrap_or_else(PoisonError::into_inner);
            let known = named.contains(&place);
            if !known {
                named.push(place);
            }
            if before == 0 || !known {
                eprintln!("RETAIN {place}");
            }
        }
    }
}

/// Keeps one object the current reclaimable run may have made, with what it holds: the server
/// holds it.
pub fn retain_word(word: i64) {
    if !TRACKED.with(Cell::get).is_null() {
        RETAINED.with(|retained| retained.borrow_mut().push(word | 1));
    }
}

/// The words of the module's a server object holds, by its handle: a kept object that holds
/// the server's keeps them too. The server sets it once.
pub static HOLDS: OnceLock<fn(u64) -> Vec<i64>> = OnceLock::new();

/// The server's objects that go once the module drops them, for a full collection. The server
/// sets it once.
pub struct Droppable {
    /// Hides the module's words these objects hold and tells their handles, with the words
    /// inverted.
    pub hide: fn() -> Vec<(u64, Vec<i64>)>,
    /// Restores all of them but these, which go.
    pub restore: fn(&[u64]),
    /// Frees these later, unhidden since: nothing led to them, so nothing does.
    pub vacate: fn(&[u64]),
    /// Runs it while no other thread moves a word of the module's from one place to another
    /// without the module's lock.
    pub still: fn(&mut dyn FnMut()),
}

pub static DROPPABLE: OnceLock<Droppable> = OnceLock::new();

/// Whether a second module was loaded, whose wrappers a collection of the first does not know.
static SEVERAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// An arena's header: `[next, end, thrown, refill]`, the last 0 for a call's.
type Header = [i64; 4];

/// The arena the frontend's barriers expect: `ARENA_BYTES` before its end.
const ARENA_WORDS: usize = (super::general::ARENA_BYTES / 8) as usize;

/// Whether the server started: from now on a pause costs more than the space.
static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn started() {
    STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The most words a copy of the process takes from it (`heap::words_to`).
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const MOST_FOUND: usize = 1 << 16;

/// How many bytes of the permanent arena are taken and not given back before a full collection:
/// fewer until `started`, as objects never move and what a mod loads for good would stay spread
/// among all it made to load it.
fn collect_after() -> i64 {
    if STARTED.load(std::sync::atomic::Ordering::Relaxed) { 96 << 20 } else { 64 << 20 }
}

/// The first bin of holes (by the power of two in their size) a small object's block comes from
/// after a collection: all while loading, when what stays for good is made; then those that
/// serve a few objects each, as a run asks for its blocks one by one.
fn first_bin() -> i64 {
    if STARTED.load(std::sync::atomic::Ordering::Relaxed) { 8 } else { 7 }
}

/// The first module with host slots the server loads; each later one (a Bukkit plugin module
/// beside the mods') gets its own, leaked for the process's life.
static RUNTIME: OnceLock<Runtime> = OnceLock::new();

thread_local! {
    /// The runtime of the module that runs on this thread, or whose words the server builds:
    /// set by its calls and arenas, the first module's otherwise. Per thread, so no lock.
    static CURRENT: Cell<*const Runtime> = const { Cell::new(std::ptr::null()) };
}

/// The runtime of the module this thread works for (`CURRENT`).
fn runtime() -> Option<&'static Runtime> {
    let current = CURRENT.with(Cell::get);
    if current.is_null() {
        RUNTIME.get()
    } else {
        // SAFETY: `CURRENT` only holds runtimes that live for the process (`RUNTIME` or leaked).
        Some(unsafe { &*current })
    }
}

/// Makes `runtime` the thread's for the guard's life, then gives back the one before.
struct Enter(*const Runtime);

impl Enter {
    fn new(runtime: Option<&'static Runtime>) -> Self {
        let next = runtime.map_or(std::ptr::null(), std::ptr::from_ref);
        Self(CURRENT.with(|current| current.replace(next)))
    }
}

impl Drop for Enter {
    fn drop(&mut self) {
        CURRENT.with(|current| current.set(self.0));
    }
}

/// A class's id, bytes and field offsets.
struct Layout {
    id: i64,
    size: usize,
    fields: HashMap<String, usize>,
}

/// A loaded general module.
pub struct GeneralModule {
    library: libloading::Library,
    exports: HashMap<(String, String, String), String>,
    /// Each lambda class id's static target and how many values it captures.
    lambdas: HashMap<i64, ((String, String, String), usize)>,
    /// Each hosted class, its superclass and the JAR's interfaces it implements (`hosted.tsv`).
    hosted_interfaces: HashMap<String, (String, Vec<String>)>,
    /// Each class id's name (`classes.tsv`).
    classes: HashMap<i64, String>,
    /// The classes whose objects the server makes and reads (`layouts.tsv`).
    layouts: HashMap<String, Layout>,
    /// Its runtime, when it has host slots.
    runtime: Option<&'static Runtime>,
    /// Its objects' sizes (`sizes.tsv`).
    shapes: heap::Shapes,
    runs: Mutex<Runs>,
    /// Set while a snapshot looks for what is free, or that is being given back.
    collecting: std::sync::atomic::AtomicBool,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pending: Mutex<Option<Pending>>,
}

/// A collection on a snapshot, and how far what it found was given back.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
struct Pending {
    snapshot: std::sync::Arc<heap::Snapshot>,
    /// The arena's part it looked at.
    arena: (usize, usize),
    /// Room for the handles of the server's objects that go, before the free space.
    handles: usize,
    /// Looks, once it asks, for what leads to what it did not reach.
    check: Option<std::thread::JoinHandle<std::io::Result<Vec<i64>>>>,
    /// How many of the ranges are left, once it answered.
    left: Option<usize>,
    /// When a part was last given back, or it was last asked, and how long the calls waited.
    last: std::time::Instant,
    paused: std::time::Duration,
    longest: std::time::Duration,
}

fn tsv(path: &Path) -> Result<Vec<Vec<String>>> {
    Ok(std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| line.split('\t').map(ToOwned::to_owned).collect())
        .collect())
}

impl GeneralModule {
    /// Loads the module of `general_cached` and serves its host slots with `dispatch`.
    pub fn load(directory: &Path, dispatch: Box<Dispatch>) -> Result<Self> {
        COLLECTS.store(true, std::sync::atomic::Ordering::Relaxed);
        heap::few_heaps();
        let library = super::native::load_library(&directory.join("module.so"))?;
        let mut exports = HashMap::new();
        for row in tsv(&directory.join("manifest.tsv"))? {
            if let [symbol, class, name, descriptor] = row.as_slice() {
                exports.insert(
                    (class.clone(), name.clone(), descriptor.clone()),
                    symbol.clone(),
                );
            }
        }
        // A module from before `hosted.tsv` has no file: no hosted class implements anything.
        let hosted_interfaces: HashMap<String, (String, Vec<String>)> = tsv(&directory.join("hosted.tsv"))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| Some((row.first()?.clone(), (row.get(1)?.clone(), row[2..].to_vec()))))
            .collect();
        // Whether one of the mods' classes related to `class` compiles the method, which keeps its name.
        let mut compiled: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
        for (class, name, descriptor) in exports.keys() {
            if hosted_interfaces.contains_key(class) {
                compiled.entry((name, descriptor)).or_default().push(class);
            }
        }
        let extends = |class: &str, of: &str| {
            std::iter::successors(Some(class), |class| hosted_interfaces.get(*class).map(|(parent, _)| parent.as_str()))
                .any(|class| class == of)
        };
        let own = |class: &str, name: &str, descriptor: &str| {
            hosted_interfaces.contains_key(class)
                && compiled
                    .get(&(name, descriptor))
                    .is_some_and(|all| all.iter().any(|other| extends(other, class) || extends(class, other)))
        };
        let mut slots = Vec::new();
        let bridge = api_bridge()?;
        for row in tsv(&directory.join("host.tsv"))? {
            if let [_, class, name, descriptor] = row.as_slice() {
                // A slot of an older version's code is served by the host's name for it.
                let (class, name, descriptor) = match &bridge {
                    Some(bridge) if !own(class, name, descriptor) => bridge.slot(class, name, descriptor),
                    _ => (class.clone(), name.clone(), descriptor.clone()),
                };
                slots.push(HostSlot {
                    class,
                    name,
                    descriptor,
                });
            }
        }
        // SAFETY: the module exports these symbols with these types; data symbols may be unaligned.
        let (string_id, foreign_id, table) = unsafe {
            let string_id: libloading::Symbol<'_, *const i64> =
                library.get(b"pumpkin_aot_string_id")?;
            let foreign_id: libloading::Symbol<'_, *const i64> =
                library.get(b"pumpkin_aot_foreign_id")?;
            let table: libloading::Symbol<'_, *mut usize> = library.get(b"pumpkin_aot_host")?;
            (
                (*string_id).read_unaligned(),
                (*foreign_id).read_unaligned(),
                *table,
            )
        };
        for (index, slot) in slots.iter().enumerate() {
            let arguments = parameter_count(&slot.descriptor);
            let function = trampoline(arguments)
                .ok_or_else(|| format!("{}.{}: demasiados argumentos", slot.class, slot.name))?;
            // SAFETY: the table has one word per slot of `host.tsv`; Cranelift data may be unaligned.
            unsafe { table.add(index).write_unaligned(function) };
        }
        let mut runtime = None;
        if !slots.is_empty() {
            let classes = tsv(&directory.join("classes.tsv"))?;
            let class_id = |class: &str| {
                classes
                    .iter()
                    .find_map(|row| match row.as_slice() {
                        [id, name] if name == class => id.parse().ok(),
                        _ => None,
                    })
                    .unwrap_or(0)
            };
            let (integer_id, list_id, double_id) = (
                class_id("java/lang/Integer"),
                class_id("java/util/ArrayList"),
                class_id("java/lang/Double"),
            );
            // SAFETY: the module exports its boxes' data under this name when it uses them.
            let integer_cache = unsafe {
                library
                    .get::<*const u8>(b"pumpkin_aot_box_I")
                    .map_or(0, |symbol| *symbol as usize)
            };
            // SAFETY: as the integers', the module exports its two `Boolean`s under this name.
            let boolean_cache = unsafe {
                library
                    .get::<*const u8>(b"pumpkin_aot_box_Z")
                    .map_or(0, |symbol| *symbol as usize)
            };
            let made = Runtime {
                    notes: slots.iter().map(|_| OnceLock::new()).collect(),
                    slots,
                    string_id,
                    foreign_id,
                    dispatch,
                    wrappers: Mutex::default(),
                    // SAFETY: an atomic is laid out as its integer; zeroed memory stays
                    // untouched until a wrapper is made.
                    coded: unsafe { Box::from_raw(Box::into_raw(vec![0_i64; CODED_COUNT].into_boxed_slice()) as *mut [std::sync::atomic::AtomicI64]) },
                    integer_id,
                    integer_cache,
                    boolean_cache,
                    list_id,
                    double_id,
                    float_id: class_id("java/lang/Float"),
                    other_list_ids: super::general::collections::OTHER_LISTS.map(class_id),
                    // SAFETY: the module exports the counter's eight bytes under this name.
                    initializing: unsafe {
                        library
                            .get::<*const u8>(b"pumpkin_aot_initializing")
                            .map_or(0, |symbol| *symbol as usize)
                    },
                    // SAFETY: as `initializing`, the module's eight-byte depths.
                    depths: [&b"pumpkin_aot_depth"[..], b"pumpkin_aot_string_depth"].map(|name| unsafe {
                        library.get::<*const u8>(name).map_or(0, |symbol| *symbol as usize)
                    }),
                };
            // The first module's runtime is the process's; a later one's is leaked, as it lives as long.
            runtime = Some(match RUNTIME.set(made) {
                Ok(()) => RUNTIME.get().ok_or("sin runtime")?,
                Err(made) => {
                    SEVERAL.store(true, std::sync::atomic::Ordering::Relaxed);
                    Box::leak(Box::new(made))
                }
            });
        }
        let mut lambdas = HashMap::new();
        for row in tsv(&directory.join("lambdas.tsv"))? {
            if let [id, class, name, descriptor, captured] = row.as_slice()
                && let (Ok(id), Ok(captured)) = (id.parse(), captured.parse())
            {
                lambdas.insert(
                    id,
                    ((class.clone(), name.clone(), descriptor.clone()), captured),
                );
            }
        }
        let classes = tsv(&directory.join("classes.tsv"))?
            .into_iter()
            .filter_map(|row| match row.as_slice() {
                [id, name] => Some((id.parse().ok()?, name.clone())),
                _ => None,
            })
            .collect();
        let layouts = tsv(&directory.join("layouts.tsv"))?
            .into_iter()
            .filter_map(|row| {
                let fields = row.get(3..)?.chunks_exact(2).filter_map(|field| Some((field[0].clone(), field[1].parse().ok()?)));
                Some((row[0].clone(), Layout { id: row[1].parse().ok()?, size: row[2].parse().ok()?, fields: fields.collect() }))
            })
            .collect();
        let mut shapes = heap::Shapes::default();
        for row in tsv(&directory.join("sizes.tsv"))? {
            if let [id, size, shape] = row.as_slice() {
                let id: usize = id.parse()?;
                if shapes.0.len() <= id {
                    shapes.0.resize(id + 1, (0, Shape::Plain));
                }
                shapes.0[id] = (
                    size.parse()?,
                    match shape.as_str() {
                        "1" => Shape::Collection,
                        "2" => Shape::Node,
                        _ => Shape::Plain,
                    },
                );
            }
        }
        Ok(Self {
            shapes,
            runs: Mutex::default(),
            collecting: std::sync::atomic::AtomicBool::new(false),
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            pending: Mutex::new(None),
            library,
            exports,
            layouts,
            hosted_interfaces,
            lambdas,
            classes,
            runtime,
        })
    }

    /// The static method a lambda of the module calls, when it captures nothing and compiled:
    /// the server may keep that and run it after the lambda's call has ended.
    pub fn lambda_target(&self, word: i64) -> Option<(String, String, String)> {
        if word == 0 || handle_of(word).is_some() {
            return None;
        }
        // SAFETY: the module passes object pointers, whose first word is the class id.
        let id = unsafe { *(word as *const i64) };
        let (target, captured) = self.lambdas.get(&id)?;
        (*captured == 0 && self.has(&target.0, &target.1, &target.2)).then(|| target.clone())
    }

    /// The class of an object of the module, and for a `Class` object (`Foo.class`) the class it
    /// stands for: what a mod hands `IEventBus.register`.
    pub fn class_of(&self, word: i64) -> Option<(&str, Option<&str>)> {
        if word == 0 || handle_of(word).is_some() {
            return None;
        }
        // SAFETY: the module passes object pointers, whose first word is the class id; a
        // `Class` object keeps the id of its class in the next word.
        let id = unsafe { *(word as *const i64) };
        let class = self.classes.get(&id)?;
        let stands_for = (class == "java/lang/Class")
            .then(|| self.classes.get(&unsafe { *((word + 8) as *const i64) }))
            .flatten();
        Some((class, stands_for.map(String::as_str)))
    }

    /// An object of `class` with these fields, made without its constructor; `None` when the
    /// module does not compile the class.
    pub fn make(&self, class: &str, fields: &[(&str, i64)]) -> Option<i64> {
        let layout = self.layouts.get(class)?;
        let mut words = vec![0_u64; layout.size.div_ceil(8)];
        words[0] = layout.id as u64;
        for (field, value) in fields {
            *words.get_mut(layout.fields.get(*field)? / 8)? = *value as u64;
        }
        Some(built(words))
    }

    /// Whether the module compiles this class of Minecraft.
    pub fn compiles(&self, class: &str) -> bool {
        self.layouts.contains_key(class)
    }

    /// The word a field of an object of `class`, or of a class that extends it, holds.
    pub fn field(&self, word: i64, class: &str, field: &str) -> Option<i64> {
        let offset = *self.layouts.get(class)?.fields.get(field)?;
        // SAFETY: the caller's object is of the class, whose layout has the field.
        (word != 0).then(|| unsafe { *((word as usize + offset) as *const i64) })
    }

    /// The name of an object of a compiled enum.
    pub fn enum_name(&self, word: i64) -> Option<String> {
        read_string(self.field(word, "java/lang/Enum", "name")?)
    }

    /// A compiled lambda's target and the values it captured, which the server may keep while
    /// the lambda lives (one made in the permanent arena lives with the module): calling the
    /// target with them first, then the interface's arguments, runs the lambda.
    pub fn lambda_call(&self, word: i64) -> Option<((String, String, String), Vec<i64>)> {
        if word == 0 || handle_of(word).is_some() {
            return None;
        }
        // SAFETY: the module passes object pointers, whose first word is the class id.
        let id = unsafe { *(word as *const i64) };
        let (target, captured) = self.lambdas.get(&id)?;
        if !self.has(&target.0, &target.1, &target.2) {
            return None;
        }
        // SAFETY: a lambda keeps its captured values in the words after its header.
        let words = (0..*captured)
            .map(|index| unsafe { *((word + 8 + 8 * index as i64) as *const i64) })
            .collect();
        Some((target.clone(), words))
    }

    /// A lambda's target and captured words even when the target is an unexported library lambda
    /// combinator, so the host can decompose combinators like `Lists.andPredicate`.
    pub fn raw_lambda(&self, word: i64) -> Option<((String, String, String), Vec<i64>)> {
        if word == 0 || handle_of(word).is_some() {
            return None;
        }
        // SAFETY: the module passes object pointers, whose first word is the class id.
        let id = unsafe { *(word as *const i64) };
        let (target, captured) = self.lambdas.get(&id)?;
        // SAFETY: a lambda keeps its captured values in the words after its header.
        let words = (0..*captured)
            .map(|index| unsafe { *((word + 8 + 8 * index as i64) as *const i64) })
            .collect();
        Some((target.clone(), words))
    }

    /// Runs a lambda the module handed the server, as its interface method would: its target
    /// with the captured values first, then `arguments`. `None` for an object that is no
    /// lambda of the module, or one whose target did not compile.
    pub fn run_lambda(&self, word: i64, arguments: &[i64]) -> Option<Result<(i32, i64)>> {
        if word == 0 || handle_of(word).is_some() {
            return None;
        }
        // SAFETY: the module passes object pointers, whose first word is the class id.
        let id = unsafe { *(word as *const i64) };
        let ((class, name, descriptor), captured) = self.lambdas.get(&id)?;
        if !self.has(class, name, descriptor) {
            return None;
        }
        // SAFETY: a lambda keeps its captured values in the words after its header.
        let mut words: Vec<i64> = (0..*captured)
            .map(|index| unsafe { *((word + 8 + 8 * index as i64) as *const i64) })
            .collect();
        words.extend_from_slice(arguments);
        Some(self.call(class, name, descriptor, &words))
    }

    /// Whether the module compiled the method.
    /// The server classes' members the module calls.
    #[must_use]
    pub fn host_slots(&self) -> &'static [HostSlot] {
        self.runtime.map_or(&[], |runtime| runtime.slots.as_slice())
    }

    /// The classes that export a method of this name and descriptor.
    pub fn exporters(&self, name: &str, descriptor: &str) -> Vec<String> {
        self.exports
            .keys()
            .filter(|(_, method, signature)| method == name && signature == descriptor)
            .map(|(class, ..)| class.clone())
            .collect()
    }

    /// Whether a hosted class's objects are instances of `of`: the class itself, one of the
    /// JAR's interfaces it implements, or so its superclass's objects; for a server class, its
    /// own hierarchy (`server_is_a`).
    /// A hosted class's superclass: another hosted class, or the server's it extends.
    pub fn hosted_super(&self, class: &str) -> Option<&str> {
        self.hosted_interfaces.get(class).map(|(parent, _)| parent.as_str()).filter(|parent| !parent.is_empty())
    }

    pub fn is_hosted(&self, class: &str) -> bool {
        self.hosted_interfaces.contains_key(class)
    }

    pub fn hosted_is_a(&self, class: &str, of: &str) -> bool {
        if class == of {
            return true;
        }
        match self.hosted_interfaces.get(class) {
            Some((parent, interfaces)) => {
                interfaces.iter().any(|interface| interface == of || server_is_a(interface, of))
                    || (!parent.is_empty() && self.hosted_is_a(parent, of))
            }
            None => server_is_a(class, of),
        }
    }

    /// The compiled methods a class exports: name and descriptor.
    pub fn methods_of(&self, class: &str) -> Vec<(String, String)> {
        self.exports
            .keys()
            .filter(|(owner, ..)| owner == class)
            .map(|(_, name, descriptor)| (name.clone(), descriptor.clone()))
            .collect()
    }

    pub fn has(&self, class: &str, name: &str, descriptor: &str) -> bool {
        self.exports
            .contains_key(&(class.to_owned(), name.to_owned(), descriptor.to_owned()))
    }

    /// Calls a compiled method with raw argument words, `this` first: its status (0 when it
    /// returned) and result word. Inside another call on this thread it shares that call's
    /// arena; an outer call's arena and the strings built for it are released after it.
    pub fn call(
        &self,
        class: &str,
        name: &str,
        descriptor: &str,
        arguments: &[i64],
    ) -> Result<(i32, i64)> {
        let started = trace_lock().then(std::time::Instant::now);
        // With `PUMPKIN_AOT_TRACE_ENTER`, each call as it starts and ends, with its thread.
        let entered = std::env::var_os("PUMPKIN_AOT_TRACE_ENTER").is_some();
        if entered {
            eprintln!("MODULE> {:?} {class}.{name}", std::thread::current().name());
        }
        // With `PUMPKIN_AOT_TRACE`, the refusal site this call reports is one it reached.
        if std::env::var_os("PUMPKIN_AOT_TRACE").is_some()
            // SAFETY: a module exports its refusal site as one `i64`.
            && let Ok(site) = unsafe { self.library.get::<*mut i64>(super::general::REFUSAL_SITE.as_bytes()) }
        {
            // SAFETY: as above; the module is not running this call yet.
            unsafe { (*site).write_unaligned(0) };
            // SAFETY: as the refusal site.
            if let Ok(failure) = unsafe { self.library.get::<*mut i64>(super::general::INIT_FAILURE.as_bytes()) } {
                unsafe { (*failure).write_unaligned(0) };
            }
        }
        let _enter = Enter::new(self.runtime);
        let mut outcome = one_thread(|| self.call_raw(class, name, descriptor, arguments))?;
        if entered {
            eprintln!("MODULE< {:?} {class}.{name} {}", std::thread::current().name(), outcome.0);
        }
        if let Some(started) = started
            && started.elapsed().as_millis() > 500
        {
            eprintln!("SLOW {class}.{name}{descriptor} {} ms", started.elapsed().as_millis());
        }
        // A traced refusal carries the frontend's line that emitted it (`UNSITE`).
        if outcome.0 > 255 {
            eprintln!("UNSITE {} reached", outcome.0 >> 8);
            outcome.0 &= 0xff;
        }
        // With `PUMPKIN_AOT_TRACE`, a refused call names the last refusal site it reached, as the
        // compilation's trace numbers them (`SITE n`).
        if (outcome.0 == 11
            || (matches!(outcome.0, 7 | 10) && std::env::var_os("PUMPKIN_AOT_TRACE_CASTS").is_some()))
            && std::env::var_os("PUMPKIN_AOT_TRACE").is_some()
        {
            // SAFETY: a module exports its refusal site as one `i64`.
            let site: Option<libloading::Symbol<'_, *mut i64>> =
                unsafe { self.library.get(super::general::REFUSAL_SITE.as_bytes()).ok() };
            // SAFETY: as above; the module is not running and its data is not aligned.
            let reached = site.map_or(0, |site| unsafe { (*site).read_unaligned() });
            // A class refused before carries the frontend's line of that refusal above the site.
            let before = if reached > 0xffff_ffff { format!(" UNSITE {} (<clinit>)", reached >> 32) } else { String::new() };
            eprintln!("REFUSED {class}.{name}{descriptor} SITE {}{before}", reached as i32);
        }
        // A `<clinit>` that threw names itself the same way, with the exception's status.
        if outcome.0 == 6 && std::env::var_os("PUMPKIN_AOT_TRACE").is_some() {
            // SAFETY: as above.
            let site: Option<libloading::Symbol<'_, *mut i64>> =
                unsafe { self.library.get(super::general::INIT_FAILURE.as_bytes()).ok() };
            // SAFETY: as above.
            let reached = site.map_or(0, |site| unsafe { (*site).read_unaligned() });
            // SAFETY: as above.
            let cast: Option<libloading::Symbol<'_, *mut i64>> =
                unsafe { self.library.get(super::general::REFUSAL_SITE.as_bytes()).ok() };
            let cast = cast.map_or(0, |site| unsafe { (*site).read_unaligned() });
            eprintln!(
                "INITFAILED {class}.{name}{descriptor} SITE {} status {} (last refusal or traced cast: SITE {cast})",
                reached >> 8,
                reached & 0xff
            );
        }
        Ok(outcome)
    }

    fn call_raw(
        &self,
        class: &str,
        name: &str,
        descriptor: &str,
        arguments: &[i64],
    ) -> Result<(i32, i64)> {
        type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;
        type Shared = unsafe extern "C" fn(*const i64, *mut i64, *mut Header) -> i32;
        let symbol = self
            .exports
            .get(&(class.to_owned(), name.to_owned(), descriptor.to_owned()))
            .ok_or_else(|| format!("{class}.{name}{descriptor} sin compilar"))?;
        let mut out = 0_i64;
        // SAFETY: a module from before shared calls has only the plain entry.
        let shared: Option<libloading::Symbol<'_, Shared>> =
            unsafe { self.library.get(format!("{symbol}_in").as_bytes()).ok() };
        let Some(shared) = shared else {
            // SAFETY: the symbol comes from the manifest and takes this ABI.
            let entry: libloading::Symbol<'_, Entry> =
                unsafe { self.library.get(symbol.as_bytes())? };
            // SAFETY: one word per parameter of the compiled method.
            let status = unsafe { entry(arguments.as_ptr(), &raw mut out) };
            BUILT.with(|built| built.borrow_mut().clear());
            return Ok((status, out));
        };
        let current = ARENA.with(Cell::get);
        if !current.is_null() {
            // SAFETY: the outer call's arena lives until that call returns, after this one.
            let status = unsafe { shared(arguments.as_ptr(), &raw mut out, current) };
            // SAFETY: as below, the thrown object is the header's third word.
            let thrown = unsafe { word(current, 2) };
            if status == THROWN && handle_of(thrown).is_some() {
                out = thrown;
            }
            return Ok((status, out));
        }
        let status = in_one_arena(|| {
            let pointer = ARENA.with(Cell::get);
            // SAFETY: one word per parameter, and the arena outlives the call.
            let status = unsafe { shared(arguments.as_ptr(), &raw mut out, pointer) };
            // A server object the module threw, as a command's `CommandSyntaxException`: the
            // object itself, which the arena's exception slot keeps, for the server to read.
            // SAFETY: the header has the thrown object in its third word.
            let thrown = unsafe { word(pointer, 2) };
            if status == THROWN && handle_of(thrown).is_some() {
                out = thrown;
            }
            status
        });
        Ok((status, out))
    }
}

/// The module's statics and its permanent arena are shared by every thread, and its
/// collections are not concurrent (`ConcurrentHashMap` is modelled as `HashMap`): its calls run
/// one thread at a time. A call the server makes from inside one (a host slot that runs a
/// lambda) is on the same thread and goes on.
// shortcut: a host slot that waits for a lock another thread holds while that thread waits for
// the module would deadlock; no slot waits on an engine lock today. Revisit before slots that
// lock chunks from generation threads.
// A world generation worker's calls are of low priority (`low_priority`): they let the server's
// other threads have the lock first, and give it to them at the worker's calls to the server
// (`yield_to_others`), so a placement of seconds does not hold the server's tick.
static CALLS: Mutex<()> = Mutex::new(());

thread_local! {
    /// How deep this thread is in the module's calls, so only the outer one takes `CALLS`.
    static DEPTH: Cell<usize> = const { Cell::new(0) };
    /// The outer call's hold of `CALLS`, which `yield_to_others` may give up for a while.
    static HELD: std::cell::RefCell<Option<std::sync::MutexGuard<'static, ()>>> =
        const { std::cell::RefCell::new(None) };
    /// Whether this thread's calls give way to the others' (`low_priority`).
    static LOW: Cell<bool> = const { Cell::new(false) };
    /// Until when this thread keeps the module in its turn (`TURN`), since `EPOCH`.
    static TURN_END: Cell<std::time::Duration> = const { Cell::new(std::time::Duration::ZERO) };
}

/// The threads of high priority waiting for `CALLS`, and the gate low-priority ones wait at
/// while there are any.
static HIGH_WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static GATE: Mutex<()> = Mutex::new(());
static GATE_OPEN: std::sync::Condvar = std::sync::Condvar::new();

/// The module's count of monitors held (`general::INITIALIZING`'s second word), or null.
fn monitors() -> Option<*mut i64> {
    runtime()
        .filter(|runtime| runtime.initializing != 0)
        .map(|runtime| (runtime.initializing + 8) as *mut i64)
}

/// Takes `CALLS` for this thread's outer call: a low-priority thread first lets every waiting
/// high-priority one have it. Whoever takes it holds no monitor yet: a new call has none and a
/// thread gives the module away only with none (`yield_to_others`), so the count starts at 0,
/// which also clears what a throw out of a `synchronized` method left.
fn acquire() {
    acquire_lock();
    if let Some(held) = monitors() {
        // SAFETY: the module's eight bytes, written only by the thread holding `CALLS`.
        unsafe { held.write_unaligned(0) };
    }
}

/// How long after a high-priority thread's call low-priority ones keep away: the server's tick
/// makes many short calls one after another, which would otherwise each wait for the worker's
/// next call to the server.
const GRACE: std::time::Duration = std::time::Duration::from_millis(5);

/// How long a low-priority thread waits before it has a turn of `TURN` anyway: a tick that makes
/// calls all the time, as after a teleport, would otherwise keep the terrain from the player.
const PATIENCE: std::time::Duration = std::time::Duration::from_millis(25);
const TURN: std::time::Duration = std::time::Duration::from_millis(2);

/// Whether a low-priority thread takes its turn, for which the high-priority ones wait at the
/// gate; and when the last turn ended, since `EPOCH`, as all those threads share them.
static TURN_DUE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TURN_LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// When a high-priority thread's last outer call ended, since `EPOCH`.
static HIGH_LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();

fn since_epoch() -> std::time::Duration {
    EPOCH.get_or_init(std::time::Instant::now).elapsed()
}

fn acquire_lock() {
    use std::sync::atomic::Ordering;
    if LOW.with(Cell::get) {
        let asked = since_epoch();
        let mut gate = GATE.lock().unwrap_or_else(PoisonError::into_inner);
        let (guard, turn) = loop {
            let now = since_epoch();
            let last = std::time::Duration::from_micros(HIGH_LAST.load(Ordering::Acquire));
            let quiet = now.saturating_sub(last);
            let busy = HIGH_WAITING.load(Ordering::Acquire) > 0;
            // Only when free: `quiet` also grows during a long call, and those that call one after
            // another take the lock before one that waits at it.
            if !busy && quiet >= GRACE {
                match CALLS.try_lock() {
                    Ok(guard) => break (guard, false),
                    Err(std::sync::TryLockError::Poisoned(poisoned)) => break (poisoned.into_inner(), false),
                    Err(std::sync::TryLockError::WouldBlock) => {}
                }
            }
            let since = asked.max(std::time::Duration::from_micros(TURN_LAST.load(Ordering::Acquire)));
            let left = (since + PATIENCE).saturating_sub(now);
            if left.is_zero() && !TURN_DUE.swap(true, Ordering::AcqRel) {
                drop(gate);
                break (CALLS.lock().unwrap_or_else(PoisonError::into_inner), true);
            }
            // Another's turn when none is left; its end notifies nobody of this priority.
            let left = if left.is_zero() { TURN } else { left };
            let calm = if quiet < GRACE { GRACE - quiet } else { std::time::Duration::from_millis(1) };
            let wait = if busy { left } else { left.min(calm) };
            gate = GATE_OPEN.wait_timeout(gate, wait).unwrap_or_else(PoisonError::into_inner).0;
        };
        HELD.with(|held| *held.borrow_mut() = Some(guard));
        TURN_END.with(|end| end.set(if turn { since_epoch() + TURN } else { std::time::Duration::ZERO }));
        if turn {
            TURN_LAST.store((since_epoch() + TURN).as_micros() as u64, Ordering::Release);
            let _gate = GATE.lock().unwrap_or_else(PoisonError::into_inner);
            TURN_DUE.store(false, Ordering::Release);
            GATE_OPEN.notify_all();
        }
    } else {
        HIGH_WAITING.fetch_add(1, Ordering::AcqRel);
        if TURN_DUE.load(Ordering::Acquire) {
            let mut gate = GATE.lock().unwrap_or_else(PoisonError::into_inner);
            while TURN_DUE.load(Ordering::Acquire) {
                gate = GATE_OPEN.wait(gate).unwrap_or_else(PoisonError::into_inner);
            }
        }
        let guard = CALLS.lock().unwrap_or_else(PoisonError::into_inner);
        if HIGH_WAITING.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _gate = GATE.lock().unwrap_or_else(PoisonError::into_inner);
            GATE_OPEN.notify_all();
        }
        HELD.with(|held| *held.borrow_mut() = Some(guard));
    }
}

/// Runs `calls` with this thread's module calls of low priority: a world generation worker's,
/// which give the lock to the server's other threads at each call to the server
/// (`yield_to_others`), so a long placement does not stop the server's tick.
pub fn low_priority<R>(calls: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            LOW.with(|low| low.set(self.0));
        }
    }
    let _restore = Restore(LOW.with(|low| low.replace(true)));
    calls()
}

thread_local! {
    /// The module whose permanent arena this thread's calls fill and that arena's header, null
    /// outside them.
    static COLLECTED: Cell<(*const GeneralModule, *mut Header)> = const { Cell::new((std::ptr::null(), std::ptr::null_mut())) };
}

/// At a call to the server where `yield_to_others` may be called too: a full collection when one
/// is due, so a call that makes gigabytes to keep little, a reload, does not fill the arena.
pub fn collect_between_calls() {
    let (module, header) = COLLECTED.with(Cell::get);
    // SAFETY: `permanent_arena`, which set both, is still running on this thread.
    if module.is_null() || unsafe { !(*module).to_collect(header) } || HELD.with(|held| held.borrow().is_none()) {
        return;
    }
    // SAFETY: as above.
    unsafe { &*module }.collect_between(header);
}

/// At a call to the server from a low-priority thread's module code: when a high-priority
/// thread waits, gives it the lock and takes it back after. Not inside a `<clinit>`, whose
/// class another thread would see half made, nor inside `synchronized`; the server calls it only where the module's own
/// collections are not halfway through a change (see the server's `serve`). Only from a
/// reclaimable run: another thread's joins it, and after any other call its objects stay
/// (`retain`), as that may keep some.
pub fn yield_to_others() {
    if !LOW.with(Cell::get)
        || TRACKED.with(Cell::get).is_null()
        || HIGH_WAITING.load(std::sync::atomic::Ordering::Acquire) == 0
        || HELD.with(|held| held.borrow().is_none())
        || since_epoch() < TURN_END.with(Cell::get)
    {
        return;
    }
    // SAFETY: the module's counters, eight bytes each that may be unaligned, which only the
    // thread holding `CALLS` (this one) writes.
    let initializing = runtime().is_some_and(|runtime| {
        runtime.initializing != 0 && unsafe { (runtime.initializing as *const i64).read_unaligned() } > 0
    });
    let in_monitor = monitors().is_some_and(|held| unsafe { held.read_unaligned() } > 0);
    if initializing || in_monitor {
        return;
    }
    YIELDED.with(|yielded| yielded.set(true));
    let before = untracked_calls();
    // The module's depths are this thread's while it holds the module: the others start from
    // 0, and it gets its own back.
    let depths = runtime().map_or([0; 2], |runtime| runtime.depths).map(|at| at as *mut i64);
    // SAFETY: the module's eight-byte counters, which only the thread holding `CALLS` touches.
    let kept = depths.map(|depth| {
        if depth.is_null() {
            return 0;
        }
        unsafe {
            let kept = depth.read_unaligned();
            depth.write_unaligned(0);
            kept
        }
    });
    HELD.with(|held| drop(held.borrow_mut().take()));
    acquire();
    if untracked_calls() != before {
        retain();
    }
    for (depth, kept) in depths.into_iter().zip(kept) {
        if !depth.is_null() {
            // SAFETY: as above; this thread holds `CALLS` again, and whoever ran meanwhile
            // left 0.
            unsafe { depth.write_unaligned(kept) };
        }
    }
}

/// With `PUMPKIN_AOT_TRACE`: outer calls, total and longest wait for the lock and total and
/// longest hold, in microseconds.
static LOCK_STATS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// `(outer calls, waited ms, longest wait ms, held ms, longest hold ms)` so far.
pub fn lock_stats() -> (u64, u64, u64, u64, u64) {
    let read = |at: usize| LOCK_STATS[at].load(std::sync::atomic::Ordering::Relaxed);
    (read(0), read(1) / 1000, read(2) / 1000, read(3) / 1000, read(4) / 1000)
}

fn trace_lock() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| ["PUMPKIN_AOT_TRACE", "PUMPKIN_AOT_PROFILE"].iter().any(|name| std::env::var_os(name).is_some()))
}

fn one_thread<R>(call: impl FnOnce() -> R) -> R {
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            DEPTH.with(|depth| depth.set(depth.get() - 1));
        }
    }
    let outer = DEPTH.with(Cell::get) == 0;
    let traced = outer && trace_lock();
    let asked = traced.then(std::time::Instant::now);
    /// Gives up the outer call's hold, also when it unwinds.
    struct Release(bool);
    impl Drop for Release {
        fn drop(&mut self) {
            if self.0 {
                HELD.with(|held| drop(held.borrow_mut().take()));
                if !LOW.with(Cell::get) {
                    HIGH_LAST.store(since_epoch().as_micros() as u64, std::sync::atomic::Ordering::Release);
                }
            }
        }
    }
    if outer {
        #[cfg(target_arch = "x86_64")]
        heap::with_registers_stored(acquire);
        #[cfg(not(target_arch = "x86_64"))]
        acquire();
        OUTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let guard = Release(outer);
    let got = asked.map(|asked| {
        let waited = asked.elapsed().as_micros() as u64;
        LOCK_STATS[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        LOCK_STATS[1].fetch_add(waited, std::sync::atomic::Ordering::Relaxed);
        LOCK_STATS[2].fetch_max(waited, std::sync::atomic::Ordering::Relaxed);
        std::time::Instant::now()
    });
    DEPTH.with(|depth| depth.set(depth.get() + 1));
    let leave = Leave;
    let result = call();
    drop(leave);
    if let Some(got) = got {
        let held = got.elapsed().as_micros() as u64;
        LOCK_STATS[3].fetch_add(held, std::sync::atomic::Ordering::Relaxed);
        LOCK_STATS[4].fetch_max(held, std::sync::atomic::Ordering::Relaxed);
    }
    drop(guard);
    result
}

/// Runs `calls` with one arena for every call of the module they make on this thread, so the
/// objects one call leaves in the server's hands stay valid for the next; the arena and the
/// strings built for it go when `calls` returns. Inside another such run, `calls` shares it.
pub fn in_one_arena<R>(calls: impl FnOnce() -> R) -> R {
    if !ARENA.with(Cell::get).is_null() {
        return calls();
    }
    /// Clears the thread's arena and built objects even when `calls` unwinds, before the
    /// block they point into goes.
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ARENA.with(|arena| arena.set(std::ptr::null_mut()));
            BUILT.with(|built| built.borrow_mut().clear());
        }
    }
    let mut block = vec![0_u64; ARENA_WORDS].into_boxed_slice();
    let base = block.as_mut_ptr() as i64;
    let mut header = Box::new([base, base + super::general::ARENA_BYTES, 0, 0]);
    let pointer: *mut Header = &raw mut *header;
    ARENA.with(|arena| arena.set(pointer));
    let _reset = Reset;
    calls()
}

/// The module's `Integer` for `value`: its cached box from -128 to 127, as `valueOf` gives,
/// else one built for the current call.
pub fn integer(value: i32) -> i64 {
    let Some(runtime) = runtime() else {
        return 0;
    };
    if runtime.integer_cache != 0 && (-128..=127).contains(&value) {
        return (runtime.integer_cache + (value + 128) as usize * 16) as i64;
    }
    built(vec![runtime.integer_id as u64, value as u32 as u64])
}

/// The module's own `Boolean` for `value`, the one `Boolean.valueOf` gives; `None` when the
/// module has no booleans.
pub fn boolean(value: bool) -> Option<i64> {
    let runtime = runtime()?;
    (runtime.boolean_cache != 0).then(|| (runtime.boolean_cache + usize::from(value) * 16) as i64)
}

/// The value of a module `Integer`, `None` for `null` or another object.
pub fn read_integer(word: i64) -> Option<i32> {
    let runtime = runtime()?;
    // SAFETY: the module passes object pointers, whose first word is the class id; a box has
    // its value next.
    (word != 0 && unsafe { *(word as *const i64) } == runtime.integer_id)
        .then(|| unsafe { *((word + 8) as *const i32) })
}

/// An array of references for the module, alive until the outer call ends: the server's
/// objects as their wrappers.
pub fn object_array(elements: &[i64]) -> i64 {
    let mut words = Vec::with_capacity(elements.len() + 1);
    words.push(elements.len() as u64 | ((super::general::opaque_tag() as u64) << 32));
    words.extend(elements.iter().map(|&element| element as u64));
    built(words)
}

/// A `long[]` for the module, alive until the outer call ends.
pub fn long_array(elements: &[i64]) -> i64 {
    let mut words = Vec::with_capacity(elements.len() + 1);
    words.push(elements.len() as u64 | ((super::general::long_tag() as u64) << 32));
    words.extend(elements.iter().map(|&element| element as u64));
    built(words)
}

/// A `double[]` for the module, alive until the outer call ends.
pub fn double_array(elements: &[f64]) -> i64 {
    let mut words = Vec::with_capacity(elements.len() + 1);
    words.push(elements.len() as u64 | ((super::general::double_tag() as u64) << 32));
    words.extend(elements.iter().map(|element| element.to_bits()));
    built(words)
}

/// An `int[]` for the module, alive until the outer call ends.
pub fn int_array(elements: &[i32]) -> i64 {
    let bytes: Vec<u8> = elements.iter().flat_map(|element| element.to_le_bytes()).collect();
    packed(elements.len(), super::general::int_tag(), &bytes)
}

/// A `byte[]` for the module, alive until the outer call ends.
pub fn byte_array(elements: &[u8]) -> i64 {
    packed(elements.len(), super::general::byte_tag(), elements)
}

fn packed(length: usize, tag: i32, bytes: &[u8]) -> i64 {
    let mut words = vec![length as u64 | ((tag as u64) << 32)];
    words.extend(bytes.chunks(8).map(|chunk| {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        u64::from_le_bytes(word)
    }));
    built(words)
}

/// The elements of an `int[]` the module passed, `None` for `null` or another object.
pub fn read_int_array(word: i64) -> Option<Vec<i32>> {
    read_packed(word, super::general::int_tag())
}

/// The elements of a `byte[]` the module passed, `None` for `null` or another object.
pub fn read_byte_array(word: i64) -> Option<Vec<u8>> {
    read_packed(word, super::general::byte_tag())
}

fn read_packed<T: Copy>(word: i64, tag: i32) -> Option<Vec<T>> {
    // SAFETY: the module passes its objects and arrays: an array's header is its length and
    // its tag, and `length` elements of the tag's type follow it.
    unsafe {
        (word != 0 && (*(word as *const i64) >> 32) as i32 == tag).then(|| {
            let length = *(word as *const i32) as usize;
            std::slice::from_raw_parts((word + 8) as *const T, length).to_vec()
        })
    }
}

/// Zeroed `bytes` from the arena of the current call, where the module's own objects go, so
/// that its code may store into what the server makes there; `None` outside a call or when
/// the arena is full.
fn arena_allocate(bytes: i64) -> Option<i64> {
    let header = ARENA.with(Cell::get);
    if header.is_null() {
        return None;
    }
    let size = (bytes + 7) & !7;
    // SAFETY: the header is the current call's, `[next, end, thrown, refill]`; the permanent
    // arena's is module data that may be unaligned. The words between `next` and `end` are free
    // and zero, and `refill` is null or the C routine that finds as many elsewhere.
    unsafe {
        let words = header.cast::<i64>();
        let (next, end) = (words.read_unaligned(), words.add(1).read_unaligned());
        if next + size > end {
            type Refill = unsafe extern "C" fn(*mut Header, i64) -> i64;
            let refill: Option<Refill> = words.add(3).cast::<Option<Refill>>().read_unaligned();
            return refill.map(|refill| refill(header, size)).filter(|&at| at != 0);
        }
        words.write_unaligned(next + size);
        Some(next)
    }
}

/// A `Double` box for the module, alive until the outer call ends; `None` for a module with no
/// `Double` class.
pub fn double(value: f64) -> Option<i64> {
    let runtime = runtime()?;
    (runtime.double_id != 0).then(|| built(vec![runtime.double_id as u64, value.to_bits()]))
}

/// The value of a module `Double`, `None` for `null` or another object.
pub fn read_double(word: i64) -> Option<f64> {
    let runtime = runtime()?;
    // SAFETY: as `read_integer`; a `Double` keeps its bits in the word after the class id.
    (word != 0 && runtime.double_id != 0 && unsafe { *(word as *const i64) } == runtime.double_id)
        .then(|| f64::from_bits(unsafe { *((word + 8) as *const u64) }))
}

/// The value of a module `Float`, `None` for `null` or another object.
pub fn read_float(word: i64) -> Option<f32> {
    let runtime = runtime()?;
    // SAFETY: as `read_integer`; a `Float` keeps its bits in the word after the class id.
    (word != 0 && runtime.float_id != 0 && unsafe { *(word as *const i64) } == runtime.float_id)
        .then(|| f32::from_bits(unsafe { *((word + 8) as *const u32) }))
}

/// An empty `java.util.ArrayList` in the call's arena, which the module's code fills:
/// `[id, Object[], size, modCount]`, with no array until the first `add`.
pub fn array_list() -> Option<i64> {
    let runtime = runtime()?;
    if runtime.list_id == 0 {
        return None;
    }
    let list = arena_allocate(32)?;
    // SAFETY: four words of the arena, just taken.
    unsafe { *(list as *mut i64) = runtime.list_id };
    Some(list)
}

/// The elements of one of the module's `ArrayList`s or immutable lists, `None` for anything
/// else.
pub fn read_list(word: i64) -> Option<Vec<i64>> {
    let runtime = runtime()?;
    // SAFETY: the module passes object pointers, whose first word is the class id; a list has
    // its array and size next, and the array its length first and the elements at 8.
    unsafe {
        if word == 0 {
            return None;
        }
        let class = *(word as *const i64);
        if class == 0
            || (class != runtime.list_id && !runtime.other_list_ids.contains(&class))
        {
            return None;
        }
        let (elements, size) = (*((word + 8) as *const i64), *((word + 16) as *const i64));
        if elements == 0 {
            return Some(Vec::new());
        }
        Some(std::slice::from_raw_parts((elements + 8) as *const i64, size as usize).to_vec())
    }
}

/// Appends `element` to one of the module's `ArrayList`s, as its `add`: a new array with room
/// for it in the call's arena, and one more modification.
pub fn list_push(word: i64, element: i64) -> Option<()> {
    // SAFETY: `read_list` below checks the object; only an `ArrayList` grows.
    if word == 0 || unsafe { *(word as *const i64) } != runtime()?.list_id {
        return None;
    }
    let mut elements = read_list(word)?;
    elements.push(element);
    let array = arena_allocate(8 + 8 * elements.len() as i64)?;
    // SAFETY: `read_list` checked that `word` is a list, and the array has room for the
    // elements after its header: the length and the tag of an array of references.
    unsafe {
        *(array as *mut i32) = elements.len() as i32;
        *((array + 4) as *mut i32) = super::general::reference_tag();
        std::ptr::copy_nonoverlapping(elements.as_ptr(), (array + 8) as *mut i64, elements.len());
        *((word + 8) as *mut i64) = array;
        *((word + 16) as *mut i64) = elements.len() as i64;
        *((word + 24) as *mut i64) += 1;
    }
    Some(())
}

/// `NonNullList.withSize`: an `ArrayList` full of `value`, whose array has it once more past the
/// end, where `clear_list` finds it.
pub fn filled_list(size: usize, value: i64) -> Option<i64> {
    let list = array_list()?;
    let array = arena_allocate(8 + 8 * (size as i64 + 1))?;
    // SAFETY: the array has room for its header and `size + 1` elements, and `list` is an
    // `ArrayList` just made: its array and size are the words after its class.
    unsafe {
        *(array as *mut i32) = size as i32 + 1;
        *((array + 4) as *mut i32) = super::general::reference_tag();
        std::slice::from_raw_parts_mut((array + 8) as *mut i64, size + 1).fill(value);
        *((list + 8) as *mut i64) = array;
        *((list + 16) as *mut i64) = size as i64;
    }
    Some(list)
}

/// `NonNullList.clear`: one of `filled_list` goes back to its value, any other goes empty.
pub fn clear_list(word: i64) -> Option<()> {
    // SAFETY: only an `ArrayList`, whose layout `filled_list` tells.
    unsafe {
        if word == 0 || *(word as *const i64) != runtime()?.list_id {
            return None;
        }
        let (array, size) = (*((word + 8) as *const i64), *((word + 16) as *const i64) as usize);
        if array == 0 {
            return Some(());
        }
        let elements = std::slice::from_raw_parts_mut((array + 8) as *mut i64, *(array as *const i32) as usize);
        let value = elements.get(size).copied().unwrap_or(0);
        elements[..size].fill(value);
        if value == 0 {
            *((word + 16) as *mut i64) = 0;
        }
        *((word + 24) as *mut i64) += 1;
    }
    Some(())
}

/// Keeps a block the server built in the module's layout until the outer call ends, or for
/// good in the permanent arena, whose objects may keep it.
fn built(words: Vec<u64>) -> i64 {
    let boxed = words.into_boxed_slice();
    let pointer = boxed.as_ptr() as i64;
    if in_permanent() && !TRACKED.with(Cell::get).is_null() {
        TRACKED_BUILT.with(|built| built.borrow_mut().push(boxed));
    } else if in_permanent() {
        Box::leak(boxed);
    } else {
        BUILT.with(|built| built.borrow_mut().push(boxed));
    }
    pointer
}

/// Whether the calls on this thread run in a module's permanent arena, or one of its `<clinit>`s,
/// whose objects may keep what the server hands them for good.
pub fn in_permanent() -> bool {
    PERMANENT.with(Cell::get) || runtime().is_some_and(|runtime| initializes_here(runtime.initializing))
}

/// Whether this thread runs a `<clinit>`, by the address of the module's count of those going
/// on: outside the module's calls this thread has no `CALLS`, and the count is another's.
fn initializes_here(count: usize) -> bool {
    // SAFETY: the counter is the module's, eight bytes that may be unaligned, which only the
    // thread holding `CALLS` writes: this one, inside a call.
    count != 0 && DEPTH.with(Cell::get) > 0 && unsafe { (count as *const i64).read_unaligned() } > 0
}

/// The status of a call that threw an object.
const THROWN: i32 = 10;

/// A word of an arena header: the module's own data need not be aligned.
///
/// # Safety
/// `header` points to a header of three words.
unsafe fn word(header: *mut Header, index: usize) -> i64 {
    // SAFETY: the caller's header has the word.
    unsafe { header.cast::<i64>().add(index).read_unaligned() }
}

/// The routine that keeps a free part of the arena for later objects (`hole` in
/// `general_runtime.c`).
///
/// # Safety
/// `header` is the permanent arena's, reserved.
unsafe fn hole_of(header: *mut Header) -> extern "C" fn(*mut Header, i64, i64) {
    // SAFETY: `pumpkin_arena_reserve` wrote its address there.
    unsafe { std::mem::transmute::<i64, extern "C" fn(*mut Header, i64, i64)>(word(header, heap::HOLE)) }
}

/// The blocks the runs since the last reset filled, the current one's part last.
///
/// # Safety
/// `header` is the permanent arena's, and the caller holds the module's lock.
unsafe fn made(header: *mut Header) -> Vec<(usize, usize)> {
    // SAFETY: `general_runtime.c` filled the buffer with as many words as it counts.
    let (count, mark, next) = unsafe {
        (word(header, heap::RANGES + 1) as usize, word(header, heap::MARK) as usize, word(header, heap::NEXT) as usize)
    };
    let mut ranges = Vec::with_capacity(count / 2 + 1);
    if count > 0 {
        // SAFETY: as above.
        let filled = unsafe { std::slice::from_raw_parts(word(header, heap::RANGES) as *const i64, count) };
        ranges.extend(filled.chunks_exact(2).map(|range| (range[0] as usize, range[1] as usize)));
    }
    if next > mark {
        ranges.push((mark, next));
    }
    ranges
}

impl GeneralModule {
    /// The bytes the permanent arena holds so far, once something reserved it.
    pub fn permanent_used(&self) -> Option<i64> {
        // SAFETY: the module exports its permanent arena's header, three words.
        let header: *mut Header = unsafe {
            *self
                .library
                .get::<*mut Header>(b"pumpkin_aot_permanent_arena")
                .ok()?
        };
        // SAFETY: the header's words, 0 before anything reserved the arena.
        let (front, end) = unsafe { (word(header, heap::FRONT), word(header, heap::FRONT_END)) };
        (end != 0).then(|| super::general::PERMANENT_BYTES - (end - front))
    }

    /// The name of the host slot at this address, `None` for one the server made itself.
    pub fn slot_at(&self, at: usize) -> Option<String> {
        let slot = self.runtime?.slots.iter().find(|slot| std::ptr::from_ref(*slot) as usize == at)?;
        Some(format!("{}.{}{}", slot.class, slot.name, slot.descriptor))
    }

    /// The free holes of the permanent arena: how many, their bytes and the largest's.
    pub fn free_holes(&self) -> (usize, usize, usize) {
        let mut found = (0, 0, 0);
        let Ok(header) = self.permanent_header() else { return found };
        // SAFETY: the permanent arena's header, whose bins hold as many words as they count.
        for [words, count, _] in unsafe { std::slice::from_raw_parts(word(header, heap::HOLES) as *const [i64; 3], heap::BINS) } {
            for index in (0..*count as usize).step_by(2) {
                let (from, to) = unsafe { (*(*words as *const i64).add(index), *(*words as *const i64).add(index + 1)) };
                let size = (to - from) as usize;
                found = (found.0 + 1, found.1 + size, found.2.max(size));
            }
        }
        found
    }

    /// The free holes' bytes, by size.
    fn holes_by_size(&self) -> String {
        let Ok(header) = self.permanent_header() else { return String::new() };
        // SAFETY: as in `free_holes`.
        let bins = unsafe { std::slice::from_raw_parts(word(header, heap::HOLES) as *const [i64; 3], heap::BINS) };
        let sizes = bins.iter().enumerate().filter(|(_, [_, count, _])| *count != 0).map(|(bin, [words, count, _])| {
            // SAFETY: as in `free_holes`.
            let ends = unsafe { std::slice::from_raw_parts(*words as *const [i64; 2], *count as usize / 2) };
            format!("{} of {} B {} KiB", ends.len(), 1_u64 << bin, ends.iter().map(|[from, to]| to - from).sum::<i64>() >> 10)
        });
        format!("holes: {}", sizes.collect::<Vec<_>>().join(", "))
    }

    /// What fills the permanent arena, for each quarter GiB: the classes with the most bytes. An
    /// object is what some word of the arena points to and ends where the next one starts, so
    /// what nothing points to counts with the object before it.
    pub fn permanent_histogram(&self) -> Vec<String> {
        const CHUNK: usize = 256 << 20;
        let Some(used) = self.permanent_used() else { return Vec::new() };
        let Ok(header) = self.permanent_header() else { return Vec::new() };
        // SAFETY: the header is `[next, end, ...]` and the words up to `next` were allocated.
        let words = unsafe {
            let base = (word(header, heap::FRONT_END) - super::general::PERMANENT_BYTES) as *const i64;
            std::slice::from_raw_parts(base, used as usize / 8)
        };
        let base = words.as_ptr() as usize;
        let mut starts = vec![0_u64; words.len() / 64 + 1];
        for value in words {
            let at = (*value as usize).wrapping_sub(base);
            if at % 8 == 0 && at / 8 < words.len() {
                starts[at / 512] |= 1 << (at / 8 % 64);
            }
        }
        let mut lines = Vec::new();
        for (index, chunk) in words.chunks(CHUNK / 8).enumerate() {
            let first = index * CHUNK / 8;
            let mut counts: std::collections::HashMap<i64, (usize, usize)> = std::collections::HashMap::new();
            let mut current = None;
            for (at, header) in chunk.iter().enumerate() {
                if starts[(first + at) / 64] >> ((first + at) % 64) & 1 != 0 {
                    // An array's kind is its tag, whatever its length.
                    let kind = if *header >> 32 == 0 { *header } else { *header >> 32 << 32 };
                    counts.entry(kind).or_default().0 += 1;
                    current = Some(kind);
                }
                if let Some(kind) = current {
                    counts.entry(kind).or_default().1 += 8;
                }
            }
            let mut counts: Vec<_> = counts.into_iter().collect();
            counts.sort_by_key(|(_, (_, bytes))| std::cmp::Reverse(*bytes));
            for (kind, (objects, bytes)) in counts.into_iter().take(12) {
                let name = self.class_of((&raw const kind) as i64).map_or("?", |(name, _)| name);
                lines.push(format!("{index}: {} KiB, {objects} of {kind:#x} {name}", bytes >> 10));
            }
        }
        lines
    }

    /// Runs `calls` in the module's permanent arena, where `<clinit>` builds the statics: what
    /// they make stays for the module's life, so a static map may keep it, as an initializer's
    /// or a command's change to a mod's state does.
    // shortcut: only a full collection frees what it leaves; for initializers and commands,
    // which run rarely.
    #[track_caller]
    pub fn in_permanent_arena<R>(&self, calls: impl FnOnce() -> R) -> Result<R> {
        let place = std::panic::Location::caller();
        let _enter = Enter::new(self.runtime);
        let outer = DEPTH.with(Cell::get) == 0;
        one_thread(|| {
            let before = self.permanent_used();
            let result = self.permanent_arena(calls)?;
            if outer && let Some(grew) = self.permanent_used().map(|used| (used - before.unwrap_or(0)) >> 20).filter(|&grew| grew >= 32)
                && std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some()
            {
                eprintln!("GREW {grew} MiB in {place}");
            }
            if outer {
                self.collect_between(self.permanent_header()?);
            }
            Ok(result)
        })
    }

    /// Runs `calls` as `in_permanent_arena`, then gives the arena back what they made that
    /// nothing older keeps, zeroed for the next run, with what the server built for them: what
    /// stores into objects from before the run and into statics reach stays, and all of it when
    /// the server kept some object it did not name (`retain`). For the calls a server's event or
    /// hook makes often, whose result the server reads as a primitive or its own object: a
    /// returned object of the module's may be gone. `reclaimed` runs before the module's lock
    /// goes, with the server handles the kept objects hold (not when all stayed), so the server
    /// drops what it kept for the others with no other call between. Runs of several threads
    /// that gave way to each other (`yield_to_others`) are given back together by the last.
    pub fn in_reclaimable_arena<R>(
        &self,
        calls: impl FnOnce() -> R,
        reclaimed: impl FnOnce(&HashSet<u64>),
    ) -> Result<R> {
        let _enter = Enter::new(self.runtime);
        let outer = DEPTH.with(Cell::get) == 0;
        one_thread(|| {
            let header = self.permanent_header()?;
            // `PUMPKIN_AOT_KEEP_ALL` keeps every run's objects, to tell a reclaim's effect apart.
            if !TRACKED.with(Cell::get).is_null()
                || in_permanent()
                || std::env::var_os("PUMPKIN_AOT_KEEP_ALL").is_some()
            {
                return self.permanent_arena(calls);
            }
            if outer {
                RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            /// Ends the run, also when it unwinds: then all of it stays. With whether what the
            /// others made stays, the roots they had and whether it is the thread's outer call.
            struct End<'a, F: FnOnce(&HashSet<u64>)>(&'a GeneralModule, *mut Header, (i64, usize), Option<F>, bool);
            impl<F: FnOnce(&HashSet<u64>)> Drop for End<'_, F> {
                fn drop(&mut self) {
                    if std::thread::panicking() {
                        retain();
                    }
                    TRACKED.with(|tracked| tracked.set(std::ptr::null_mut()));
                    let mut runs = self.0.runs.lock().unwrap_or_else(PoisonError::into_inner);
                    runs.open -= 1;
                    if runs.open == 0
                        && let Some((front, since, joined)) = runs.began.take()
                        // SAFETY: the permanent arena's header; this thread holds the module's lock.
                        && let grew = (unsafe { word(self.1, heap::FRONT) } as usize - front) >> 20
                        && grew >= 16
                        && std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some()
                    {
                        eprintln!("RUNS {joined} together in {} ms grew {grew} MiB", since.elapsed().as_millis());
                    }
                    let kept = self.0.end_run(self.1, &mut runs, self.2);
                    let last = runs.open == 0;
                    drop(runs);
                    // A run that gave way to none, or the last of those that did, knows all that
                    // holds what the server made since it started.
                    if let (Some(kept), Some(reclaimed)) = (kept, self.3.take()) {
                        reclaimed(&kept);
                    }
                    if self.4 && !std::thread::panicking() {
                        if last {
                            self.0.collect(self.1, false);
                        } else if self.0.collecting.load(std::sync::atomic::Ordering::Relaxed) {
                            // One under way goes on: what was dead when it began still is.
                            self.0.give_back(self.1);
                        }
                    }
                }
            }
            let mut runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
            let mut others = (0, 0);
            // SAFETY: the permanent arena's header; `SEEN` is the C routine's table, reserved
            // with the arena.
            unsafe {
                let words = header.cast::<i64>();
                if runs.open > 0 {
                    // What the others made is older for this one, which notes its stores there.
                    others = (word(header, heap::ESCAPED), word(header, heap::ROOTS + 1) as usize);
                    runs.ranges.extend(made(header));
                    words.add(heap::RANGES + 1).write_unaligned(0);
                }
                words.add(heap::MARK).write_unaligned(words.read_unaligned());
                words.add(heap::ESCAPED).write_unaligned(0);
                std::ptr::write_bytes(word(header, heap::SEEN) as *mut i64, 0, heap::SEEN_WORDS);
            }
            runs.open += 1;
            // SAFETY: as above.
            let front = unsafe { word(header, heap::FRONT) } as usize;
            runs.began.get_or_insert((front, std::time::Instant::now(), 0)).2 += 1;
            drop(runs);
            YIELDED.with(|yielded| yielded.set(false));
            TRACKED.with(|tracked| tracked.set(header));
            let _end = End(self, header, others, Some(reclaimed), outer);
            self.permanent_arena(calls)
        })
    }

    /// Ends a reclaimable run of `runs`, `others` as they were at its start: gives back what
    /// nothing keeps of what it made, or when it gave way to others, of what all of them made
    /// once it is the last. The server's handles the kept objects hold; `None` when all stays.
    fn end_run(&self, header: *mut Header, runs: &mut Runs, others: (i64, usize)) -> Option<HashSet<u64>> {
        let last = runs.open == 0;
        let words = header.cast::<i64>();
        let mut built = TRACKED_BUILT.with(|built| std::mem::take(&mut *built.borrow_mut()));
        let mut roots = RETAINED.with(|retained| std::mem::take(&mut *retained.borrow_mut()));
        // SAFETY: the permanent arena's header, whose buffers `general_runtime.c` filled with
        // `count` words each; this thread holds the module's lock.
        let (mut ranges, escaped) = unsafe {
            let own = word(header, heap::ESCAPED);
            words.add(heap::ESCAPED).write_unaligned(own | others.0);
            (Vec::from_iter(made(header)), own != 0)
        };
        let mut first = others.1;
        let mut escaped = escaped;
        if YIELDED.with(Cell::get) {
            if !last {
                // Another thread's goes on: it may hold what this one made.
                runs.built.append(&mut built);
                runs.retained.append(&mut roots);
                return None;
            }
            first = 0;
            escaped |= others.0 != 0;
            ranges.append(&mut runs.ranges);
            built.append(&mut runs.built);
            roots.append(&mut runs.retained);
        }
        if !last {
            // The others keep them too, from what they made.
            runs.retained.extend_from_slice(&roots);
        }
        // SAFETY: as above.
        let (next, front, end) = unsafe {
            let count = word(header, heap::ROOTS + 1) as usize;
            if count > first {
                roots.extend_from_slice(&std::slice::from_raw_parts(word(header, heap::ROOTS) as *const i64, count)[first..]);
            }
            if last {
                words.add(heap::ROOTS + 1).write_unaligned(0);
            }
            words.add(heap::RANGES + 1).write_unaligned(0);
            let read = |at| word(header, at) as usize;
            (read(heap::NEXT), read(heap::FRONT), read(heap::FRONT_END))
        };
        // Without a run, no store is noted; the others' objects are older than what comes.
        let unmark = |next: i64| {
            // SAFETY: as above.
            unsafe { words.add(heap::MARK).write_unaligned(if last { 0 } else { next }) };
        };
        ranges.sort_unstable();
        let filled: usize = ranges.iter().map(|(from, to)| to - from).sum();
        let count = |at: usize, by: usize| {
            RECLAIM_STATS[at].fetch_add(by as u64, std::sync::atomic::Ordering::Relaxed);
        };
        let made = heap::Made {
            ranges,
            built: &built,
            arena: (end - super::general::PERMANENT_BYTES as usize, front),
        };
        // Locked for each: `held` reads the server's objects, which lock theirs before these.
        let handle = |at: usize| {
            self.runtime?.wrappers.lock().unwrap_or_else(PoisonError::into_inner).1.get(&!at).copied()
        };
        let kept = if escaped {
            Err((-1, 0))
        } else {
            // SAFETY: the ranges and blocks are the run's and the roots objects of the module's,
            // all live; the lock keeps other threads out.
            unsafe {
                heap::mark(
                    &self.shapes,
                    &made,
                    &roots,
                    &handle,
                    &|handle| HOLDS.get().map_or_else(Vec::new, |held| held(handle)),
                )
            }
        };
        let kept = kept.inspect_err(|(header, from)| {
            if std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some() {
                let class = self.class_of(std::ptr::from_ref(from) as i64).map(|(class, _)| class);
                eprintln!("WHOLE {filled} bytes, {} roots, for {header:#x} from {from:#x} {class:?}", roots.len());
            }
        });
        let Ok(kept) = kept else {
            count(1, 1);
            count(2, filled);
            unmark(next as i64);
            if last {
                // What escaped may point into them: they stay for the module's life.
                for built in built {
                    let _: &mut [u64] = Box::leak(built);
                }
                *runs = Runs::default();
            } else {
                runs.ranges.extend(made.ranges);
                runs.built.append(&mut built);
            }
            return None;
        };
        if !last {
            // SAFETY: as above; the noted stores from `first` on, compacted in place.
            unsafe {
                let noted = word(header, heap::ROOTS) as *mut i64;
                let mut left = first;
                for index in first..word(header, heap::ROOTS + 1) as usize {
                    let root = *noted.add(index);
                    if heap::lasts(root, &made.ranges, &kept.objects) {
                        *noted.add(left) = root;
                        left += 1;
                    }
                }
                words.add(heap::ROOTS + 1).write_unaligned(left as i64);
            }
        }
        // SAFETY: as above; the C routine that keeps a hole, or not when it is too small.
        let hole = unsafe { hole_of(header) };
        // `PUMPKIN_AOT_POISON` spoils what goes and never uses it again, to find who still does.
        let poison = std::env::var_os("PUMPKIN_AOT_POISON").is_some();
        for (from, to) in heap::gaps(&made.ranges, &kept.objects) {
            if poison {
                // SAFETY: as below.
                unsafe { std::ptr::write_bytes(from as *mut u8, 0x5a, to - from) };
                continue;
            }
            // SAFETY: nothing keeps any of the run's objects there.
            unsafe { heap::clear(from, to, heap::LARGE_OF_RUN) };
            if to == next {
                // SAFETY: the end of the block being filled is free again.
                unsafe { words.write_unaligned(from as i64) };
            } else {
                hole(header, from as i64, to as i64);
            }
        }
        // SAFETY: as above.
        unmark(unsafe { words.read_unaligned() });
        count(0, 1);
        count(3, kept.objects.iter().map(|(from, to)| to - from).sum());
        for (index, built) in built.into_iter().enumerate() {
            if !kept.built.contains(&index) {
                continue;
            }
            if last {
                let _: &mut [u64] = Box::leak(built);
            } else {
                runs.built.push(built);
            }
        }
        if last {
            *runs = Runs::default();
        } else {
            runs.ranges.extend(kept.objects);
        }
        Some(kept.handles)
    }

    /// `collect` where the module's code may be in the middle of a call that made none of its
    /// objects in a run, when no run goes on.
    fn collect_between(&self, header: *mut Header) {
        if TRACKED.with(Cell::get).is_null() && self.runs.lock().unwrap_or_else(PoisonError::into_inner).open == 0 {
            self.collect(header, DEPTH.with(Cell::get) > 0);
        }
    }

    /// Whether `collect` has something to do.
    fn to_collect(&self, header: *mut Header) -> bool {
        // SAFETY: the permanent arena's header; this thread holds the module's lock.
        self.collecting.load(std::sync::atomic::Ordering::Relaxed) || unsafe { word(header, heap::TAKEN) } >= collect_after()
    }

    /// Frees all of the permanent arena that nothing reaches any more, once `collect_after` bytes
    /// were taken: what a run kept for an older object that dropped it since, and the
    /// space between, in pieces too small to use. Between calls, or `inside` one at a call to the
    /// server, under the module's lock.
    ///
    /// A copy of the process looks for it while this one goes on: what nothing leads to, nothing
    /// can lead to later. What it finds is given back in parts.
    ///
    /// The server's words are found by looking at all its memory, so whatever it holds stays,
    /// announced (`retain_word`) or not.
    ///
    /// The other threads go on while the system copies, and one may move a word from memory not
    /// yet copied to some that was, without the module's lock: an entity just made, from the stack
    /// to its place. So the server's memory is looked at again, once the copy knows what it did
    /// not reach, and what leads there is one more way in for the copy.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn collect(&self, header: *mut Header, inside: bool) {
        if self.collecting.load(std::sync::atomic::Ordering::Relaxed) {
            return self.give_back(header);
        }
        if !self.to_collect(header) {
            return;
        }
        // SAFETY: the permanent arena's header; this thread holds the module's lock.
        let read = |at| unsafe { word(header, at) } as usize;
        let (base, front) = (read(heap::FRONT_END) - super::general::PERMANENT_BYTES as usize, read(heap::FRONT));
        let started = std::time::Instant::now();
        let traced = std::env::var("PUMPKIN_AOT_TRACE_PATHS").ok();
        heap::trim();
        // SAFETY: the whole arena.
        unsafe { heap::keep_small_pages(base, read(heap::FRONT_END)) };
        // The holes too, which the sweep finds again: the end of one is where the next object
        // starts, which would keep it and all it reaches. Without a sweep, their space is lost.
        // The large ones serve what is made while a copy looks, or the arena would grow with each.
        let (mut kept, mut kept_bytes) = (Vec::<[usize; 2]>::new(), 0);
        // SAFETY: the header's bins, of as many words.
        for (size, bin) in unsafe { std::slice::from_raw_parts_mut(read(heap::HOLES) as *mut [i64; 3], heap::BINS) }.iter_mut().enumerate().rev() {
            if bin[2] != 0 {
                if size >= heap::KEPT_BIN && kept_bytes < heap::KEPT_BYTES {
                    // SAFETY: the bin's holes, of two words each.
                    let holes = unsafe { std::slice::from_raw_parts_mut(bin[0] as *mut [i64; 2], bin[1] as usize / 2) };
                    for hole in holes {
                        // Not up to the next object.
                        hole[1] -= 8;
                        kept.push(hole.map(|at| at as usize));
                        kept_bytes += (hole[1] - hole[0]) as usize;
                    }
                    continue;
                }
                unsafe { std::ptr::write_bytes(bin[0] as *mut i64, 0, bin[2] as usize) };
                bin[1] = 0;
            }
        }
        // The noted stores and ranges name what went: no run goes on, so nothing needs them.
        for (words, count) in [
            (read(heap::SEEN), heap::SEEN_WORDS),
            (read(heap::ROOTS), read(heap::ROOTS + 2)),
            (read(heap::RANGES), read(heap::RANGES + 2)),
        ] {
            if words != 0 {
                // SAFETY: the C routines' buffers, of as many words.
                unsafe { std::ptr::write_bytes(words as *mut i64, 0, count) };
            }
        }
        // What is made from here on comes after all that is looked at, until the holes are back.
        // SAFETY: the header's words; no run goes on, so nothing is noted.
        unsafe {
            let words = header.cast::<i64>();
            for at in [heap::NEXT, 1] {
                words.add(at).write_unaligned(front as i64);
            }
            words.add(heap::TAKEN).write_unaligned(0);
            words.add(heap::FIRST_BIN).write_unaligned(first_bin());
        }
        // The server's objects only the module may still use; restored however this ends.
        let mut weak = heap::Weak::default();
        let mut droppable = Hidden::new(self.runtime, &mut weak);
        let mut weak = Some(weak);
        // From below this frame, which holds the registers.
        let stack = inside.then(|| (&raw const started as usize).saturating_sub(4096));
        kept.sort_unstable();
        let handles = droppable.all.len();
        // A free range is of two words and an object comes after each but the last.
        let bits = Self::dead_words((base, front));
        let room = 3 + handles + bits.max(MOST_FOUND) + (front - base) / 8 + 2 + kept.len() * 2;
        let mut snapshot = None;
        heap::with_registers_stored(|| {
            still(|| {
                snapshot = heap::Snapshot::take(room, |answer, ask| {
                    let Some(mut live) = self.find(header, (base, front), stack, weak.take().unwrap_or_default(), traced.as_deref()) else {
                        return false;
                    };
                    if live.follow_unmet().is_err() {
                        return false;
                    }
                    live.note_dead(&mut answer[3..][..bits]);
                    ask();
                    let found = answer[0] as usize;
                    if live.follow_from(&answer[1..][..found]).is_err() {
                        return false;
                    }
                    droppable.drop_unmet(&live.weak);
                    for (word, handle) in answer[3..].iter_mut().zip(&droppable.gone) {
                        *word = *handle as i64;
                    }
                    let mut count = 0;
                    let bytes = live.sweep(heap::without(&kept, |from, to| {
                        answer[3 + handles + count * 2..][..2].copy_from_slice(&[from as i64, to as i64]);
                        count += 1;
                    }));
                    answer[..3].copy_from_slice(&[count as i64, droppable.gone.len() as i64, bytes as i64]);
                    if std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some() {
                        let own = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
                        eprintln!("COPY {:?}", own.lines().filter(|line| line.starts_with("Private_Dirty") || line.starts_with("Pss:")).collect::<Vec<_>>());
                    }
                    true
                });
            });
        });
        let Some(snapshot) = snapshot else {
            // The next is due once as much is taken again.
            eprintln!("COLLECT: el sistema no copia el proceso; no se libera nada");
            return;
        };
        let now = std::time::Instant::now();
        let paused = started.elapsed();
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Pending { snapshot: snapshot.into(), arena: (base, front), handles, check: None, left: None, last: now, paused, longest: paused });
        self.collecting.store(true, std::sync::atomic::Ordering::Relaxed);
        // While the server starts, the space matters more than the pause.
        while !STARTED.load(std::sync::atomic::Ordering::Relaxed) && self.collecting.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.give_back(header);
        }
    }

    /// Makes a range nothing reaches a hole, without counting it as given back: it was taken
    /// before the count began.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn free(&self, header: *mut Header, [from, to]: [i64; 2]) {
        static POISON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("PUMPKIN_AOT_POISON").is_some());
        if *POISON {
            // SAFETY: nothing reaches it.
            unsafe { std::ptr::write_bytes(from as *mut u8, 0x6b, (to - from) as usize) };
            return;
        }
        // SAFETY: as above; the header's words and routine, under the module's lock.
        unsafe {
            heap::clear(from as usize, to as usize, heap::LARGE_OF_ALL);
            let taken = word(header, heap::TAKEN);
            hole_of(header)(header, from, to);
            header.cast::<i64>().add(heap::TAKEN).write_unaligned(taken);
        }
    }

    /// How many words tell the objects of the arena nothing reached (`Live::note_dead`).
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn dead_words(arena: (usize, usize)) -> usize {
        (arena.1 - arena.0) / 512 + 1
    }

    /// Gives back a part of what the snapshot found, once it answered: each a short while, with
    /// the module's calls between them.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn give_back(&self, header: *mut Header) {
        const BETWEEN: std::time::Duration = std::time::Duration::from_millis(10);
        // Nobody plays while the server starts.
        let part = std::time::Duration::from_millis(if STARTED.load(std::sync::atomic::Ordering::Relaxed) { 2 } else { 1000 });
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(now) = pending.as_mut().filter(|now| now.last.elapsed() >= BETWEEN) else { return };
        let started = std::time::Instant::now();
        let mut bytes = None;
        match now.snapshot.answer() {
            None => {
                match now.check.take_if(|check| check.is_finished()).map(std::thread::JoinHandle::join) {
                    Some(Ok(Ok(found))) if found.len() <= MOST_FOUND => {
                        if !found.is_empty() && std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some() {
                            eprintln!("COLLECT: {} direcciones más, vistas después", found.len());
                        }
                        now.snapshot.tell(0, &[&[found.len() as i64], &found[..]].concat());
                    }
                    Some(found) => {
                        let found = found.map(|found| found.map(|found| found.len()));
                        eprintln!("COLLECT: no se pudo comprobar ({found:?}); no se libera nada");
                        bytes = Some(0);
                    }
                    None if now.check.is_none() && now.snapshot.asked().is_some() => {
                        let (snapshot, arena, dense) = (now.snapshot.clone(), now.arena, header as usize);
                        now.check = std::thread::Builder::new()
                            .name("module-collect".into())
                            .spawn(move || {
                                // SAFETY: only this thread's priority.
                                unsafe { heap::nice(10) };
                                let dead = snapshot.asked().and_then(|asked| asked.get(3..)?.get(..Self::dead_words(arena)));
                                heap::words_to(dead.ok_or(std::io::ErrorKind::UnexpectedEof)?, arena, dense)
                            })
                            .ok();
                        if now.check.is_none() {
                            eprintln!("COLLECT: no hay hilo que lo compruebe; no se libera nada");
                            bytes = Some(0);
                        }
                    }
                    None => {}
                }
            }
            Some(Ok(answer)) if now.left.is_some() || !SEVERAL.load(std::sync::atomic::Ordering::Relaxed) || now.handles == 0 => {
                let mut left = now.left.unwrap_or_else(|| {
                    // What they hold goes with the next collection.
                    let gone: Vec<u64> = answer[3..][..answer[1] as usize].iter().map(|&handle| handle as u64).collect();
                    if let Some(droppable) = DROPPABLE.get().filter(|_| !gone.is_empty()) {
                        (droppable.vacate)(&gone);
                    }
                    answer[0] as usize
                });
                // The lowest ones on top, to be taken first: what stays gathers there, and the
                // pages after it go back to the system.
                while left > 0 && (left % 64 != 0 || started.elapsed() < part) {
                    left -= 1;
                    let at = 3 + now.handles + left * 2;
                    self.free(header, [answer[at], answer[at + 1]]);
                }
                now.left = Some(left);
                if left == 0 {
                    bytes = Some(answer[2] as usize);
                }
            }
            Some(_) => {
                eprintln!("COLLECT: la copia no terminó; no se libera nada");
                bytes = Some(0);
            }
        }
        now.last = std::time::Instant::now();
        now.paused += now.last - started;
        now.longest = now.longest.max(now.last - started);
        if let Some(bytes) = bytes {
            let (paused, longest) = (now.paused, now.longest);
            *pending = None;
            self.collecting.store(false, std::sync::atomic::Ordering::Relaxed);
            drop(pending);
            self.trace_collected(header, bytes, paused, longest);
        }
    }

    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    fn give_back(&self, _header: *mut Header) {}

    /// With `PUMPKIN_AOT_TRACE_ARENA`: how long the calls waited for a collection and what is in
    /// use after it.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn trace_collected(&self, header: *mut Header, bytes: usize, paused: std::time::Duration, longest: std::time::Duration) {
        if std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_none() {
            return;
        }
        // SAFETY: the permanent arena's header; this thread holds the module's lock.
        let read = |at| unsafe { word(header, at) } as usize;
        let (base, front) = (read(heap::FRONT_END) - super::general::PERMANENT_BYTES as usize, read(heap::FRONT));
        eprintln!(
            "COLLECT {} ms ({} at most at once): {} MiB live of {}, {} holes",
            paused.as_millis(),
            longest.as_millis(),
            bytes >> 20,
            (front - base) >> 20,
            self.free_holes().0,
        );
        #[cfg(target_env = "gnu")]
        eprintln!("MALLOC {:?} MiB in use, free and mapped apart", heap::malloc_use());
        eprintln!("ARENA {} MiB in memory of {}; {}", heap::resident(base, front) >> 20, (front - base) >> 20, self.holes_by_size());
    }

    /// What of the arena the process's memory leads to, or `None`, said why, when it cannot be
    /// told. `stack` is where this thread's is in use, inside a call. Takes no lock.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn find(&self, header: *mut Header, (base, front): (usize, usize), stack: Option<usize>, weak: heap::Weak, traced: Option<&str>) -> Option<heap::Live<'_>> {
        let started = std::time::Instant::now();
        // SAFETY: as in `collect`.
        let skip = [(base, unsafe { word(header, heap::FRONT_END) } as usize)];
        // SAFETY: the used part of the arena; the lock keeps other threads out, or there is none.
        let mut live = unsafe { heap::Live::new(&self.shapes, (base, front)) };
        live.weak = weak;
        live.reached.parents = traced.map(|_| std::collections::HashMap::new());
        if let Some(stack) = stack {
            live.look_inside(stack);
        }
        live.find_starts();
        let looked = match heap::process_words(heap::helpers(), &skip, header as usize, |chosen: &mut Vec<_>, start, words| live.choose(chosen, start, words)) {
            Ok((looked, chosen)) => {
                chosen.iter().for_each(|chosen| live.roots(chosen));
                looked
            }
            Err(error) => {
                eprintln!("COLLECT: no se pudo leer la memoria del proceso ({error})");
                return None;
            }
        };
        let rooted = started.elapsed();
        if let Err((to, from)) = live.follow() {
            // SAFETY: both are words of the arena.
            let named = |at: usize| {
                let header = unsafe { *(at as *const i64) };
                format!("{header:#x} {}", self.classes.get(&header).map_or("?", String::as_str))
            };
            eprintln!("COLLECT: un objeto ({}) lleva a uno sin clase ({}); no se libera nada", named(from), named(to));
            if std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some() {
                // Again, noting what led to each: the way from the process's memory to it.
                let mut live = unsafe { heap::Live::new(&self.shapes, (base, front)) };
                live.reached.parents = Some(std::collections::HashMap::new());
                let chosen = heap::process_words(heap::helpers(), &skip, header as usize, |chosen: &mut Vec<_>, start, words| live.choose(chosen, start, words));
                chosen.iter().flat_map(|(_, chosen)| chosen).for_each(|chosen| live.roots(chosen));
                let _ = live.follow();
                let parents = live.reached.parents.unwrap_or_default();
                let mut at = from;
                for _ in 0..40 {
                    if !(base..front).contains(&at) {
                        let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
                        let map = maps.lines().find(|line| {
                            let ends = line.split(' ').next().and_then(|range| range.split_once('-'));
                            ends.and_then(|(from, to)| Some(usize::from_str_radix(from, 16).ok()?..usize::from_str_radix(to, 16).ok()?))
                                .is_some_and(|range| range.contains(&at))
                        });
                        eprintln!("CAMINO raíz {at:#x} en {map:?}");
                        break;
                    }
                    let inside: Vec<String> = (1..7)
                        .map(|word| unsafe { *((at + word * 8) as *const i64) })
                        .map(|word| if (base..front).contains(&(word as usize)) && word % 8 == 0 { named(word as usize) } else { format!("{word:#x}") })
                        .collect();
                    eprintln!("CAMINO {at:#x} {} {inside:?}", named(at));
                    let Some(&parent) = parents.get(&at) else { break };
                    at = parent;
                }
            }
            return None;
        }
        if let Some((traced, parents)) = traced.zip(live.reached.parents.take()) {
            self.trace_paths(traced, &parents);
        }
        if std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some() {
            eprintln!(
                "FOUND in {} ms ({} the roots): {} MiB of the process, {} objects and {} words looked at, inside {}, {} strange",
                started.elapsed().as_millis(),
                rooted.as_millis(),
                looked >> 20,
                live.reached.looked.0,
                live.reached.looked.1,
                stack.is_some(),
                live.strange
            );
            let mut kinds: Vec<_> = live.kinds().into_iter().collect();
            kinds.sort_unstable_by_key(|(_, (_, bytes))| std::cmp::Reverse(*bytes));
            for (kind, (objects, bytes)) in kinds.into_iter().take(10) {
                let array = kind >> 32;
                let class = self.classes.get(&if array > super::general::TYPED_BASE { array - super::general::TYPED_BASE } else { kind });
                eprintln!("LIVE {} MiB, {objects} of {kind:#x} {}", bytes >> 20, class.map_or("?", String::as_str));
            }
        }
        Some(live)
    }

    /// Prints how the objects of each class of `traced` (names split by `|`) are reached: the
    /// commonest ways from one to the process's memory, by class.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn trace_paths(&self, traced: &str, parents: &std::collections::HashMap<usize, usize>) {
        // SAFETY: the keys are marked objects of the arena.
        let header = |at: usize| unsafe { *(at as *const i64) };
        let named = |at: usize| {
            let header = header(at);
            let array = header >> 32;
            let class = if array > super::general::TYPED_BASE { array - super::general::TYPED_BASE } else { header };
            let name = self.classes.get(&class).map_or("?", |name| name.rsplit('/').next().unwrap_or(name));
            if array == 0 { name.to_owned() } else { format!("{name}[]") }
        };
        for class in traced.split('|') {
            let mut ways = std::collections::HashMap::<String, (usize, usize)>::new();
            let mut count = 0;
            for &object in parents.keys().filter(|&&at| self.classes.get(&header(at)).is_some_and(|name| name.contains(class))) {
                count += 1;
                let (mut at, mut way) = (object, Vec::<String>::new());
                while let Some(&parent) = parents.get(&at) {
                    if !parents.contains_key(&parent) {
                        break;
                    }
                    at = parent;
                    let name = named(at);
                    if way.last() != Some(&name) {
                        way.push(name);
                    }
                }
                let root = parents.get(&at).copied().unwrap_or_default();
                let way = ways.entry(way.join(" < ")).or_insert((0, root));
                way.0 += 1;
            }
            eprintln!("PATHS {count} of {class}");
            let mut ways: Vec<_> = ways.into_iter().collect();
            ways.sort_unstable_by_key(|(_, (count, _))| std::cmp::Reverse(*count));
            for (way, (count, root)) in ways.into_iter().take(12) {
                eprintln!("PATHS   {count} raíz {root:#x}: {}", way.chars().take(700).collect::<String>());
            }
        }
    }

    /// Elsewhere nothing goes once it was kept.
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    fn collect(&self, _header: *mut Header, _inside: bool) {}

    /// The permanent arena's header, its block reserved.
    fn permanent_header(&self) -> Result<*mut Header> {
        // SAFETY: the module exports its permanent arena's header, three words.
        let header: *mut Header = unsafe {
            *self
                .library
                .get::<*mut Header>(b"pumpkin_aot_permanent_arena")?
        };
        // SAFETY: the header is the module's; an end of 0 means no `<clinit>` reserved it yet,
        // which it does with the same routine.
        unsafe {
            if word(header, 1) == 0 {
                let reserve: libloading::Symbol<'_, unsafe extern "C" fn(*mut Header, i64)> =
                    self.library.get(b"pumpkin_arena_reserve")?;
                reserve(header, super::general::PERMANENT_BYTES);
            }
        }
        Ok(header)
    }

    fn permanent_arena<R>(&self, calls: impl FnOnce() -> R) -> Result<R> {
        let header = self.permanent_header()?;
        struct Restore(*mut Header, bool, (*const GeneralModule, *mut Header));
        impl Drop for Restore {
            fn drop(&mut self) {
                ARENA.with(|arena| arena.set(self.0));
                PERMANENT.with(|permanent| permanent.set(self.1));
                COLLECTED.with(|collected| collected.set(self.2));
            }
        }
        let _restore = Restore(ARENA.with(Cell::get), PERMANENT.with(Cell::get), COLLECTED.with(|collected| collected.replace((self, header))));
        ARENA.with(|arena| arena.set(header));
        PERMANENT.with(|permanent| permanent.set(true));
        Ok(calls())
    }
}

/// Whether an `Object` the module passed is an array: its header's second half is the element
/// tag, never 0, where an object's class id leaves it 0.
pub fn is_array(word: i64) -> bool {
    // SAFETY: the module passes its objects and arrays, whose header is a word.
    word != 0 && unsafe { *(word as *const i64) } >> 32 != 0
}

/// The arguments of an `Object[]` the module passed, `None` for `null`.
pub fn read_array(word: i64) -> Option<Vec<i64>> {
    if word == 0 {
        return None;
    }
    // SAFETY: the module passes its arrays, with the length first and the elements at 8.
    unsafe {
        let length = *(word as *const i32) as usize;
        Some(std::slice::from_raw_parts((word + 8) as *const i64, length).to_vec())
    }
}

/// The wrapper the module sees for a server handle.
pub fn wrap(handle: u64) -> i64 {
    let Some(runtime) = runtime() else {
        return 0;
    };
    let coded = handle.checked_sub(CODED).and_then(|index| runtime.coded.get(index as usize));
    if let Some(known) = coded.map(|word| word.load(std::sync::atomic::Ordering::Acquire)).filter(|&word| word != 0) {
        return known;
    }
    let mut wrappers = runtime
        .wrappers
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let Wrappers(wrappers, handles) = &mut *wrappers;
    let word = !*wrappers.entry(handle).or_insert_with(|| {
        let made: &'static mut [i64; 3] = Box::leak(Box::new([runtime.foreign_id, handle as i64, 0]));
        let inverted = !(made.as_ptr() as usize);
        handles.insert(inverted, handle);
        inverted
    }) as i64;
    if let Some(coded) = coded {
        coded.store(word, std::sync::atomic::Ordering::Release);
    }
    word
}

/// Leaves in the wrapper of `handle` its object's `hashCode`, which the module then reads there;
/// `None` for a handle that will stand for another object. Only for one that lasts.
pub fn keep_hash(handle: u64, hash: Option<i32>) {
    let word = wrap(handle);
    if word != 0 {
        // SAFETY: a wrapper lives for the process and its third word is only this; the module
        // reads it as one aligned word, under its lock as this call.
        unsafe { ((word + i64::from(super::general::host::KEPT_HASH)) as *mut i64).write(hash.map_or(0, |hash| i64::from(hash as u32) | 1 << 32)) };
    }
}

/// Runs it while no other thread moves the module's words (`Droppable::still`).
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn still(mut calls: impl FnMut()) {
    match DROPPABLE.get() {
        Some(droppable) => (droppable.still)(&mut calls),
        None => calls(),
    }
}

/// The server's `Droppable` objects during a collection: each one's handle and its wrapper's
/// inverted address. Dropping this restores those not in `gone`.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
struct Hidden {
    all: Vec<(u64, usize)>,
    gone: Vec<u64>,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Hidden {
    fn new(runtime: Option<&'static Runtime>, weak: &mut heap::Weak) -> Self {
        let mut all = Vec::new();
        if let Some((runtime, droppable)) = runtime.zip(DROPPABLE.get())
            && !SEVERAL.load(std::sync::atomic::Ordering::Relaxed)
        {
            // Before the wrappers' lock, as elsewhere.
            let hidden = (droppable.hide)();
            let wrappers = runtime.wrappers.lock().unwrap_or_else(PoisonError::into_inner);
            for (handle, words) in hidden {
                // Every handle the server gave out has its wrapper.
                let inverted = wrappers.0.get(&handle).copied().unwrap_or_default();
                weak.insert(inverted, words);
                all.push((handle, inverted));
            }
        }
        Self { all, gone: Vec::new() }
    }

    fn drop_unmet(&mut self, weak: &heap::Weak) {
        self.gone = self.all.iter().filter(|(_, inverted)| weak.unmet(*inverted)).map(|&(handle, _)| handle).collect();
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Drop for Hidden {
    fn drop(&mut self) {
        if let Some(droppable) = DROPPABLE.get().filter(|_| !self.all.is_empty()) {
            (droppable.restore)(&self.gone);
        }
    }
}

/// What the server keeps about one of the module's slots, made by `make` the first time; `None`
/// for a slot made elsewhere.
pub fn slot_note<T: std::any::Any + Send + Sync>(slot: &HostSlot, make: impl FnOnce() -> T) -> Option<&'static T> {
    let runtime = runtime()?;
    let offset = (std::ptr::from_ref(slot) as usize).checked_sub(runtime.slots.as_ptr() as usize)?;
    runtime.notes.get(offset / size_of::<HostSlot>())?.get_or_init(|| Box::new(make())).downcast_ref()
}

/// The handle of a wrapper word, `None` for `null` and for a module object, which an
/// `Object` argument may be.
pub fn handle_of(word: i64) -> Option<u64> {
    let foreign_id = runtime()?.foreign_id;
    // SAFETY: the module passes object pointers, whose first word is the class id; the
    // wrappers `wrap` made have the handle next.
    (word != 0 && unsafe { *(word as *const i64) } == foreign_id)
        .then(|| unsafe { *((word + 8) as *const i64) } as u64)
}

/// The text of a module string word, `None` for `null`.
pub fn read_string(word: i64) -> Option<String> {
    let string_id = runtime().map(|runtime| runtime.string_id);
    // SAFETY: the module passes object pointers, whose first word is the class id; another
    // object than a string is not read as one.
    if word == 0 || string_id.is_some_and(|id| unsafe { *(word as *const i64) } != id) {
        return None;
    }
    // SAFETY: the module passes its strings, whose layout `string` mirrors.
    unsafe {
        let array = *((word + 8) as *const i64);
        let length = *(array as *const i32) as usize;
        let units = std::slice::from_raw_parts((array + 8) as *const u16, length);
        Some(String::from_utf16_lossy(units))
    }
}

/// A string for the module, alive until the call ends.
pub fn string(text: &str) -> i64 {
    let Some(runtime) = runtime() else {
        return 0;
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut words = vec![0_u64; 3 + units.len().div_ceil(4)];
    let base = words.as_mut_ptr();
    words[0] = runtime.string_id as u64;
    // SAFETY: the array starts at word 2 of this allocation, which the box keeps alive.
    words[1] = unsafe { base.add(2) } as u64;
    words[2] = (units.len() as u64) | ((super::general::char_tag() as u64) << 32);
    let bytes = words.as_mut_ptr().cast::<u16>();
    for (index, unit) in units.iter().enumerate() {
        // SAFETY: the units fit in the words after the header.
        unsafe { bytes.add(12 + index).write(*unit) };
    }
    built(words)
}

/// The bridge of the instance's Minecraft names to the host's, which the launcher writes for
/// an instance of an older version (`PUMPKIN_HYBRID_API`).
fn api_bridge() -> Result<Option<crate::remap::ApiBridge>> {
    let Some(path) = std::env::var_os("PUMPKIN_HYBRID_API") else {
        return Ok(None);
    };
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("{}: {error}", std::path::Path::new(&path).display()))?;
    Ok(Some(crate::remap::ApiBridge::from_tsv(&text)?))
}

/// Whether objects of the server class `class` are instances of `of`, by Minecraft's type
/// hierarchy of the instance's version (`PUMPKIN_HYBRID_HIERARCHY`); false without one.
pub fn server_is_a(class: &str, of: &str) -> bool {
    static TABLE: OnceLock<HashMap<String, Vec<String>>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let Some(path) = std::env::var_os("PUMPKIN_HYBRID_HIERARCHY") else {
            return HashMap::new();
        };
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let name = fields.next()?.to_owned();
                Some((name, fields.filter(|field| !field.is_empty()).map(str::to_owned).collect()))
            })
            .collect()
    });
    let mut pending = vec![class.to_owned()];
    let mut seen = std::collections::HashSet::new();
    while let Some(at) = pending.pop() {
        if at == of {
            return true;
        }
        // The table holds the server's classes; an enum's own interfaces are the JDK's.
        if at == "java/lang/Enum" {
            pending.extend(["java/lang/Comparable".to_owned(), "java/io/Serializable".to_owned()]);
        }
        if seen.insert(at.clone())
            && let Some(parents) = table.get(&at)
        {
            pending.extend(parents.iter().cloned());
        }
    }
    false
}

fn parameter_count(descriptor: &str) -> usize {
    let inner = descriptor
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .map_or("", |(parameters, _)| parameters);
    let mut count = 0;
    let mut bytes = inner.bytes();
    while let Some(mut byte) = bytes.next() {
        while byte == b'[' {
            let Some(next) = bytes.next() else { break };
            byte = next;
        }
        if byte == b'L' {
            bytes.by_ref().find(|&b| b == b';');
        }
        count += 1;
    }
    count
}

fn dispatch(slot: i64, receiver: i64, arguments: &[i64], status: i64) -> i64 {
    // In this frame until the answer, for a collection meanwhile: the module may be done with it
    // and the server only gets its handle.
    let receiver = std::hint::black_box(&receiver);
    let answer = runtime().and_then(|runtime| {
        let slot = runtime.slots.get(slot as usize)?;
        (runtime.dispatch)(slot, handle_of(*receiver), arguments)
    });
    std::hint::black_box(receiver);
    answer.unwrap_or_else(|| {
        if std::env::var_os("PUMPKIN_AOT_TRACE").is_some()
            && let Some(slot) = runtime().and_then(|runtime| runtime.slots.get(slot as usize))
        {
            eprintln!("HOSTREFUSED {}.{}{}", slot.class, slot.name, slot.descriptor);
        }
        // Diagnosis only: `null` or zero for what the server does not serve, to list the next gaps.
        static LENIENT: OnceLock<bool> = OnceLock::new();
        if *LENIENT.get_or_init(|| std::env::var_os("PUMPKIN_AOT_LENIENT").is_some()) {
            return 0;
        }
        // SAFETY: the module passes its status word, which it checks after the call.
        unsafe { (status as *mut i32).write(UNSUPPORTED) };
        0
    })
}

macro_rules! trampoline {
    ($name:ident, $($argument:ident),*) => {
        extern "C" fn $name(
            slot: i64,
            receiver: i64,
            $($argument: i64,)*
            status: i64,
            _: i64,
        ) -> i64 {
            dispatch(slot, receiver, &[$($argument),*], status)
        }
    };
}

extern "C" fn host_0(slot: i64, receiver: i64, status: i64, _: i64) -> i64 {
    dispatch(slot, receiver, &[], status)
}
trampoline!(host_1, a);
trampoline!(host_2, a, b);
trampoline!(host_3, a, b, c);
trampoline!(host_4, a, b, c, d);
trampoline!(host_5, a, b, c, d, e);
trampoline!(host_6, a, b, c, d, e, f);
trampoline!(host_7, a, b, c, d, e, f, g);
trampoline!(host_8, a, b, c, d, e, f, g, h);

fn trampoline(arguments: usize) -> Option<usize> {
    Some(match arguments {
        0 => host_0 as *const () as usize,
        1 => host_1 as *const () as usize,
        2 => host_2 as *const () as usize,
        3 => host_3 as *const () as usize,
        4 => host_4 as *const () as usize,
        5 => host_5 as *const () as usize,
        6 => host_6 as *const () as usize,
        7 => host_7 as *const () as usize,
        8 => host_8 as *const () as usize,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What this thread makes outside the module's calls does not last because another one
    /// initializes a class meanwhile.
    /// A tick that calls all the time leaves no quiet moment; the terrain has its turns anyway.
    #[test]
    fn a_low_priority_call_has_its_turn_among_many() {
        turns_among(2, std::time::Duration::from_micros(500));
        // One long call after another: nobody waits and the last one ended a while ago.
        turns_among(1, std::time::Duration::from_millis(8));
    }

    fn turns_among(threads: usize, lasts: std::time::Duration) {
        use std::sync::atomic::{AtomicBool, Ordering};
        let done = AtomicBool::new(false);
        // The lock alone: `one_thread` also writes in the module, here one of another test's that
        // may be unloaded by now.
        let call = |lasts: std::time::Duration| {
            acquire_lock();
            std::thread::sleep(lasts);
            HELD.with(|held| drop(held.borrow_mut().take()));
            if !LOW.with(Cell::get) {
                HIGH_LAST.store(since_epoch().as_micros() as u64, Ordering::Release);
            }
        };
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        call(lasts);
                    }
                });
            }
            let low = scope.spawn(|| {
                low_priority(|| (0..10).for_each(|_| call(std::time::Duration::ZERO)));
            });
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !low.is_finished() && std::time::Instant::now() < limit {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let finished = low.is_finished();
            // The others end first, so the test does too when it fails.
            done.store(true, Ordering::Relaxed);
            assert!(finished, "the low-priority calls never had the module among {threads} of {lasts:?}");
        });
    }

    #[test]
    fn another_threads_initializer_is_not_this_ones() {
        let going_on = 1_i64;
        let count = (&raw const going_on) as usize;
        assert!(!initializes_here(count));
        // As inside a call, without `one_thread`: another test may have unloaded its module.
        DEPTH.with(|depth| depth.set(1));
        assert!(initializes_here(count));
        assert!(!initializes_here(0));
        DEPTH.with(|depth| depth.set(0));
    }
}
