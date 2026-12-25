//! With `PUMPKIN_AOT_PROFILE=<file>`, samples the compiled module: every 10 ms of the process's
//! CPU time the running thread's return addresses inside the module go to the file, a line each,
//! innermost first, as offsets into `module.so`; one outside it starts with `>` and the offset into
//! the server's executable, then the module's frames that called it. Diagnostics only.
use std::io::Write as _;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

const DEPTH: usize = 48;
const SLOTS: usize = 1024;
/// Marks an address of the server's executable, or of no known file when alone.
const SERVER: u64 = 1 << 62;
/// The module's code, once loaded, its file's base address and the server's executable.
static CODE: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
static SAMPLES: [[AtomicU64; DEPTH]; SLOTS] = [const { [const { AtomicU64::new(0) }; DEPTH] }; SLOTS];
static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Copies the memory at `from` to `words`, up to what is not mapped: how many it copied.
fn copy(from: u64, words: &mut [u64]) -> usize {
    let local = libc::iovec { iov_base: words.as_mut_ptr().cast(), iov_len: size_of_val(words) };
    let remote = libc::iovec { iov_base: from as *mut libc::c_void, iov_len: size_of_val(words) };
    // SAFETY: a system call that copies what is mapped of this process and stops where it is not.
    let read = unsafe { libc::process_vm_readv(libc::getpid(), &raw const local, 1, &raw const remote, 1, 0) };
    read.max(0) as usize / 8
}

/// The nearest module frame on the stack from `from`: `[its frame, its return address]`.
fn caller(from: u64, start: u64, end: u64) -> Option<[u64; 2]> {
    let mut words = [0_u64; 2048];
    let read = copy(from, &mut words);
    words[..read].windows(2).find(|pair| (start..end).contains(&pair[1]) && pair[0] > from && pair[0] < from + (64 << 20) && pair[0] % 8 == 0).map(|pair| [pair[0], pair[1]])
}

extern "C" fn sample(_: libc::c_int, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
    let [start, end, base, server, server_end] = [0, 1, 2, 3, 4].map(|at| CODE[at].load(Relaxed));
    // SAFETY: the kernel gives a `SA_SIGINFO` handler the thread's registers.
    let registers = unsafe { &(*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs };
    let mut at = registers[libc::REG_RIP as usize] as u64;
    let mut frame = registers[libc::REG_RBP as usize] as u64;
    let stack = registers[libc::REG_RSP as usize] as u64;
    let slot = &SAMPLES[NEXT.fetch_add(1, Relaxed) % SLOTS];
    let mut depth = 0;
    if !(start..end).contains(&at) {
        slot[0].store(if (server..server_end).contains(&at) { SERVER | (at - server) } else { SERVER }, Relaxed);
        slot[1].store(0, Relaxed);
        let Some([above, called]) = caller(stack, start, end) else { return };
        (frame, at, depth) = (above, called, 1);
    }
    while depth < DEPTH && (start..end).contains(&at) {
        slot[depth].store(at - base, Relaxed);
        depth += 1;
        // A module function keeps its caller's frame at `rbp`, above the stack's top.
        if frame < stack || frame > stack + (64 << 20) || frame % 8 != 0 {
            break;
        }
        // `[caller's frame, return address]`; `caller` may have taken an old word for a frame.
        let mut above = [0; 2];
        if copy(frame, &mut above) < 2 || above[0] <= frame {
            break;
        }
        [frame, at] = above;
    }
    if depth < DEPTH {
        slot[depth].store(0, Relaxed);
    }
}

/// Starts sampling into the file the environment names, if any.
pub fn start() {
    let Some(path) = std::env::var_os("PUMPKIN_AOT_PROFILE") else { return };
    let Ok(mut file) = std::fs::File::create(path) else { return };
    std::thread::spawn(move || {
        let mut written = 0;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if CODE[0].load(Relaxed) == 0 {
                let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
                let module: Vec<&str> = maps.lines().filter(|line| line.ends_with("/module.so")).collect();
                let range = |line: &str| {
                    let (start, end) = line.split_once(' ')?.0.split_once('-')?;
                    Some((u64::from_str_radix(start, 16).ok()?, u64::from_str_radix(end, 16).ok()?))
                };
                let (Some((base, _)), Some((start, end))) = (
                    module.first().and_then(|line| range(line)),
                    module.iter().find(|line| line.contains(" r-xp ")).and_then(|line| range(line)),
                ) else {
                    continue;
                };
                let server = std::env::current_exe().unwrap_or_default();
                let server: Vec<_> = maps.lines().filter(|line| line.ends_with(&*server.to_string_lossy())).filter_map(range).collect();
                if let (Some((from, _)), Some((_, to))) = (server.first(), server.last()) {
                    CODE[3].store(*from, Relaxed);
                    CODE[4].store(*to, Relaxed);
                }
                CODE[2].store(base, Relaxed);
                CODE[1].store(end, Relaxed);
                CODE[0].store(start, Relaxed);
                // SAFETY: installs a handler that only reads its thread's stack and stores atomics,
                // and the timer that raises it.
                unsafe {
                    let mut action: libc::sigaction = std::mem::zeroed();
                    action.sa_sigaction = sample as *const () as usize;
                    action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
                    libc::sigaction(libc::SIGPROF, &raw const action, std::ptr::null_mut());
                    let every = libc::timeval { tv_sec: 0, tv_usec: 10_000 };
                    let timer = libc::itimerval { it_interval: every, it_value: every };
                    libc::setitimer(libc::ITIMER_PROF, &raw const timer, std::ptr::null_mut());
                }
            }
            let next = NEXT.load(Relaxed);
            let mut lines = format!("T {written}\n");
            for at in written.max(next.saturating_sub(SLOTS))..next {
                for address in &SAMPLES[at % SLOTS] {
                    match address.load(Relaxed) {
                        0 => break,
                        address if address & SERVER != 0 => lines += &format!(">{:x} ", address & !SERVER),
                        address => lines += &format!("{address:x} "),
                    }
                }
                lines.push('\n');
            }
            written = next;
            let _ = file.write_all(lines.as_bytes());
        }
    });
}
