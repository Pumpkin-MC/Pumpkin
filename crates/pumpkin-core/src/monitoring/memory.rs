use crossbeam::queue::ArrayQueue;
use metrics::{
    Counter, Gauge, Histogram, counter, describe_counter, describe_gauge, describe_histogram,
    gauge, histogram,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::{
        OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

const SHARD_COUNT: usize = 128;
const SAMPLE_PERIOD: usize = 1024;
const SAMPLE_CAPACITY: usize = 8192;
static NEXT_SHARD: AtomicUsize = AtomicUsize::new(0);
static SHARDS: [AllocatorShard; SHARD_COUNT] = [const { AllocatorShard::new() }; SHARD_COUNT];
static ALLOCATION_SAMPLES: OnceLock<ArrayQueue<Duration>> = OnceLock::new();
static ALLOCATOR_USED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    static ALLOCATOR_THREAD: Cell<(usize, usize)> = const { Cell::new((usize::MAX, 0)) };
}

#[repr(align(64))]
struct AllocatorShard {
    allocations: AtomicU64,
    deallocations: AtomicU64,
    allocated: AtomicU64,
    released: AtomicU64,
}

impl AllocatorShard {
    const fn new() -> Self {
        Self {
            allocations: AtomicU64::new(0),
            deallocations: AtomicU64::new(0),
            allocated: AtomicU64::new(0),
            released: AtomicU64::new(0),
        }
    }
}

fn allocator_thread(allocating: bool) -> (&'static AllocatorShard, Option<Instant>) {
    ALLOCATOR_THREAD
        .try_with(|thread| {
            let (mut shard, sequence) = thread.get();
            if shard == usize::MAX {
                shard = NEXT_SHARD.fetch_add(1, Relaxed) % SHARD_COUNT;
            }
            let next = sequence.wrapping_add(usize::from(allocating));
            thread.set((shard, next));
            let started = (allocating
                && next.is_multiple_of(SAMPLE_PERIOD)
                && ALLOCATION_SAMPLES.get().is_some())
            .then(Instant::now);
            (&SHARDS[shard], started)
        })
        .unwrap_or((&SHARDS[0], None))
}

fn record_allocation(shard: &AllocatorShard, size: usize, started: Option<Instant>) {
    if !ALLOCATOR_USED.load(Relaxed) {
        ALLOCATOR_USED.store(true, Relaxed);
    }
    shard.allocated.fetch_add(size as u64, Relaxed);
    shard.allocations.fetch_add(1, Relaxed);
    if let Some(started) = started
        && let Some(queue) = ALLOCATION_SAMPLES.get()
    {
        let _ = queue.push(started.elapsed());
    }
}

fn record_deallocation(shard: &AllocatorShard, size: usize) {
    shard.released.fetch_add(size as u64, Relaxed);
    shard.deallocations.fetch_add(1, Relaxed);
}

static WASM_LINEAR_MEMORY: AtomicU64 = AtomicU64::new(0);

/// Tracks approved linear-memory growth for one live Wasm store.
#[derive(Default)]
pub struct WasmLinearMemory(u64);

impl WasmLinearMemory {
    /// Adds approved linear-memory bytes to this store's estimate.
    pub fn grow(&mut self, bytes: usize) {
        let added = (bytes as u64).min(u64::MAX - self.0);
        self.0 += added;
        WASM_LINEAR_MEMORY.fetch_add(added, Relaxed);
    }
}

impl Drop for WasmLinearMemory {
    fn drop(&mut self) {
        WASM_LINEAR_MEMORY.fetch_sub(self.0, Relaxed);
    }
}

/// Counts successful Rust allocations made through the process system allocator.
pub struct MonitoringAllocator;

// SAFETY: The system allocator receives each original pointer and layout unchanged.
unsafe impl GlobalAlloc for MonitoringAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let (shard, started) = allocator_thread(true);
        // SAFETY: The caller upholds the GlobalAlloc contract for this layout.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_allocation(shard, layout.size(), started);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let (shard, started) = allocator_thread(true);
        // SAFETY: The caller upholds the GlobalAlloc contract for this layout.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_allocation(shard, layout.size(), started);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let (shard, _) = allocator_thread(false);
        record_deallocation(shard, layout.size());
        // SAFETY: The pointer and layout come from this same system allocator.
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let (shard, started) = allocator_thread(true);
        // SAFETY: The caller supplies a live allocation and a valid replacement size.
        let replacement = unsafe { System.realloc(ptr, layout, new_size) };
        if !replacement.is_null() {
            record_allocation(shard, new_size, started);
            record_deallocation(shard, layout.size());
        }
        replacement
    }
}

pub(super) struct MemoryMetrics {
    peak_rss: Gauge,
    sampled_peak_rss: u64,
    available: Gauge,
    virtual_memory: Gauge,
    allocations: Counter,
    deallocations: Counter,
    allocated: Counter,
    allocation_duration: Histogram,
    heap: Gauge,
    wasm: Gauge,
    #[cfg(target_os = "linux")]
    linux: linux::MemoryMetrics,
}

impl MemoryMetrics {
    pub(super) fn register() -> Self {
        describe_gauge!(
            "pumpkin_process_peak_resident_memory_bytes",
            "Peak process RSS since startup where reported by the OS, otherwise the peak sampled RSS."
        );
        describe_gauge!(
            "pumpkin_system_available_memory_bytes",
            "Host memory currently available to applications."
        );
        describe_gauge!(
            "pumpkin_process_virtual_memory_bytes",
            "Process virtual address space size."
        );
        describe_gauge!(
            "pumpkin_subsystem_memory_bytes",
            "Measured memory by subsystem. Series can overlap."
        );
        describe_counter!(
            "pumpkin_allocator_allocations_total",
            "Successful allocation calls through the Rust global allocator, including reallocations."
        );
        describe_counter!(
            "pumpkin_allocator_deallocations_total",
            "Rust global allocator releases, including old allocations replaced by reallocations."
        );
        describe_counter!(
            "pumpkin_allocator_allocated_bytes_total",
            "Bytes requested by successful Rust global allocator calls."
        );
        describe_histogram!(
            "pumpkin_allocator_allocation_duration_seconds",
            "Sampled duration of successful Rust global allocator calls."
        );
        ALLOCATION_SAMPLES.get_or_init(|| ArrayQueue::new(SAMPLE_CAPACITY));
        Self {
            peak_rss: gauge!("pumpkin_process_peak_resident_memory_bytes"),
            sampled_peak_rss: 0,
            available: gauge!("pumpkin_system_available_memory_bytes"),
            virtual_memory: gauge!("pumpkin_process_virtual_memory_bytes"),
            allocations: counter!("pumpkin_allocator_allocations_total"),
            deallocations: counter!("pumpkin_allocator_deallocations_total"),
            allocated: counter!("pumpkin_allocator_allocated_bytes_total"),
            allocation_duration: histogram!("pumpkin_allocator_allocation_duration_seconds"),
            heap: gauge!("pumpkin_subsystem_memory_bytes", "subsystem" => "rust_heap"),
            wasm: gauge!("pumpkin_subsystem_memory_bytes", "subsystem" => "wasm_linear_memory"),
            #[cfg(target_os = "linux")]
            linux: linux::MemoryMetrics::register(),
        }
    }

    pub(super) fn sample(&mut self, system: &mut sysinfo::System, pid: sysinfo::Pid) {
        self.wasm.set(WASM_LINEAR_MEMORY.load(Relaxed) as f64);
        system.refresh_memory();
        self.available.set(system.available_memory() as f64);
        if let Some(process) = system.process(pid) {
            self.virtual_memory.set(process.virtual_memory() as f64);
            self.sampled_peak_rss = self.sampled_peak_rss.max(process.memory());
            #[cfg(target_os = "linux")]
            if let Some(high_water) = self.linux.sample() {
                self.sampled_peak_rss = self.sampled_peak_rss.max(high_water);
            }
            self.peak_rss.set(self.sampled_peak_rss as f64);
        }

        if ALLOCATOR_USED.load(Relaxed) {
            let mut allocations = 0u64;
            let mut deallocations = 0u64;
            let mut allocated = 0u64;
            let mut released = 0u64;
            for shard in &SHARDS {
                allocations = allocations.saturating_add(shard.allocations.load(Relaxed));
                deallocations = deallocations.saturating_add(shard.deallocations.load(Relaxed));
                allocated = allocated.saturating_add(shard.allocated.load(Relaxed));
                released = released.saturating_add(shard.released.load(Relaxed));
            }
            self.allocations.absolute(allocations);
            self.deallocations.absolute(deallocations);
            self.allocated.absolute(allocated);
            self.heap.set(allocated.saturating_sub(released) as f64);
        }
        if let Some(queue) = ALLOCATION_SAMPLES.get() {
            for _ in 0..queue.len() {
                if let Some(elapsed) = queue.pop() {
                    self.allocation_duration.record(elapsed);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use metrics::{Counter, Gauge, counter, describe_counter, describe_gauge, gauge};
    use std::{fs, path::PathBuf, sync::OnceLock};

    pub(super) struct MemoryMetrics {
        pss: Option<Gauge>,
        swap: Option<Gauge>,
        minor: Counter,
        major: Counter,
        cgroup: Option<Gauge>,
        cgroup_path: OnceLock<Option<PathBuf>>,
        #[cfg(target_env = "gnu")]
        fragmentation: Option<Gauge>,
    }

    impl MemoryMetrics {
        pub(super) fn register() -> Self {
            describe_gauge!(
                "pumpkin_process_proportional_memory_bytes",
                "Process proportional set size, including its share of resident shared pages."
            );
            describe_gauge!(
                "pumpkin_process_swap_bytes",
                "Process memory currently swapped out."
            );
            describe_counter!(
                "pumpkin_process_minor_page_faults_total",
                "Process page faults resolved without disk I/O."
            );
            describe_counter!(
                "pumpkin_process_major_page_faults_total",
                "Process page faults requiring disk I/O."
            );
            describe_gauge!(
                "pumpkin_cgroup_memory_utilization_ratio",
                "Process cgroup v2 memory.current divided by memory.max."
            );
            #[cfg(target_env = "gnu")]
            describe_gauge!(
                "pumpkin_allocator_free_arena_ratio",
                "Free fraction of glibc malloc arenas, including reusable free space."
            );
            Self {
                pss: None,
                swap: None,
                minor: counter!("pumpkin_process_minor_page_faults_total"),
                major: counter!("pumpkin_process_major_page_faults_total"),
                cgroup: None,
                cgroup_path: OnceLock::new(),
                #[cfg(target_env = "gnu")]
                fragmentation: None,
            }
        }

        pub(super) fn sample(&mut self) -> Option<u64> {
            if let Ok(smaps) = fs::read_to_string("/proc/self/smaps_rollup")
                && let Some(pss) = read_kib(&smaps, "Pss:")
            {
                self.pss
                    .get_or_insert_with(|| gauge!("pumpkin_process_proportional_memory_bytes"))
                    .set(pss as f64);
            }
            let status = fs::read_to_string("/proc/self/status").ok();
            if let Some(swap) = status
                .as_deref()
                .and_then(|value| read_kib(value, "VmSwap:"))
            {
                self.swap
                    .get_or_insert_with(|| gauge!("pumpkin_process_swap_bytes"))
                    .set(swap as f64);
            }
            if let Ok(stat) = fs::read_to_string("/proc/self/stat")
                && let Some((_, fields)) = stat.rsplit_once(") ")
            {
                // The iterator begins at field 3 (state). Fields 10 and 12 are minflt and majflt.
                let mut fields = fields.split_ascii_whitespace();
                if let Some(minor) = fields.nth(7).and_then(|value| value.parse::<u64>().ok()) {
                    self.minor.absolute(minor);
                }
                if let Some(major) = fields.nth(1).and_then(|value| value.parse::<u64>().ok()) {
                    self.major.absolute(major);
                }
            }
            let cgroup_path = self.cgroup_path.get_or_init(|| {
                let groups = fs::read_to_string("/proc/self/cgroup").ok()?;
                let group = groups.lines().find_map(|line| line.strip_prefix("0::/"))?;
                Some(PathBuf::from("/sys/fs/cgroup").join(group))
            });
            if let Some(path) = cgroup_path {
                let read_cgroup = |file| {
                    fs::read_to_string(path.join(file))
                        .ok()?
                        .trim()
                        .parse::<u64>()
                        .ok()
                };
                if let (Some(usage), Some(limit)) =
                    (read_cgroup("memory.current"), read_cgroup("memory.max"))
                    && limit != 0
                {
                    self.cgroup
                        .get_or_insert_with(|| gauge!("pumpkin_cgroup_memory_utilization_ratio"))
                        .set(usage as f64 / limit as f64);
                }
            }
            #[cfg(target_env = "gnu")]
            if let Some(ratio) = arena_free_ratio() {
                self.fragmentation
                    .get_or_insert_with(|| gauge!("pumpkin_allocator_free_arena_ratio"))
                    .set(ratio);
            }
            status
                .as_deref()
                .and_then(|value| read_kib(value, "VmHWM:"))
        }
    }

    fn read_kib(text: &str, key: &str) -> Option<u64> {
        let kib: u64 = text
            .lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_ascii_whitespace()
            .next()?
            .parse()
            .ok()?;
        Some(kib.saturating_mul(1024))
    }

    #[cfg(target_env = "gnu")]
    fn arena_free_ratio() -> Option<f64> {
        use std::sync::OnceLock;
        type Mallinfo2 = unsafe extern "C" fn() -> libc::mallinfo2;
        static SYMBOL: OnceLock<Option<Mallinfo2>> = OnceLock::new();
        let mallinfo = SYMBOL
            .get_or_init(|| {
                // SAFETY: dlsym searches the process for the glibc function with this exact ABI.
                let ptr = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"mallinfo2".as_ptr()) };
                if ptr.is_null() {
                    None
                } else {
                    // SAFETY: glibc exports mallinfo2 as a no-argument function returning mallinfo2.
                    Some(unsafe { std::mem::transmute::<*mut libc::c_void, Mallinfo2>(ptr) })
                }
            })
            .as_ref()?;
        // SAFETY: The glibc function accepts no input and can be called from the sampler.
        let stats = unsafe { mallinfo() };
        (stats.arena != 0).then(|| stats.fordblks as f64 / stats.arena as f64)
    }
}
