//! What a run in the module's permanent arena left: at its end the objects something older or
//! the server keeps are found from the stores the run made into older objects and statics
//! (`stored` in `general_runtime.c`), and the rest of what it filled is given back. Objects
//! never move, so every word that may be a pointer is taken as one.

use super::general::Shape;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};

/// The words of the permanent arena's header, as `general_runtime.c` names them.
pub(super) const NEXT: usize = 0;
pub(super) const MARK: usize = 4;
pub(super) const ESCAPED: usize = 5;
pub(super) const ROOTS: usize = 7;
pub(super) const RANGES: usize = 10;
pub(super) const HOLES: usize = 13;
pub(super) const HOLE: usize = 14;
pub(super) const BINS: usize = 40;
pub(super) const FRONT: usize = 15;
pub(super) const FRONT_END: usize = 16;
pub(super) const SEEN: usize = 17;
pub(super) const TAKEN: usize = 18;
pub(super) const FIRST_BIN: usize = 19;
pub(super) const SEEN_WORDS: usize = 1024;

/// Zeroes free space of the arena; the whole pages of one of `large` bytes go back to the
/// system, which gives zeroed ones when they are used again.
///
/// # Safety
/// `from..to` must be the arena's, an anonymous private mapping (`calloc` of 4 GiB), and free.
pub(super) unsafe fn clear(from: usize, to: usize, large: usize) {
    let zero = |from: usize, to: usize| {
        // SAFETY: the caller's range.
        unsafe { std::ptr::write_bytes(from as *mut u8, 0, to - from) };
    };
    #[cfg(target_os = "linux")]
    if to - from >= large.max(2 * PAGE) {
        unsafe extern "C" {
            fn madvise(at: *mut std::ffi::c_void, bytes: usize, advice: std::ffi::c_int) -> std::ffi::c_int;
        }
        const DONTNEED: std::ffi::c_int = 4;
        let (first, last) = (from.next_multiple_of(PAGE), to / PAGE * PAGE);
        // SAFETY: whole pages of the caller's range.
        if unsafe { madvise(first as *mut std::ffi::c_void, last - first, DONTNEED) } == 0 {
            zero(from, first);
            zero(last, to);
            return;
        }
    }
    zero(from, to);
}

/// Gives the system back what the process freed and its allocator keeps: hundreds of megabytes
/// after a server's start, which a collection would read too.
pub fn trim() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: may be called at any time, on any thread; nothing for another allocator.
        unsafe { malloc_trim(0) };
    }
}

/// MiB the system's allocator has in use, free in its own hands, and mapped apart; for traces.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(super) fn malloc_use() -> [usize; 3] {
    #[repr(C)]
    struct Use([usize; 10]);
    unsafe extern "C" {
        fn mallinfo2() -> Use;
    }
    // SAFETY: the system's `struct mallinfo2`, ten `size_t`.
    let Use(info) = unsafe { mallinfo2() };
    [info[7], info[8], info[4]].map(|bytes| bytes >> 20)
}

/// The smallest free space whose pages go back to the system: at a run's end, which comes
/// often, and at a full collection.
pub(super) const LARGE_OF_RUN: usize = 1 << 20;
pub(super) const LARGE_OF_ALL: usize = 2 << 12;

/// The holes that stay in use while a copy of the process looks for more: the largest, of a page
/// at least, up to these bytes. The rest may join the free space found around them.
pub(super) const KEPT_BIN: usize = 12;
pub(super) const KEPT_BYTES: usize = 32 << 20;

/// Gives `free` each free space without the parts that are in `kept`, in order as they are.
pub(super) fn without(kept: &[[usize; 2]], mut free: impl FnMut(usize, usize)) -> impl FnMut(usize, usize) {
    let mut kept = kept.iter().copied().peekable();
    move |mut from, to| {
        while let Some([first, last]) = kept.next_if(|&[first, _]| first < to) {
            if first > from {
                free(from, first);
            }
            from = last;
        }
        if to > from {
            free(from, to);
        }
    }
}

/// Keeps the system from filling the arena's free pages again to make large ones of them.
///
/// # Safety
/// `from..to` must be the arena's.
pub(super) unsafe fn keep_small_pages(from: usize, to: usize) {
    #[cfg(target_os = "linux")]
    {
        unsafe extern "C" {
            fn madvise(at: *mut std::ffi::c_void, bytes: usize, advice: std::ffi::c_int) -> std::ffi::c_int;
        }
        const NOHUGEPAGE: std::ffi::c_int = 15;
        let (first, last) = (from.next_multiple_of(PAGE), to / PAGE * PAGE);
        // SAFETY: whole pages of the caller's range; a hint, which a system without them refuses.
        unsafe { madvise(first as *mut std::ffi::c_void, last - first, NOHUGEPAGE) };
    }
}

/// Fewer heaps for the threads to share: each keeps what its threads free, by default up to
/// eight for each processor, and a collection reads them all.
pub fn few_heaps() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn mallopt(which: std::ffi::c_int, value: std::ffi::c_int) -> std::ffi::c_int;
        }
        const ARENA_MAX: std::ffi::c_int = -8;
        // SAFETY: may be called at any time; nothing for another allocator.
        unsafe { mallopt(ARENA_MAX, 4) };
    }
}

/// The bytes of `from..to` that are in memory.
#[cfg(target_os = "linux")]
pub(super) fn resident(from: usize, to: usize) -> usize {
    use std::os::unix::fs::FileExt;
    let mut present = vec![0_u8; (to - from) / PAGE * 8];
    let read = std::fs::File::open("/proc/self/pagemap").and_then(|file| file.read_exact_at(&mut present, (from / PAGE * 8) as u64));
    if read.is_err() { 0 } else { present.chunks_exact(8).filter(|page| page[7] >> 7 != 0).count() * PAGE }
}

#[cfg(target_os = "linux")]
const PAGE: usize = 4096;

/// By class id, an object's bytes (0 for no class) and its shape.
#[derive(Default)]
pub(super) struct Shapes(pub Vec<(u32, Shape)>);

impl Shapes {
    /// The bytes of the object or array with this header and whether it holds references;
    /// `None` when no class has it.
    fn extent(&self, header: i64) -> Option<(usize, bool)> {
        let (low, tag) = (header as u32, (header >> 32) as i32);
        if tag == 0 {
            let bytes = self.0.get(low as usize)?.0 as usize;
            return (bytes != 0).then_some((bytes, true));
        }
        let (element, references) = super::general::array_element(tag)?;
        Some((8 + low as usize * element, references))
    }

    /// Whether an array's header names a class there is, if it names one: an old address may be
    /// in the middle of a text now, whose letters would make an array of millions.
    fn names_a_class(&self, header: i64) -> bool {
        (header >> 32).checked_sub(super::general::TYPED_BASE).is_none_or(|class| class < self.0.len() as i64)
    }

    /// Whether what `outer` is made of goes on in `inner`, by their headers.
    fn goes_on(&self, outer: i64, inner: i64) -> bool {
        let shape = |header| {
            usize::try_from(header).ok().and_then(|id| self.0.get(id)).map_or(Shape::Plain, |&(_, shape)| shape)
        };
        match shape(inner) {
            Shape::Node => outer >> 32 != 0 || shape(outer) != Shape::Plain,
            Shape::Collection => shape(outer) == Shape::Collection,
            Shape::Plain => inner >> 32 != 0 && shape(outer) == Shape::Collection,
        }
    }
}

/// What a run made: the ranges of the arena it filled and the blocks the server built for it.
pub(super) struct Made<'a> {
    pub ranges: Vec<(usize, usize)>,
    pub built: &'a [Box<[u64]>],
    /// Where the arena starts and how far it was ever used.
    pub arena: (usize, usize),
}

/// What of it stays.
#[derive(Default, Debug)]
pub(super) struct Kept {
    /// The objects' ranges, in order.
    pub objects: Vec<(usize, usize)>,
    pub built: HashSet<usize>,
    pub handles: HashSet<u64>,
}

/// Finds what of `made` the `roots` keep. `handle` gives the server's handle of a wrapper's
/// address and `held` the module's words a handle's object holds. The header of
/// an object of no known class and of the one that led to it, 0 for a root, when one was
/// reached: then all of it stays.
///
/// # Safety
/// `made` and the roots must be the module's live memory, and no other thread may write it.
pub(super) unsafe fn mark(
    shapes: &Shapes,
    made: &Made<'_>,
    roots: &[i64],
    handle: &dyn Fn(usize) -> Option<u64>,
    held: &dyn Fn(u64) -> Vec<i64>,
) -> Result<Kept, (i64, i64)> {
    let mut kept = Kept::default();
    let built: HashMap<usize, usize> =
        made.built.iter().enumerate().map(|(index, block)| (block.as_ptr() as usize, index)).collect();
    let range = |at: usize| {
        let after = made.ranges.partition_point(|&(from, _)| from <= at);
        made.ranges[..after].last().filter(|&&(_, to)| at < to).copied()
    };
    // SAFETY: the callers' addresses are aligned and inside live memory, as each says.
    let read = |at: usize| unsafe { *(at as *const i64) };
    let mut marked: HashSet<usize> = HashSet::new();
    // Each with the header of the object it is in.
    let mut words: Vec<(i64, i64)> = Vec::new();
    let mut older: Vec<(usize, i64)> = Vec::new();
    for &root in roots {
        if root & 1 != 0 {
            words.push((root - 1, 0));
        } else if range(root as usize).is_none() && !built.contains_key(&(root as usize)) {
            older.push((root as usize, 0));
        }
    }
    let mut followed: HashSet<usize> = HashSet::new();
    loop {
        // The object at `at` with this header and size, whose references are read.
        let (at, header, bytes) = if let Some((at, from)) = older.pop() {
            if !followed.insert(at) {
                continue;
            }
            let header = read(at);
            let (bytes, references) = shapes.extent(header).ok_or((header, from))?;
            if !references {
                continue;
            }
            (at, header, bytes)
        } else {
            let Some((word, from)) = words.pop() else {
                break;
            };
            let at = word as usize;
            if at % 8 != 0 || at < 4096 || marked.contains(&at) {
                continue;
            }
            if let Some((_, end)) = range(at) {
                let header = read(at);
                let (bytes, references) = shapes.extent(header).ok_or((header, from))?;
                let to = at + bytes.next_multiple_of(8);
                // A number that looks like an address: no object goes past what the run filled.
                if to > end {
                    continue;
                }
                marked.insert(at);
                kept.objects.push((at, to));
                if !references {
                    continue;
                }
                (at, header, bytes)
            } else {
                if let Some(&index) = built.get(&at) {
                    marked.insert(at);
                    kept.built.insert(index);
                    words.extend(made.built[index][1..].iter().map(|&word| (word as i64, made.built[index][0] as i64)));
                } else if let Some(handle) = handle(at)
                    && kept.handles.insert(handle)
                {
                    words.extend(held(handle).into_iter().map(|word| (word, 0)));
                }
                continue;
            }
        };
        for word in (at + 8..at + bytes).step_by(8).map(read) {
            words.push((word, header));
            let to = word as usize;
            // An older part of it may go on in the run's, also from a table the run made for a
            // map that grew.
            if to % 8 == 0
                && (made.arena.0..made.arena.1).contains(&to)
                && range(to).is_none()
                && shapes.goes_on(header, read(to))
            {
                older.push((to, header));
            }
        }
    }
    kept.objects.sort_unstable();
    Ok(kept)
}

/// The parts of `ranges` that none of `objects` covers.
pub(super) fn gaps(ranges: &[(usize, usize)], objects: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut gaps = Vec::new();
    let mut objects = objects.iter().peekable();
    for &(from, to) in ranges {
        let mut free = from;
        while let Some(&&(start, end)) = objects.peek() {
            if start >= to {
                break;
            }
            if start > free {
                gaps.push((free, start));
            }
            free = free.max(end);
            objects.next();
        }
        if free < to {
            gaps.push((free, to));
        }
    }
    gaps
}

/// Whether an ended run's noted store still means something to the runs that go on: not one into
/// an object of its own (`ranges`) that went, whose space another may have.
pub(super) fn lasts(root: i64, ranges: &[(usize, usize)], kept: &[(usize, usize)]) -> bool {
    let at = root as usize;
    let after = ranges.partition_point(|&(from, _)| from <= at);
    root & 1 != 0
        || ranges[..after].last().is_none_or(|&(_, to)| at >= to)
        || kept.binary_search_by_key(&at, |&(from, _)| from).is_ok()
}

/// The objects of the whole arena that something still reaches, one bit for each of its words.
/// For a full collection: what a run keeps (`mark`) may go later, and only this finds out.
/// Server objects that stay only while something holds their wrapper, by its address. All words
/// are kept inverted, or looking at the process's memory would find them here.
#[derive(Default)]
pub(super) struct Weak {
    /// The lowest and the highest wrapper's address, and a bit for some of each one's: most
    /// words are told apart by these.
    range: (usize, usize),
    filter: Vec<u64>,
    /// By inverted address, the module's words the object holds, inverted; taken once met.
    held: Mutex<HashMap<usize, Vec<i64>>>,
}

impl Weak {
    const BITS: usize = 1 << 16;

    pub fn insert(&mut self, inverted: usize, held: Vec<i64>) {
        if self.filter.is_empty() {
            (self.range, self.filter) = ((usize::MAX, 0), vec![0; Self::BITS / 64]);
        }
        self.range = (self.range.0.min(!inverted), self.range.1.max(!inverted));
        let bit = !inverted / 16 % Self::BITS;
        self.filter[bit / 64] |= 1 << (bit % 64);
        self.held.get_mut().unwrap_or_else(PoisonError::into_inner).insert(inverted, held);
    }

    /// The module's words the object of the wrapper at `at` holds, the first time.
    fn meet(&self, at: usize) -> Vec<i64> {
        if !self.may_have(at) {
            return Vec::new();
        }
        self.held.lock().unwrap_or_else(PoisonError::into_inner).remove(&!at).unwrap_or_default()
    }

    fn may_have(&self, at: usize) -> bool {
        let bit = at / 16 % Self::BITS;
        at >= self.range.0 && at <= self.range.1 && self.filter.get(bit / 64).is_some_and(|bits| bits >> (bit % 64) & 1 != 0)
    }

    /// Whether nothing led to the wrapper of this inverted address.
    pub fn unmet(&self, inverted: usize) -> bool {
        self.held.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&inverted)
    }
}

pub(super) struct Live<'a> {
    pub weak: Weak,
    shapes: &'a Shapes,
    arena: (usize, usize),
    bits: Vec<AtomicU64>,
    pub reached: Reached,
    /// Where this thread's stack is in use, for a collection inside a call: the module's code
    /// may hold there only an address inside an object, whose start `starts` tells.
    inside: Option<(usize, usize)>,
    /// The objects' starts, once `find_starts` found them.
    starts: Vec<u64>,
    /// The words of the arena that start nothing known.
    pub strange: usize,
}

/// What a thread reached and did not look into yet.
#[derive(Default)]
pub(super) struct Reached {
    left: Vec<usize>,
    /// The last words found, with the address of the object each was in: they wait here while
    /// the processor brings their bit and header, which are nowhere near each other.
    coming: Coming,
    next: usize,
    /// The objects marked and the words read in them.
    pub looked: (usize, usize),
    /// What led to each object, an address of the process for the first, when asked for.
    pub parents: Option<HashMap<usize, usize>>,
}

struct Coming([(usize, usize); COMING]);

impl Default for Coming {
    fn default() -> Self {
        Self([(0, 0); COMING])
    }
}

const COMING: usize = 64;

/// The objects some threads leave to those that ran out of them.
struct Shared {
    /// The parts left, how many threads still look, and what stopped one.
    parts: Mutex<(Vec<Vec<usize>>, usize, Option<(usize, usize)>)>,
    changed: Condvar,
    /// How many wait for a part.
    waiting: AtomicUsize,
}

impl Shared {
    /// Leaves half of `left` when a thread waits for some.
    fn share(&self, left: &mut Vec<usize>) {
        if left.len() < 2 || self.waiting.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut parts = self.parts.lock().unwrap_or_else(PoisonError::into_inner);
        if parts.0.len() < self.waiting.load(Ordering::Relaxed) {
            // The oldest, which lead to more.
            let rest = left.split_off(left.len() / 2);
            parts.0.push(std::mem::replace(left, rest));
            self.changed.notify_one();
        }
    }

    /// Another part, once some thread leaves one; `None` when none looks any more.
    fn take(&self) -> Option<Vec<usize>> {
        let mut parts = self.parts.lock().unwrap_or_else(PoisonError::into_inner);
        parts.1 -= 1;
        self.waiting.fetch_add(1, Ordering::Relaxed);
        loop {
            if parts.2.is_some() || parts.0.is_empty() && parts.1 == 0 {
                self.changed.notify_all();
                return None;
            }
            if let Some(part) = parts.0.pop() {
                parts.1 += 1;
                self.waiting.fetch_sub(1, Ordering::Relaxed);
                return Some(part);
            }
            parts = self.changed.wait(parts).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Stops every thread at its next part.
    fn stop(&self, why: (usize, usize)) {
        self.parts.lock().unwrap_or_else(PoisonError::into_inner).2.get_or_insert(why);
        self.changed.notify_all();
    }
}

/// How many threads share a collection: the module waits for it.
pub(super) fn helpers() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZero::get).clamp(2, 4)
}

impl<'a> Live<'a> {
    /// # Safety
    /// `arena` must be the module's live memory, aligned, and no other thread may write it.
    pub unsafe fn new(shapes: &'a Shapes, arena: (usize, usize)) -> Self {
        Self { weak: Weak::default(), shapes, arena, bits: std::iter::repeat_with(AtomicU64::default).take((arena.1 - arena.0) / 512 + 1).collect(), reached: Reached::default(), inside: None, starts: Vec::new(), strange: 0 }
    }

    /// Takes the words of the stack from the address `from` up as ones into the middle of an
    /// object too.
    pub fn look_inside(&mut self, from: usize) {
        // No thread's stack is larger; what comes after it only keeps more.
        self.inside = Some((from, from + (256 << 20)));
    }

    /// Finds where each object starts: they follow each other from the arena's start, with free
    /// space, which is zero, between. Then a word that leads elsewhere, an old one or a number,
    /// keeps nothing: inside an object, two of its numbers may look like an array of millions.
    pub fn find_starts(&mut self) {
        self.starts = vec![0; self.bits.len()];
        let mut at = self.arena.0;
        while at < self.arena.1 {
            let header = self.read(at);
            let extent = self.shapes.extent(header).filter(|&(bytes, _)| self.shapes.names_a_class(header) && bytes <= self.arena.1 - at);
            if let Some((bytes, _)) = extent.filter(|_| header != 0) {
                let index = (at - self.arena.0) / 8;
                self.starts[index / 64] |= 1 << (index % 64);
                at += bytes.next_multiple_of(8);
            } else {
                self.strange += usize::from(header != 0);
                at += 8;
            }
        }
    }

    /// The start of the object the address `at` is in, as `look_inside` found it.
    fn start_of(&self, at: usize) -> Option<usize> {
        let index = (at.checked_sub(self.arena.0).filter(|_| at < self.arena.1)?) / 8;
        let mut word = index / 64;
        let mut bits = self.starts[word] & (u64::MAX >> (63 - index % 64));
        while bits == 0 {
            word = word.checked_sub(1)?;
            bits = self.starts[word];
        }
        let start = self.arena.0 + (word * 64 + 63 - bits.leading_zeros() as usize) * 8;
        (at < start + self.shapes.extent(self.read(start))?.0).then_some(start)
    }

    fn read(&self, at: usize) -> i64 {
        debug_assert!(at >= self.arena.0 && at < self.arena.1);
        // SAFETY: inside the arena, as `new` asks.
        unsafe { *(at as *const i64) }
    }

    /// Reaches what `word`, in the object at `from` or outside the arena, may point to, a few
    /// words later.
    fn reach(&self, reached: &mut Reached, word: i64, from: usize) -> Result<(), (usize, usize)> {
        let at = word as usize;
        if at < self.arena.0 || at >= self.arena.1 || at % 8 != 0 {
            for word in self.weak.meet(at) {
                self.reach(reached, !word, at)?;
            }
            return Ok(());
        }
        #[cfg(target_arch = "x86_64")]
        // SAFETY: a hint, for an address inside the arena and one inside `bits`.
        unsafe {
            use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
            _mm_prefetch::<_MM_HINT_T0>(at as *const i8);
            _mm_prefetch::<_MM_HINT_T0>(self.bits.as_ptr().add((at - self.arena.0) / 512).cast());
        }
        let (at, from) = std::mem::replace(&mut reached.coming.0[reached.next], (at, from));
        reached.next = (reached.next + 1) % COMING;
        self.arrive(reached, at, from)
    }

    /// Marks the object at `at`, 0 for none. An object that leads to one of no known class stops
    /// the collection, with both addresses; elsewhere such a word is an old value or a number.
    fn arrive(&self, reached: &mut Reached, at: usize, from: usize) -> Result<(), (usize, usize)> {
        if at == 0 {
            return Ok(());
        }
        let index = (at - self.arena.0) / 8;
        let (bits, bit) = (&self.bits[index / 64], 1 << (index % 64));
        if bits.load(Ordering::Relaxed) & bit != 0 {
            return Ok(());
        }
        let header = self.read(at);
        match self.shapes.extent(header).filter(|_| self.shapes.names_a_class(header)) {
            // With words that start nothing known, the starts found may not be all.
            Some(_) if self.strange == 0 && self.starts.get(index / 64).is_some_and(|starts| starts & bit == 0) => Ok(()),
            Some((bytes, _)) if bytes <= self.arena.1 - at => {
                // Another thread may have come first.
                if bits.fetch_or(bit, Ordering::Relaxed) & bit != 0 {
                    return Ok(());
                }
                reached.left.push(at);
                reached.looked.0 += 1;
                if let Some(parents) = &mut reached.parents {
                    parents.insert(at, from);
                }
                Ok(())
            }
            None if header != 0 && (self.arena.0..self.arena.1).contains(&from) && !self.may_be_left(from) => {
                Err((at, from))
            }
            _ => Ok(()),
        }
    }

    /// Whether the object at `from` may be what a collection no longer uses, a node it dropped or
    /// the array it had before it grew: a run notes its stores there by the collection, so those
    /// go on naming what the run gave back. Only an old address leads to one.
    fn may_be_left(&self, from: usize) -> bool {
        let header = self.read(from);
        header >> 32 != 0 || self.shapes.0.get(header as usize).is_some_and(|&(_, shape)| shape == Shape::Node)
    }

    /// The words outside the arena, from the address `start` on, that `roots` has a use for,
    /// each after where it is.
    pub fn choose(&self, chosen: &mut Vec<(usize, i64)>, start: usize, words: &[i64]) {
        for (index, &word) in words.iter().enumerate() {
            let (at, from) = (word as usize, start + index * 8);
            if at >= self.arena.0 && at <= self.arena.1 || self.weak.may_have(at) {
                chosen.push((from, word));
            }
        }
    }

    /// Notes in `dead` where each object nothing reached starts, a bit for each word of the arena.
    pub fn note_dead(&self, dead: &mut [i64]) {
        for (dead, (starts, bits)) in dead.iter_mut().zip(self.starts.iter().zip(&self.bits)) {
            *dead = (starts & !bits.load(Ordering::Relaxed)) as i64;
        }
    }

    /// Reaches what the objects nothing led to hold: they still name it until they go, so it
    /// goes with the next collection.
    pub fn follow_unmet(&mut self) -> Result<(), (usize, usize)> {
        let held = self.weak.held.get_mut().unwrap_or_else(PoisonError::into_inner);
        let words: Vec<i64> = held.values_mut().flat_map(std::mem::take).map(|word| !word).collect();
        self.follow_from(&words)
    }

    /// Reaches these words and all they lead to.
    pub fn follow_from(&mut self, words: &[i64]) -> Result<(), (usize, usize)> {
        self.roots(&words.iter().map(|&word| (0, word)).collect::<Vec<_>>());
        self.follow()
    }

    /// Reaches from words outside the arena.
    pub fn roots(&mut self, chosen: &[(usize, i64)]) {
        let mut reached = std::mem::take(&mut self.reached);
        for &(from, word) in chosen {
            let _ = self.reach(&mut reached, word, from);
            if self.inside.is_some_and(|(low, high)| (low..high).contains(&from)) {
                // Also one right after its end, where a loop over it stops.
                for at in [word as usize, (word as usize).wrapping_sub(1)] {
                    if let Some(object) = self.start_of(at) {
                        let _ = self.reach(&mut reached, object as i64, from);
                    }
                }
            }
        }
        self.reached = reached;
    }

    /// Reaches what the object at `at` leads to.
    fn scan(&self, reached: &mut Reached, at: usize) -> Result<(), (usize, usize)> {
        let Some((bytes, true)) = self.shapes.extent(self.read(at)) else { return Ok(()) };
        reached.looked.1 += bytes / 8;
        for word in (at + 8..at + bytes).step_by(8) {
            self.reach(reached, self.read(word), at)?;
        }
        Ok(())
    }

    /// Reaches all that the reached objects lead to, a few threads sharing them.
    pub fn follow(&mut self) -> Result<(), (usize, usize)> {
        let mut first = std::mem::take(&mut self.reached);
        // One alone finds the shortest ways.
        let others = if first.parents.is_some() { 0 } else { helpers() - 1 };
        let shared =
            Shared { parts: Mutex::new((Vec::new(), others + 1, None)), changed: Condvar::new(), waiting: AtomicUsize::new(0) };
        let live = &*self;
        let looked: Vec<(usize, usize)> = std::thread::scope(|scope| {
            let others: Vec<_> = (0..others)
                .map(|_| {
                    scope.spawn(|| {
                        let mut reached = Reached::default();
                        live.follow_with(&mut reached, &shared);
                        reached.looked
                    })
                })
                .collect();
            live.follow_with(&mut first, &shared);
            others.into_iter().map(|other| other.join().expect("a scan does not panic")).collect()
        });
        for (objects, words) in looked {
            first.looked = (first.looked.0 + objects, first.looked.1 + words);
        }
        self.reached = first;
        shared.parts.into_inner().unwrap_or_else(PoisonError::into_inner).2.map_or(Ok(()), Err)
    }

    /// One thread's part of `follow`, until none has any left.
    fn follow_with(&self, reached: &mut Reached, shared: &Shared) {
        loop {
            if let Err(why) = self.follow_own(reached, shared) {
                return shared.stop(why);
            }
            let Some(part) = shared.take() else { return };
            reached.left = part;
        }
    }

    /// Reaches all that `reached` leads to but what it shares.
    fn follow_own(&self, reached: &mut Reached, shared: &Shared) -> Result<(), (usize, usize)> {
        loop {
            if reached.parents.is_some() {
                // Level by level, so each way noted is a shortest one.
                for at in std::mem::take(&mut reached.left) {
                    self.scan(reached, at)?;
                }
            } else {
                while let Some(at) = reached.left.pop() {
                    self.scan(reached, at)?;
                    shared.share(&mut reached.left);
                }
            }
            for slot in 0..COMING {
                let (at, from) = std::mem::take(&mut reached.coming.0[slot]);
                self.arrive(reached, at, from)?;
            }
            if reached.left.is_empty() {
                return Ok(());
            }
        }
    }

    /// The marked objects of each kind (a class, or any array of an element) and their bytes.
    pub fn kinds(&self) -> HashMap<i64, (usize, usize)> {
        let mut kinds: HashMap<i64, (usize, usize)> = HashMap::new();
        for (index, bits) in self.bits.iter().enumerate() {
            let bits = bits.load(Ordering::Relaxed);
            for bit in (0..64).filter(|bit| bits >> bit & 1 != 0) {
                let header = self.read(self.arena.0 + (index * 64 + bit) * 8);
                let kind = kinds.entry(if header >> 32 == 0 { header } else { header >> 32 << 32 }).or_default();
                kind.0 += 1;
                kind.1 += self.shapes.extent(header).map_or(0, |(bytes, _)| bytes);
            }
        }
        kinds
    }

    /// Gives each free space, in order, to `free`, and tells the objects' bytes.
    pub fn sweep(&self, mut free: impl FnMut(usize, usize)) -> usize {
        let (mut from, mut objects) = (self.arena.0, 0);
        for (index, bits) in self.bits.iter().enumerate() {
            let mut bits = bits.load(Ordering::Relaxed);
            while bits != 0 {
                let at = self.arena.0 + (index * 64 + bits.trailing_zeros() as usize) * 8;
                bits &= bits - 1;
                let bytes = self.shapes.extent(self.read(at)).map_or(8, |(bytes, _)| bytes.next_multiple_of(8));
                if at > from {
                    free(from, at);
                }
                // An old value may name the inside of an object: they overlap.
                objects += (at + bytes).saturating_sub(from.max(at));
                from = from.max(at + bytes);
            }
        }
        if from < self.arena.1 {
            free(from, self.arena.1);
        }
        objects
    }
}

/// The words of the process outside the arena from `base` that lead to an object `dead` says
/// nothing reached (`Live::note_dead`), each once: another thread moved it, without the module's
/// lock, while the memory was looked at or copied, or it is an old one where the copy wrote.
// shortcut: one moved both while the system copied and, a second later, while this looks is
// missed; the module's threads would have to stop for it.
#[cfg(target_os = "linux")]
pub(super) fn words_to(dead: &[i64], (base, end): (usize, usize), dense: usize) -> std::io::Result<Vec<i64>> {
    let (_, found) = process_words(1, &[(base, end)], dense, |found: &mut Vec<i64>, _, words| {
        for &word in words {
            let at = (word as usize).wrapping_sub(base);
            if at % 8 == 0 && dead.get(at / 512).is_some_and(|dead| dead >> (at / 8 % 64) & 1 != 0) {
                found.push(word);
            }
        }
    })?;
    let mut found = found.concat();
    found.sort_unstable();
    found.dedup();
    Ok(found)
}

/// Gives `visit` the words, and where they start, of all the process's own writable memory outside `skip`: the
/// module's statics, the server's heap and every thread's stack. Read through the system, as
/// other threads may free some meanwhile. Around the address `dense`, one of the module's
/// statics, a word may start at any byte, as Cranelift does not align them. The bytes read.
/// So many threads share the work, each with what `visit` found.
#[cfg(target_os = "linux")]
pub(super) fn process_words<T: Default + Send>(
    threads: usize,
    skip: &[(usize, usize)],
    dense: usize,
    visit: impl Fn(&mut T, usize, &[i64]) + Sync,
) -> std::io::Result<(usize, Vec<T>)> {
    use std::os::unix::fs::FileExt;
    const PAGES: usize = 256;
    let (memory, pages) = (std::fs::File::open("/proc/self/mem")?, std::fs::File::open("/proc/self/pagemap")?);
    let mut found = T::default();
    let maps = std::fs::read_to_string("/proc/self/maps")?;
    // Each writable mapping's range and file, if any.
    let maps: Vec<(usize, usize, Option<&str>)> = maps
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let (range, "rw-p") = (fields.next()?, fields.next()?) else { return None };
            let (from, to) = range.split_once('-')?;
            Some((usize::from_str_radix(from, 16).ok()?, usize::from_str_radix(to, 16).ok()?, fields.nth(3)))
        })
        .collect();
    // The module's: its file's and the zeroed statics right after, without a name.
    if let Some(first) = maps.iter().position(|&(from, to, _)| (from..to).contains(&dense)) {
        let start = (0..=first).rev().find(|&at| maps[at].2.is_some()).unwrap_or(first);
        let (from, mut to, _) = maps[start];
        for &(next, end, _) in maps[start + 1..].iter().take_while(|(_, _, file)| file.is_none()) {
            if next != to {
                break;
            }
            // The kernel may have put other memory right after: more than any module's statics.
            to = end.min(next + (64 << 20));
        }
        if !(from..to).contains(&dense) {
            return Err(std::io::Error::other("no se encuentran los estáticos del módulo"));
        }
        let mut bytes = vec![0_u8; to - from];
        let mut words = vec![0_i64; PAGE * PAGES / 8];
        memory.read_exact_at(&mut bytes, from as u64)?;
        for shift in 1..8 {
            for (index, part) in bytes[shift..].chunks(PAGE * PAGES).enumerate() {
                let (whole, _) = part.as_chunks::<8>();
                for (word, bytes) in words.iter_mut().zip(whole) {
                    *word = i64::from_ne_bytes(*bytes);
                }
                visit(&mut found, from + shift + index * PAGE * PAGES, &words[..whole.len()]);
            }
        }
    }
    let parts: Vec<(usize, usize)> = maps
        .iter()
        .flat_map(|&(from, to, _)| (from..to).step_by(PAGE * PAGES).map(move |at| (at, to.min(at + PAGE * PAGES))))
        .filter(|&(from, to)| !skip.iter().any(|&(first, last)| from >= first && to <= last))
        .collect();
    let next = AtomicUsize::new(0);
    let look = || -> std::io::Result<(usize, T)> {
        let mut words = vec![0_i64; PAGE * PAGES / 8];
        let mut present = vec![0_u64; PAGES];
        let (mut read, mut found) = (0, T::default());
        while let Some(&(at, to)) = parts.get(next.fetch_add(1, Ordering::Relaxed)) {
            // Only the pages in use: a thread's reserved memory is mostly none.
            let count = (to - at) / PAGE;
            // SAFETY: the words of the vectors, as bytes that any value fits.
            let bytes = unsafe { std::slice::from_raw_parts_mut(present.as_mut_ptr().cast::<u8>(), count * 8) };
            pages.read_exact_at(bytes, (at / PAGE * 8) as u64)?;
            let mut page = 0;
            while page < count {
                let start = page;
                let used = |page: usize| {
                    let address = at + page * PAGE;
                    present[page] >> 62 != 0 && !skip.iter().any(|&(from, to)| address >= from && address + PAGE <= to)
                };
                while page < count && used(page) {
                    page += 1;
                }
                if page > start {
                    // SAFETY: as above.
                    let bytes = unsafe {
                        std::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), (page - start) * PAGE)
                    };
                    // What another thread gave back since holds nothing.
                    if memory.read_exact_at(bytes, (at + start * PAGE) as u64).is_ok() {
                        visit(&mut found, at + start * PAGE, &words[..(page - start) * PAGE / 8]);
                        read += (page - start) * PAGE;
                    }
                }
                page += 1;
            }
        }
        Ok((read, found))
    };
    let looked: std::io::Result<Vec<(usize, T)>> = std::thread::scope(|scope| {
        let others: Vec<_> = (0..threads).map(|_| scope.spawn(look)).collect();
        others.into_iter().map(|other| other.join().expect("a scan does not panic")).collect()
    });
    let looked = looked?;
    let read = looked.iter().map(|(read, _)| read).sum();
    Ok((read, std::iter::once(found).chain(looked.into_iter().map(|(_, found)| found)).collect()))
}

/// A copy of the process as it was, made by `fork`, that works on its own while this one goes on
/// and leaves its answer in memory both share.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) struct Snapshot {
    child: i32,
    words: *mut i64,
    count: usize,
    since: std::time::Instant,
}

// SAFETY: the shared words are only read here, and only once the copy is done with them.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe impl Send for Snapshot {}
// SAFETY: as above.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe impl Sync for Snapshot {}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe extern "C" {
    fn mmap(at: *mut std::ffi::c_void, bytes: usize, protection: i32, flags: i32, file: i32, offset: i64) -> *mut std::ffi::c_void;
    fn munmap(at: *mut std::ffi::c_void, bytes: usize) -> i32;
    fn fork() -> i32;
    fn _exit(code: i32) -> !;
    fn waitpid(child: i32, status: *mut i32, options: i32) -> i32;
    fn waitid(kind: i32, child: u32, about: *mut i32, options: i32) -> i32;
    fn kill(child: i32, signal: i32) -> i32;
    pub(super) fn nice(more: i32) -> i32;
    fn close_range(first: u32, last: u32, flags: i32) -> i32;
    fn alarm(seconds: u32) -> u32;
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const KILL: i32 = 9;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Snapshot {
    /// A collection takes a second or two; a copy that takes this long is stuck, as on a lock
    /// another thread held when it was made.
    const LONGEST: std::time::Duration = std::time::Duration::from_secs(60);

    /// The first shared word: how the copy goes, 0 meanwhile.
    const DONE: u64 = 1;
    const FAILED: u64 = 2;
    const ASKED: u64 = 3;
    const TOLD: u64 = 4;

    /// Runs `work` in a copy of the process, with `count` shared words, zeroed and only in memory
    /// once written; whether it could answer. `None` when the system makes no copy. The copy has
    /// only this thread, so `work` must take no lock another may hold. It calls what it is given to
    /// wait, once, until the process reads its words so far and writes others (`asked`, `tell`).
    pub fn take(count: usize, work: impl FnOnce(&mut [i64], &dyn Fn()) -> bool) -> Option<Self> {
        const READ_WRITE: i32 = 3;
        const SHARED_ANONYMOUS_NORESERVE: i32 = 0x1 | 0x20 | 0x4000;
        // The first word tells how it went.
        let bytes = (count + 1) * 8;
        // SAFETY: a new mapping.
        let at = unsafe { mmap(std::ptr::null_mut(), bytes, READ_WRITE, SHARED_ANONYMOUS_NORESERVE, -1, 0) };
        if at as isize == -1 {
            return None;
        }
        let words = at.cast::<i64>();
        // What the copy prints needs the lock, which this thread then has in it too.
        let printing = std::io::stderr().lock();
        // SAFETY: the copy never returns from the block below.
        let child = unsafe { fork() };
        if child == 0 {
            // SAFETY: the copy's own files, priority and memory; the players' connections are the
            // other's to close.
            unsafe {
                alarm(Self::LONGEST.as_secs() as u32);
                close_range(3, u32::MAX, 0);
                nice(10);
                let shared = std::slice::from_raw_parts_mut(words.add(1), count);
                let state = AtomicU64::from_ptr(words.cast());
                let ask = || {
                    state.store(Self::ASKED, Ordering::Release);
                    while state.load(Ordering::Acquire) == Self::ASKED {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                };
                let answered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(shared, &ask))).unwrap_or(false);
                state.store(if answered { Self::DONE } else { Self::FAILED }, Ordering::Release);
                _exit(0)
            }
        }
        drop(printing);
        let taken = Self { child, words, count, since: std::time::Instant::now() };
        // Dropping it gives the words back.
        (child > 0).then_some(taken)
    }

    /// Whether the copy ended, as when the system killed it, without forgetting it (`waitid`).
    fn ended(&self) -> bool {
        const PID: i32 = 1;
        const NOHANG_EXITED_NOWAIT: i32 = 0x1 | 0x4 | 0x0100_0000;
        let mut about = [0_i32; 32];
        // SAFETY: this process's child; the system writes at most 128 bytes.
        unsafe { waitid(PID, self.child as u32, about.as_mut_ptr(), NOHANG_EXITED_NOWAIT) == 0 && about[0] != 0 }
    }

    fn state(&self) -> &AtomicU64 {
        // SAFETY: the first shared word, which both sides only use as this.
        unsafe { AtomicU64::from_ptr(self.words.cast()) }
    }

    /// Its words once it is done, `Err` when it failed, `None` meanwhile.
    pub fn answer(&self) -> Option<Result<&[i64], ()>> {
        match self.state().load(Ordering::Acquire) {
            // SAFETY: the shared words, which the copy writes no more.
            Self::DONE => Some(Ok(unsafe { std::slice::from_raw_parts(self.words.add(1), self.count) })),
            Self::FAILED => Some(Err(())),
            _ if self.since.elapsed() > Self::LONGEST || self.ended() => Some(Err(())),
            _ => None,
        }
    }

    /// Its words while it waits for `tell`.
    pub fn asked(&self) -> Option<&[i64]> {
        (self.state().load(Ordering::Acquire) == Self::ASKED)
            // SAFETY: the shared words, which the copy does not write until told.
            .then(|| unsafe { std::slice::from_raw_parts(self.words.add(1), self.count) })
    }

    /// Lets it go on, with these words from the shared one `at` on. Only while `asked`, whose
    /// words nobody reads any more.
    pub fn tell(&self, at: usize, words: &[i64]) {
        assert!(at + words.len() <= self.count);
        // SAFETY: inside the shared words, which the copy does not touch until the state changes.
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), self.words.add(1 + at), words.len()) };
        self.state().store(Self::TOLD, Ordering::Release);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Drop for Snapshot {
    fn drop(&mut self) {
        // SAFETY: this process's child, not waited for yet, and the mapping `take` made.
        unsafe {
            if self.child > 0 {
                kill(self.child, KILL);
                waitpid(self.child, std::ptr::null_mut(), 0);
            }
            munmap(self.words.cast(), (self.count + 1) * 8);
        }
    }
}

/// Runs `calls` with this thread's registers in its stack, where a collection of another
/// thread looks for the objects they hold.
#[cfg(target_arch = "x86_64")]
#[inline(never)]
pub(super) fn with_registers_stored<R>(calls: impl FnOnce() -> R) -> R {
    let mut registers = [0_usize; 6];
    // SAFETY: it stores the registers a call keeps into the six words.
    unsafe {
        std::arch::asm!(
            "mov [{0}], rbx",
            "mov [{0} + 8], rbp",
            "mov [{0} + 16], r12",
            "mov [{0} + 24], r13",
            "mov [{0} + 32], r14",
            "mov [{0} + 40], r15",
            in(reg) registers.as_mut_ptr(),
            options(nostack, preserves_flags)
        );
    }
    let result = calls();
    std::hint::black_box(&registers);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look_at(live: &mut Live<'_>, start: usize, words: &[i64]) {
        let mut chosen = Vec::new();
        live.choose(&mut chosen, start, words);
        live.roots(&chosen);
    }

    /// What a root reaches stays, through cycles too; the rest is one free space with what was
    /// free before, and an object that leads to one of no known class stops it.
    #[test]
    fn a_collection_frees_what_nothing_reaches() {
        let shapes = Shapes(vec![(0, Shape::Plain), (24, Shape::Plain), (24, Shape::Node)]);
        let mut memory = vec![0_i64; 32];
        let base = memory.as_ptr() as i64;
        let at = |word: usize| base + word as i64 * 8;
        // 0 <-> 10 reached; 3 <-> 6 only by each other; 16 an array of them; 20 free since before.
        let array = 2 | i64::from(super::super::general::reference_tag()) << 32;
        for (from, words) in [
            (0, [1, at(10), 7]),
            (3, [1, at(6), 0]),
            (6, [1, at(3), 0]),
            (10, [1, at(0), at(16)]),
            (16, [array, 0, at(0)]),
        ] {
            memory[from..from + 3].copy_from_slice(&words);
        }
        let arena = (at(0) as usize, at(32) as usize);
        let collect = |roots: &[i64]| {
            // SAFETY: `memory`, which nothing writes meanwhile.
            let mut live = unsafe { Live::new(&shapes, arena) };
            look_at(&mut live, 8, roots);
            live.follow()?;
            let mut free = Vec::new();
            let bytes = live.sweep(|from, to| free.push(((from as i64 - base) / 8, (to as i64 - base) / 8)));
            Ok::<_, (usize, usize)>((bytes, free))
        };
        // A number, an address out of the arena and one inside a word are no objects.
        assert_eq!(collect(&[at(10), 5, at(40), at(3) + 1]), Ok((72, vec![(3, 10), (13, 16), (19, 32)])));
        assert_eq!(collect(&[]), Ok((0, vec![(0, 32)])));
        // Letters where an object was.
        memory[24] = 0x0001_0063_0000_0002;
        assert_eq!(collect(&[at(24)]), Ok((0, vec![(0, 32)])));
        memory[3] = 50;
        assert_eq!(collect(&[at(3)]), Ok((0, vec![(0, 32)])));
        assert_eq!(collect(&[at(6)]), Err((at(3) as usize, at(6) as usize)));
        // From a node a map dropped it is only old.
        memory[20..23].copy_from_slice(&[2, at(3), 0]);
        assert_eq!(collect(&[at(20)]), Ok((24, vec![(0, 20), (23, 32)])));
    }

    #[test]
    fn what_is_kept_is_not_free_again() {
        let mut free = Vec::new();
        let mut give = without(&[[10, 18], [20, 28], [40, 58]], |from, to| free.push((from, to)));
        for (from, to) in [(0, 5), (10, 30), (36, 60), (70, 80)] {
            give(from, to);
        }
        drop(give);
        assert_eq!(free, [(0, 5), (18, 20), (28, 30), (36, 40), (58, 60), (70, 80)]);
    }

    /// A word that another thread moved meanwhile is found again before what it leads to goes.
    #[test]
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn a_word_that_was_missed_is_found_after() {
        let shapes = Shapes(vec![(0, Shape::Plain), (24, Shape::Plain)]);
        let mut memory = vec![0_i64; 1024];
        let base = memory.as_ptr() as usize;
        let mut objects = vec![0; 1024];
        (objects[0], objects[600]) = (1, 1);
        memory.copy_from_slice(&objects);
        let arena = (base, base + 8192);
        // SAFETY: `memory`, which nothing writes meanwhile.
        let mut live = unsafe { Live::new(&shapes, arena) };
        live.find_starts();
        look_at(&mut live, 8, &[base as i64]);
        live.follow().unwrap();
        let mut dead = vec![0; 1024 / 64 + 1];
        live.note_dead(&mut dead);
        assert_eq!(dead.iter().map(|dead| dead.count_ones()).sum::<u32>(), 1);
        let dense = std::ptr::from_ref(&TEST_STATIC) as usize;
        // It may be in this stack already: in the server it is the copy that finds the starts.
        let moved = std::hint::black_box(Box::new(base as i64 + 4800));
        assert_eq!(words_to(&dead, arena, dense).unwrap(), [base as i64 + 4800]);
        std::hint::black_box(&moved);
    }

    static TEST_STATIC: AtomicU64 = AtomicU64::new(1);

    /// A copy looks at the memory as it was, whatever is written since, and one that fails or is
    /// killed says so.
    #[test]
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn a_snapshot_answers_about_the_memory_as_it_was() {
        let shapes = Shapes(vec![(0, Shape::Plain), (16, Shape::Plain)]);
        let mut memory = vec![0_i64; 8];
        let base = memory.as_ptr() as i64;
        // 0 leads to 2; nothing to 4.
        memory[..6].copy_from_slice(&[1, base + 16, 1, 0, 1, 0]);
        let answer = |snapshot: &Snapshot| loop {
            match snapshot.answer() {
                Some(answer) => break answer.map(<[i64]>::to_vec),
                None => std::thread::sleep(std::time::Duration::from_millis(1)),
            }
        };
        let snapshot = Snapshot::take(3, |answer, ask| {
            // Later than what the other writes next.
            std::thread::sleep(std::time::Duration::from_millis(50));
            // SAFETY: `memory`, which nothing writes in the copy.
            let mut live = unsafe { Live::new(&shapes, (base as usize, base as usize + 64)) };
            look_at(&mut live, 8, &[base]);
            live.follow().unwrap();
            answer[0] = 7;
            ask();
            // What the other tells stays too.
            live.follow_from(&answer[..1]).unwrap();
            answer[0] = 0;
            live.sweep(|from, to| {
                answer[0] += 1;
                answer[1..].copy_from_slice(&[from as i64 - base, to as i64 - base]);
            });
            true
        })
        .unwrap();
        // SAFETY: the vector's own word; volatile, as nothing here reads it again.
        unsafe { std::ptr::write_volatile(&raw mut memory[1], base + 32) };
        while snapshot.asked().is_none() {
            assert!(snapshot.answer().is_none());
        }
        assert_eq!(snapshot.asked().unwrap()[0], 7);
        snapshot.tell(0, &[base + 32]);
        assert_eq!(answer(&snapshot), Ok(vec![1, 48, 64]));
        assert_eq!(answer(&Snapshot::take(1, |_, _| false).unwrap()), Err(()));
        let stuck = Snapshot::take(1, |_, _| loop { std::thread::park() }).unwrap();
        assert!(stuck.answer().is_none());
        // SAFETY: the copy just made.
        unsafe { kill(stuck.child, KILL) };
        assert_eq!(answer(&stuck), Err(()));
    }

    /// Several threads find what one alone finds, server objects' words included.
    #[test]
    fn a_collection_shared_by_threads_finds_the_same() {
        const OBJECTS: usize = 200_000;
        let shapes = Shapes(vec![(0, Shape::Plain), (32, Shape::Plain)]);
        let mut memory = vec![0_i64; OBJECTS * 4];
        let base = memory.as_ptr() as usize;
        // A long list, with random objects at its sides, of which some are reached by no one.
        let mut seed = 7_usize;
        for at in 0..OBJECTS {
            let mut any = || {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (base + (seed >> 33) % OBJECTS * 32) as i64
            };
            let next = if at % 1000 == 999 { 0 } else { (base + at * 32 + 32) as i64 };
            memory[at * 4..at * 4 + 4].copy_from_slice(&[1, if at % 8 == 0 { any() } else { 0 }, next, if at % 64 == 0 { any() } else { 0 }]);
        }
        let wrapper = [0_i64; 3];
        memory[5 * 4 + 1] = wrapper.as_ptr() as i64;
        let collect = |alone: bool| {
            // SAFETY: `memory`, which nothing writes meanwhile.
            let mut live = unsafe { Live::new(&shapes, (base, base + OBJECTS * 32)) };
            live.weak.insert(!(wrapper.as_ptr() as usize), vec![!((base + 777_500 / 5 * 32) as i64)]);
            live.reached.parents = alone.then(HashMap::new);
            look_at(&mut live, 8, &[base as i64]);
            live.follow().unwrap();
            let mut free = Vec::new();
            let bytes = live.sweep(|from, to| free.push((from, to)));
            (bytes, live.reached.looked, live.weak.unmet(!(wrapper.as_ptr() as usize)), free)
        };
        let alone = collect(true);
        assert!(alone.0 > OBJECTS * 16 && !alone.3.is_empty() && !alone.2, "{} {}", alone.0, alone.3.len());
        for _ in 0..10 {
            assert_eq!(collect(false), alone);
        }
        // What stops one stops all.
        memory[4 * 4] = 50;
        // SAFETY: as above.
        let mut live = unsafe { Live::new(&shapes, (base, base + OBJECTS * 32)) };
        look_at(&mut live, 8, &[base as i64]);
        assert_eq!(live.follow(), Err((base + 4 * 32, base + 3 * 32)));
    }

    /// What a server object holds stays while something leads to its wrapper, a server object that
    /// stays for the same reason too.
    #[test]
    fn a_collection_drops_what_only_an_unused_server_object_holds() {
        let shapes = Shapes(vec![(0, Shape::Plain), (24, Shape::Plain)]);
        let mut memory = vec![0_i64; 16];
        let base = memory.as_ptr() as i64;
        let at = |word: usize| base + word as i64 * 8;
        let wrappers = [[0_i64; 3]; 3];
        let wrapper = |which: usize| wrappers[which].as_ptr() as usize;
        // 0 holds the first wrapper, whose object holds 3 and the second, whose object holds 6;
        // the third's holds 9.
        for (from, held) in [(0, wrapper(0) as i64), (3, 0), (6, 0), (9, 0)] {
            memory[from..from + 2].copy_from_slice(&[1, held]);
        }
        let collect = |roots: &[i64]| {
            // SAFETY: `memory`, which nothing writes meanwhile.
            let mut live = unsafe { Live::new(&shapes, (at(0) as usize, at(16) as usize)) };
            for (which, held) in [vec![!at(3), !(wrapper(1) as i64)], vec![!at(6)], vec![!at(9)]].into_iter().enumerate() {
                live.weak.insert(!wrapper(which), held);
            }
            look_at(&mut live, 8, roots);
            live.follow().unwrap();
            let mut free = Vec::new();
            live.sweep(|from, to| free.push(((from as i64 - base) / 8, (to as i64 - base) / 8)));
            (free, [0, 1, 2].map(|which| live.weak.unmet(!wrapper(which))))
        };
        assert_eq!(collect(&[at(0)]), (vec![(9, 16)], [false, false, true]));
        assert_eq!(collect(&[wrapper(2) as i64, wrapper(1) as i64 + 8]), (vec![(0, 9), (12, 16)], [true, true, false]));
        assert_eq!(collect(&[]), (vec![(0, 16)], [true; 3]));
    }

    /// Inside a call the stack may hold only an address in the middle of an object, or right
    /// after it.
    #[test]
    fn a_collection_inside_a_call_keeps_what_the_stack_points_into() {
        let shapes = Shapes(vec![(0, Shape::Plain), (24, Shape::Plain)]);
        let array = 3 | i64::from(super::super::general::reference_tag()) << 32;
        let mut memory = vec![0_i64; 32];
        let base = memory.as_ptr() as i64;
        let at = |word: usize| base + word as i64 * 8;
        // Free space between 0 and 5; the array at 8 leads to 0; 12 is alone.
        for (from, words) in [(0, &[1, 0, 0][..]), (5, &[1, 0, 0]), (8, &[array, at(0), 0, 0]), (12, &[1, 0, 0])] {
            memory[from..from + words.len()].copy_from_slice(words);
        }
        let free = |stack: &[i64]| {
            // SAFETY: `memory`, which nothing writes meanwhile.
            let mut live = unsafe { Live::new(&shapes, (at(0) as usize, at(32) as usize)) };
            live.look_inside(4096);
            live.find_starts();
            assert_eq!(live.strange, 0);
            // The same words elsewhere are no objects.
            look_at(&mut live, 8, stack);
            look_at(&mut live, 4096, stack);
            live.follow().unwrap();
            let mut free = Vec::new();
            live.sweep(|from, to| free.push(((from as i64 - base) / 8, (to as i64 - base) / 8)));
            free
        };
        assert_eq!(free(&[at(10)]), [(3, 8), (12, 32)]);
        assert_eq!(free(&[at(6) + 3]), [(0, 5), (8, 32)]);
        // The end of 12, and free space, which is in none.
        assert_eq!(free(&[at(15), at(4) + 1]), [(0, 12), (15, 32)]);
    }

    /// Two numbers of an object that look like an array keep nothing, though a word leads there.
    #[test]
    fn a_collection_keeps_nothing_for_a_word_into_an_object() {
        let shapes = Shapes(vec![(0, Shape::Plain), (24, Shape::Plain)]);
        let array = 12 | i64::from(super::super::general::reference_tag()) << 32;
        let mut memory = vec![0_i64; 32];
        let base = memory.as_ptr() as i64;
        let at = |word: usize| base + word as i64 * 8;
        // 0 has the numbers at 1; 4 and 8 are alone, inside that array.
        for (from, words) in [(0, [1, array, 0]), (4, [1, 0, 0]), (8, [1, 0, 0])] {
            memory[from..from + 3].copy_from_slice(&words);
        }
        // SAFETY: `memory`, which nothing writes meanwhile.
        let mut live = unsafe { Live::new(&shapes, (at(0) as usize, at(32) as usize)) };
        live.find_starts();
        look_at(&mut live, 8, &[at(1), at(8)]);
        live.follow().unwrap();
        let mut free = Vec::new();
        live.sweep(|from, to| free.push(((from as i64 - base) / 8, (to as i64 - base) / 8)));
        assert_eq!(free, [(0, 8), (11, 32)]);
    }

    /// The heap, the statics and another thread's stack and registers are looked at, and what is
    /// to be skipped is not.
    #[test]
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn a_collection_sees_every_word_of_the_process() {
        static KEPT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        #[repr(align(8))]
        struct Bytes([std::sync::atomic::AtomicU8; 16]);
        static UNALIGNED: Bytes = Bytes([const { std::sync::atomic::AtomicU8::new(0) }; 16]);
        let secret = |which: i64| std::hint::black_box(0x5ec2_e700_0000_1000_i64) + which * 8;
        KEPT.store(secret(1), std::sync::atomic::Ordering::Relaxed);
        for (byte, value) in UNALIGNED.0[3..].iter().zip(secret(5).to_ne_bytes()) {
            byte.store(value, std::sync::atomic::Ordering::Relaxed);
        }
        let boxed = std::hint::black_box(Box::new(secret(2)));
        // Or the optimizer drops what nobody reads.
        std::hint::black_box((&KEPT, &UNALIGNED.0));
        // A block of its own, whole pages of it skipped.
        let skipped = vec![secret(3); 1 << 20];
        let from = (skipped.as_ptr() as usize).next_multiple_of(4096);
        let (ready, wait) = (std::sync::Barrier::new(2), std::sync::Barrier::new(2));
        let mut found = [0; 6];
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let word = secret(4);
                with_registers_stored(|| {
                    ready.wait();
                    wait.wait();
                });
                std::hint::black_box(word);
            });
            ready.wait();
            let (_, parts) = super::process_words(helpers(), &[(from, from + (4 << 20))], UNALIGNED.0.as_ptr() as usize, |found: &mut [i32; 6], _, words| {
                for &word in words {
                    if let Some(found) = found.get_mut((word.wrapping_sub(secret(0)) / 8) as usize) {
                        *found += i32::from(word % 8 == 0);
                    }
                }
            })
            .unwrap();
            for part in parts {
                found.iter_mut().zip(part).for_each(|(all, part)| *all += part);
            }
            wait.wait();
        });
        drop(boxed);
        assert!(found[1] > 0 && found[2] > 0 && found[4] > 0 && found[5] > 0, "{found:?}");
        assert!(found[3] <= 512 * 1025, "{found:?}");
    }

    #[test]
    fn a_store_into_what_went_is_forgotten() {
        let (ranges, kept) = ([(800, 1600), (2400, 3200)], [(880, 904), (2400, 2424)]);
        let last = |root| super::lasts(root, &ranges, &kept);
        // An older object, two that stay, the end of a range and a value a static took.
        assert!([80, 880, 2400, 1600, 960 | 1].into_iter().all(last));
        assert!(![800, 888, 3192].into_iter().any(last));
    }

    #[test]
    fn a_cleared_range_is_zero_and_its_neighbours_stay() {
        // As large as the arena's: its own anonymous mapping.
        let mut block = vec![0_u8; 64 << 20];
        block.fill(7);
        let (from, to) = (24, (3 << 20) + 8);
        let base = block.as_mut_ptr() as usize;
        // SAFETY: the test's own block.
        unsafe { super::clear(base + from, base + to, 1 << 20) };
        assert!(block[from..to].iter().all(|&byte| byte == 0));
        assert!(block[..from].iter().chain(&block[to..]).all(|&byte| byte == 7));
    }

    /// Large objects go into holes too, a small one takes the first that has room, and neither a
    /// hole too small for one nor the rest of the block it leaves is lost.
    #[test]
    fn a_refill_uses_every_hole() {
        let directory = std::env::temp_dir().join(format!("pumpkin-refill-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let (source, library) = (directory.join("runtime.c"), directory.join("runtime.so"));
        // With the words the module itself defines.
        std::fs::write(&source, concat!(include_str!("general_runtime.c"), "\nint64_t pumpkin_aot_refusal_site;\n")).unwrap();
        let built = std::process::Command::new("cc")
            .args(["-O1", "-shared", "-fPIC", "-o"])
            .args([&library, &source])
            .arg("-lm")
            .status()
            .unwrap();
        assert!(built.success());
        // SAFETY: the library is the module's runtime, whose routines take a header of 20 words.
        unsafe {
            let library = libloading::Library::new(&library).unwrap();
            let reserve: libloading::Symbol<'_, unsafe extern "C" fn(*mut i64, i64)> =
                library.get(b"pumpkin_arena_reserve").unwrap();
            let mut header = [0_i64; FIRST_BIN + 1];
            let a = header.as_mut_ptr();
            reserve(a, 64 << 20);
            let refill: extern "C" fn(*mut i64, i64) -> i64 = std::mem::transmute(*a.add(3));
            let base = *a;
            let at = |offset: i64| base + offset;
            let hole: extern "C" fn(*mut i64, i64, i64) = std::mem::transmute(*a.add(HOLE));
            let bins = *a.add(HOLES) as *const [i64; 3];
            let holes = || {
                let bins = std::slice::from_raw_parts(bins, BINS);
                let words = |bin: &[i64; 3]| match bin[1] {
                    0 => Vec::new(),
                    count => std::slice::from_raw_parts(bin[0] as *const i64, count as usize).to_vec(),
                };
                bins.iter().flat_map(words).map(|word| word - base).collect::<Vec<_>>()
            };
            // The current block has 1000 bytes left; two holes and one too small to keep.
            *a.add(1) = at(1000);
            hole(a, at(10_000), at(30_000));
            hole(a, at(40_000), at(40_600));
            hole(a, at(50_000), at(50_120));
            let front = *a.add(FRONT);
            assert_eq!(refill(a, 5000), at(10_000));
            // The small one, though the last of its bin has no room: the roomy one stays whole.
            hole(a, at(60_000), at(60_520));
            assert_eq!(refill(a, 592), at(40_000));
            assert_eq!((*a, *a.add(1)), (at(40_592), at(40_600)));
            assert_eq!(holes(), [60_000, 60_520, 0, 1000, 15_000, 30_000]);
            // Then the next that has room.
            *a = at(40_600);
            assert_eq!(refill(a, 700), at(0));
            assert_eq!(*a.add(FRONT), front);
            assert_eq!(holes(), [60_000, 60_520, 15_000, 30_000]);
            // Nothing has room for it: it goes after all others.
            assert_eq!(refill(a, 50_000), front);
            // A small one takes the smallest hole, or the smallest from the bin it is told.
            hole(a, at(50_200), at(50_400));
            assert_eq!(refill(a, 48), at(50_200));
            *a.add(FIRST_BIN) = 9;
            assert_eq!(refill(a, 48), at(60_000));
        }
        std::fs::remove_dir_all(&directory).unwrap();
    }

    /// A run's objects: what an older map's node, an older object and a static reach stays, in
    /// the arena, in the server's blocks and through the server's handles; the rest is free.
    #[test]
    fn a_run_keeps_what_older_objects_reach() {
        // Ids: 1 a plain object of three words, 2 a map of two, 3 its node of three.
        let shapes = Shapes(vec![(0, Shape::Plain), (24, Shape::Plain), (16, Shape::Collection), (24, Shape::Node)]);
        let mut memory = vec![0_i64; 64];
        let base = memory.as_ptr() as i64;
        let at = |word: usize| base + word as i64 * 8;
        let array = |length: i64, tag: i32| length | i64::from(tag) << 32;
        let references = super::super::general::reference_tag();
        let built: Vec<Box<[u64]>> = vec![Box::new([1, at(30) as u64, 0]), Box::new([1, 0, 0])];
        let wrapper = Box::new([9_i64, 77]);
        // Older: a map at 0 -> its table at 2 -> a node at 5 -> the run's node at 20.
        let writes = [
            (0, vec![2, at(2)]),
            // An array made as `Foo[]`, whose tag names the class.
            (2, vec![array(2, (1 << 16) + 3), 0, at(5)]),
            (5, vec![3, at(20), 0]),
            (8, vec![1, 1234, 0]),
            // The run's, from 16.
            (16, vec![1, at(16), 0]),
            (20, vec![3, 0, built[0].as_ptr() as i64]),
            (24, vec![1, at(16), at(20)]),
            (30, vec![array(1, references), wrapper.as_ptr() as i64]),
            (34, vec![1, 0, 0]),
            (40, vec![1, at(34), 3]),
        ];
        for (from, words) in writes {
            memory[from..from + words.len()].copy_from_slice(&words);
        }
        let made = Made {
            ranges: vec![(at(16) as usize, at(33) as usize), (at(34) as usize, at(48) as usize)],
            built: &built,
            arena: (at(0) as usize, at(64) as usize),
        };
        // A store into the map, one into an object that holds nothing of the run's, and a static.
        let roots = [at(0), at(8), at(40) | 1];
        let handle = |found: usize| (found == wrapper.as_ptr() as usize).then_some(77);
        // SAFETY: the ranges and roots are in `memory`, which nothing writes.
        let kept = unsafe { mark(&shapes, &made, &roots, &handle, &|_| Vec::new()) }.unwrap();
        let word = |range: &(usize, usize)| ((range.0 as i64 - at(0)) / 8, (range.1 as i64 - at(0)) / 8);
        assert_eq!(kept.objects.iter().map(word).collect::<Vec<_>>(), [(20, 23), (30, 32), (34, 37), (40, 43)]);
        assert_eq!(kept.built, HashSet::from([0]));
        assert_eq!(kept.handles, HashSet::from([77]));
        let free = gaps(&made.ranges, &kept.objects);
        assert_eq!(free.iter().map(word).collect::<Vec<_>>(), [(16, 20), (23, 30), (32, 33), (37, 40), (43, 48)]);
        // The map grew in the run: its table is the run's, and the older node there goes on in
        // the run's.
        (memory[1], memory[44], memory[45], memory[46]) = (at(44), array(2, (1 << 16) + 3), 0, at(5));
        // SAFETY: as above.
        let kept = unsafe { mark(&shapes, &made, &[at(0)], &handle, &|_| Vec::new()) }.unwrap();
        assert_eq!(kept.objects.iter().map(word).collect::<Vec<_>>(), [(20, 23), (30, 32), (44, 47)]);
        // An object of no known class: nothing is given back.
        memory[20] = 50;
        // SAFETY: as above.
        assert!(unsafe { mark(&shapes, &made, &[at(20) | 1], &handle, &|_| Vec::new()) }.is_err());
    }
}
