//! What a run in the module's permanent arena left: at its end the objects something older or
//! the server keeps are found from the stores the run made into older objects and statics
//! (`stored` in `general_runtime.c`), and the rest of what it filled is given back. Objects
//! never move, so every word that may be a pointer is taken as one.

use super::general::Shape;
use std::collections::{HashMap, HashSet};

/// The words of the permanent arena's header, as `general_runtime.c` names them.
pub(super) const NEXT: usize = 0;
pub(super) const MARK: usize = 4;
pub(super) const ESCAPED: usize = 5;
pub(super) const ROOTS: usize = 7;
pub(super) const RANGES: usize = 10;
pub(super) const HOLES: usize = 13;
pub(super) const FRONT: usize = 15;
pub(super) const FRONT_END: usize = 16;
pub(super) const SEEN: usize = 17;
pub(super) const SEEN_WORDS: usize = 1024;

/// The smallest free space worth another object's search.
const LEAST_HOLE: usize = 512;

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
/// an object of no known class, when one was reached: then all of it stays.
///
/// # Safety
/// `made` and the roots must be the module's live memory, and no other thread may write it.
pub(super) unsafe fn mark(
    shapes: &Shapes,
    made: &Made<'_>,
    roots: &[i64],
    handle: &dyn Fn(usize) -> Option<u64>,
    held: &dyn Fn(u64) -> Vec<i64>,
) -> Result<Kept, i64> {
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
    let mut words: Vec<i64> = Vec::new();
    let mut older: Vec<usize> = Vec::new();
    for &root in roots {
        if root & 1 != 0 {
            words.push(root - 1);
        } else if range(root as usize).is_none() && !built.contains_key(&(root as usize)) {
            older.push(root as usize);
        }
    }
    let mut followed: HashSet<usize> = HashSet::new();
    loop {
        // The object at `at` with this header and size, whose references are read.
        let (at, header, bytes) = if let Some(at) = older.pop() {
            if !followed.insert(at) {
                continue;
            }
            let header = read(at);
            let (bytes, references) = shapes.extent(header).ok_or(header)?;
            if !references {
                continue;
            }
            (at, header, bytes)
        } else {
            let Some(word) = words.pop() else {
                break;
            };
            let at = word as usize;
            if at % 8 != 0 || at < 4096 || marked.contains(&at) {
                continue;
            }
            if let Some((_, end)) = range(at) {
                let header = read(at);
                let (bytes, references) = shapes.extent(header).ok_or(header)?;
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
                    words.extend(made.built[index][1..].iter().map(|&word| word as i64));
                } else if let Some(handle) = handle(at)
                    && kept.handles.insert(handle)
                {
                    words.extend(held(handle));
                }
                continue;
            }
        };
        for word in (at + 8..at + bytes).step_by(8).map(read) {
            words.push(word);
            let to = word as usize;
            // An older part of it may go on in the run's, also from a table the run made for a
            // map that grew.
            if to % 8 == 0
                && (made.arena.0..made.arena.1).contains(&to)
                && range(to).is_none()
                && shapes.goes_on(header, read(to))
            {
                older.push(to);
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

/// Whether a gap is worth keeping as a hole.
pub(super) fn worth(gap: (usize, usize)) -> bool {
    gap.1 - gap.0 >= LEAST_HOLE
}

#[cfg(test)]
mod tests {
    use super::*;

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
