//! Host-backed streams, ZIP extraction, classpath resources, and `nio.file` helpers.
//!
//! Keeps large archives and binaries (`showdown.zip`, ~11.6 MB) on the host behind `i32` handles
//! so `Files.copy` and `ZipInputStream` never materialize megabytes inside the 16 MiB AOT arena.

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use pumpkin_hybrid_compat::aot::general_runtime::{read_array, read_string, string};
use zip::ZipArchive;

use super::{CODE, JARS, Object, add, argument, constant, inside_server};

const MAX_CHUNK_BYTES: usize = 65_536;

enum StreamSource {
    File(File),
    Memory(Cursor<Vec<u8>>),
}

impl Read for StreamSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.read(buf),
            Self::Memory(cursor) => cursor.read(buf),
        }
    }
}

impl Seek for StreamSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(file) => file.seek(pos),
            Self::Memory(cursor) => cursor.seek(pos),
        }
    }
}

struct CurrentZipEntry {
    index: usize,
    is_dir: bool,
    buffered: Option<Cursor<Vec<u8>>>,
}

struct ZipState {
    archive: ZipArchive<StreamSource>,
    next_index: usize,
    current: Option<CurrentZipEntry>,
}

thread_local! {
    static STREAMS: RefCell<Vec<Option<StreamSource>>> = const { RefCell::new(Vec::new()) };
    static ZIPS: RefCell<Vec<Option<ZipState>>> = const { RefCell::new(Vec::new()) };
}

fn alloc_slot<T>(slots: &RefCell<Vec<Option<T>>>, value: T) -> i32 {
    let mut slots = slots.borrow_mut();
    if let Some((index, slot)) = slots.iter_mut().enumerate().find(|(_, slot)| slot.is_none()) {
        *slot = Some(value);
        return index as i32;
    }
    let index = slots.len() as i32;
    slots.push(Some(value));
    index
}

pub(super) fn open_memory_handle(bytes: Vec<u8>) -> i32 {
    STREAMS.with(|slots| alloc_slot(slots, StreamSource::Memory(Cursor::new(bytes))))
}

fn open_file_handle(path: &Path) -> i32 {
    let Ok(file) = File::open(path) else {
        return -1;
    };
    STREAMS.with(|slots| alloc_slot(slots, StreamSource::File(file)))
}

fn resolve_resource_path(class_name: &str, path: &str) -> Option<String> {
    let raw = if let Some(abs) = path.strip_prefix('/') {
        abs.to_owned()
    } else {
        let normalized_class = class_name.replace('.', "/");
        match normalized_class.rsplit_once('/') {
            Some((package, _)) if !package.is_empty() => format!("{package}/{path}"),
            _ => path.to_owned(),
        }
    };
    let mut parts = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            segment => parts.push(segment),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn open_resource_in(jars: &[PathBuf], class_name: &str, path: &str) -> i32 {
    let Some(resource) = resolve_resource_path(class_name, path) else {
        return -1;
    };
    for jar in jars.iter().rev() {
        let Ok(file) = File::open(jar) else {
            continue;
        };
        let Ok(mut archive) = ZipArchive::new(file) else {
            continue;
        };
        let Ok(mut entry) = archive.by_name(&resource) else {
            continue;
        };
        let mut bytes = Vec::new();
        if entry.read_to_end(&mut bytes).is_err() {
            continue;
        }
        return STREAMS.with(|slots| alloc_slot(slots, StreamSource::Memory(Cursor::new(bytes))));
    }
    -1
}

fn open_resource_handle(class_name: &str, path: &str) -> i32 {
    if let Some(jars) = JARS.get() {
        return open_resource_in(jars, class_name, path);
    }
    if let Some((jar, _)) = CODE.get() {
        return open_resource_in(std::slice::from_ref(jar), class_name, path);
    }
    -1
}

fn bytes_to_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

fn read_from_source(source: &mut impl Read, max_bytes: i32) -> io::Result<String> {
    let limit = usize::try_from(max_bytes).unwrap_or(0).min(MAX_CHUNK_BYTES);
    if limit == 0 {
        return Ok(String::new());
    }
    let mut buf = vec![0_u8; limit];
    let n = source.read(&mut buf)?;
    Ok(bytes_to_latin1(&buf[..n]))
}

fn read_stream_chunk(handle: i32, max_bytes: i32) -> Option<String> {
    let Ok(index) = usize::try_from(handle) else {
        return None;
    };
    STREAMS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let source = slots.get_mut(index)?.as_mut()?;
        read_from_source(source, max_bytes).ok()
    })
}

fn close_stream_handle(handle: i32) {
    let Ok(index) = usize::try_from(handle) else {
        return;
    };
    STREAMS.with(|slots| {
        if let Some(slot) = slots.borrow_mut().get_mut(index) {
            *slot = None;
        }
    });
}

fn open_target_file(target: &Path, replace_existing: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true);
    if replace_existing {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    options.open(target)
}

fn copy_stream_to_path(handle: i32, target: &Path, replace_existing: bool) -> i64 {
    let Ok(index) = usize::try_from(handle) else {
        return -1;
    };
    let Ok(mut out) = open_target_file(target, replace_existing) else {
        return -1;
    };
    STREAMS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let Some(Some(source)) = slots.get_mut(index) else {
            return -1;
        };
        match io::copy(source, &mut out) {
            Ok(copied) => i64::try_from(copied).unwrap_or(-1),
            Err(_) => -1,
        }
    })
}

fn open_zip_handle(stream_handle: i32) -> i32 {
    let Ok(index) = usize::try_from(stream_handle) else {
        return -1;
    };
    let source = STREAMS.with(|slots| slots.borrow_mut().get_mut(index).and_then(Option::take));
    let Some(source) = source else {
        return -1;
    };
    let Ok(archive) = ZipArchive::new(source) else {
        return -1;
    };
    let state = ZipState {
        archive,
        next_index: 0,
        current: None,
    };
    ZIPS.with(|slots| alloc_slot(slots, state))
}

fn next_zip_entry(zip_handle: i32) -> Option<String> {
    let Ok(index) = usize::try_from(zip_handle) else {
        return None;
    };
    ZIPS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let state = slots.get_mut(index)?.as_mut()?;
        state.current = None;
        if state.next_index >= state.archive.len() {
            return None;
        }
        let idx = state.next_index;
        state.next_index += 1;
        let entry = state.archive.by_index(idx).ok()?;
        let name = entry.name().to_owned();
        let is_dir = entry.is_dir();
        drop(entry);
        state.current = Some(CurrentZipEntry {
            index: idx,
            is_dir,
            buffered: None,
        });
        Some(name)
    })
}

fn zip_entry_is_dir(zip_handle: i32) -> bool {
    let Ok(index) = usize::try_from(zip_handle) else {
        return false;
    };
    ZIPS.with(|slots| {
        slots
            .borrow()
            .get(index)
            .and_then(|slot| slot.as_ref())
            .and_then(|state| state.current.as_ref())
            .is_some_and(|entry| entry.is_dir)
    })
}

fn read_zip_chunk(zip_handle: i32, max_bytes: i32) -> Option<String> {
    let Ok(index) = usize::try_from(zip_handle) else {
        return None;
    };
    ZIPS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let state = slots.get_mut(index)?.as_mut()?;
        let cur = state.current.as_mut()?;
        if cur.buffered.is_none() {
            let mut entry = state.archive.by_index(cur.index).ok()?;
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).ok()?;
            cur.buffered = Some(Cursor::new(bytes));
        }
        let cursor = cur.buffered.as_mut()?;
        read_from_source(cursor, max_bytes).ok()
    })
}

fn copy_zip_entry_to_path(zip_handle: i32, target: &Path, replace_existing: bool) -> i64 {
    let Ok(index) = usize::try_from(zip_handle) else {
        return -1;
    };
    let Ok(mut out) = open_target_file(target, replace_existing) else {
        return -1;
    };
    ZIPS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let Some(Some(state)) = slots.get_mut(index) else {
            return -1;
        };
        let Some(cur) = state.current.as_mut() else {
            return -1;
        };
        let result = if let Some(cursor) = cur.buffered.as_mut() {
            io::copy(cursor, &mut out)
        } else {
            let Ok(mut entry) = state.archive.by_index(cur.index) else {
                return -1;
            };
            io::copy(&mut entry, &mut out)
        };
        match result {
            Ok(copied) => i64::try_from(copied).unwrap_or(-1),
            Err(_) => -1,
        }
    })
}

fn close_zip_handle(zip_handle: i32) {
    let Ok(index) = usize::try_from(zip_handle) else {
        return;
    };
    ZIPS.with(|slots| {
        if let Some(slot) = slots.borrow_mut().get_mut(index) {
            *slot = None;
        }
    });
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            _ => out.push(part),
        }
    }
    out
}

fn has_nofollow_links(options_array: i64) -> bool {
    let Some(items) = read_array(options_array) else {
        return false;
    };
    items
        .into_iter()
        .any(|word| matches!(argument(word), Some(Object::NoFollowLinks)))
}

pub(super) fn serve(
    class: &str,
    name: &str,
    descriptor: &str,
    this: Option<Object>,
    arguments: &[i64],
) -> Option<i64> {
    Some(match (class, name) {
        ("HostFiles", "openFile") => match argument(arguments[0])? {
            Object::Path(path) => i64::from(open_file_handle(&inside_server(path)?)),
            _ => return None,
        },
        ("HostFiles", "openResource") => {
            let class_name = read_string(arguments[0])?;
            let path = read_string(arguments[1])?;
            i64::from(open_resource_handle(&class_name, &path))
        }
        ("HostFiles", "readChunk") => match read_stream_chunk(arguments[0] as i32, arguments[1] as i32) {
            Some(chunk) => string(&chunk),
            None => 0,
        },
        ("HostFiles", "closeStream") => {
            close_stream_handle(arguments[0] as i32);
            0
        }
        ("HostFiles", "copyStream") => match argument(arguments[1])? {
            Object::Path(target) => {
                copy_stream_to_path(arguments[0] as i32, &inside_server(target)?, arguments[2] != 0)
            }
            _ => return None,
        },
        ("HostFiles", "openZip") => i64::from(open_zip_handle(arguments[0] as i32)),
        ("HostFiles", "nextZipEntry") => match next_zip_entry(arguments[0] as i32) {
            Some(entry_name) => string(&entry_name),
            None => 0,
        },
        ("HostFiles", "zipEntryIsDirectory") => i64::from(zip_entry_is_dir(arguments[0] as i32)),
        ("HostFiles", "readZipChunk") => match read_zip_chunk(arguments[0] as i32, arguments[1] as i32) {
            Some(chunk) => string(&chunk),
            None => 0,
        },
        ("HostFiles", "copyZipEntry") => match argument(arguments[1])? {
            Object::Path(target) => {
                copy_zip_entry_to_path(arguments[0] as i32, &inside_server(target)?, arguments[2] != 0)
            }
            _ => return None,
        },
        ("HostFiles", "closeZip") => {
            close_zip_handle(arguments[0] as i32);
            0
        }
        ("StandardCopyOption", "static.REPLACE_EXISTING") => {
            constant(Object::ReplaceExisting, |known| {
                matches!(known, Object::ReplaceExisting)
            })
        }
        ("StandardCopyOption" | "CopyOption", "instanceof") => {
            i64::from(matches!(this, Some(Object::ReplaceExisting)))
        }
        ("LinkOption", "static.NOFOLLOW_LINKS") => {
            constant(Object::NoFollowLinks, |known| matches!(known, Object::NoFollowLinks))
        }
        ("LinkOption", "instanceof") => i64::from(matches!(this, Some(Object::NoFollowLinks))),
        ("Files", "notExists") => match argument(arguments[0])? {
            Object::Path(path) => {
                let no_follow = arguments.get(1).copied().is_some_and(has_nofollow_links);
                let exists = if no_follow {
                    std::fs::symlink_metadata(&path).is_ok()
                } else {
                    path.exists()
                };
                i64::from(!exists)
            }
            _ => return None,
        },
        ("Path", "toRealPath") => match this? {
            Object::Path(path) => {
                let no_follow = arguments.first().copied().is_some_and(has_nofollow_links);
                let real = if !no_follow {
                    std::fs::canonicalize(&path).ok()
                } else {
                    None
                };
                let resolved = real.or_else(|| std::path::absolute(&path).ok().map(|p| normalize_path(&p)))?;
                add(Object::Path(resolved))
            }
            _ => return None,
        },
        ("Path", "startsWith") if descriptor == "(Ljava/nio/file/Path;)Z" => {
            match (this?, argument(arguments[0])?) {
                (Object::Path(path), Object::Path(prefix)) => i64::from(path.starts_with(prefix)),
                _ => return None,
            }
        }
        ("Path", "startsWith") if descriptor == "(Ljava/lang/String;)Z" => match this? {
            Object::Path(path) => i64::from(path.starts_with(read_string(arguments[0])?)),
            _ => return None,
        },
        ("Comparable", "instanceof" | "instanceof.hosted")
            if matches!(this, Some(Object::Path(_))) => 1,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;

    #[test]
    fn open_read_chunk_and_copy_stream_roundtrip() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("input.bin");
        let dst = dir.path().join("copied.bin");
        let payload: Vec<u8> = (0..=255).cycle().take(1024).collect();
        std::fs::write(&src, &payload).unwrap();

        let h = open_file_handle(&src);
        assert!(h >= 0);
        let c1 = read_stream_chunk(h, 300).unwrap();
        assert_eq!(c1.chars().count(), 300);
        let copied = copy_stream_to_path(h, &dst, false);
        assert_eq!(copied, 724);
        assert_eq!(std::fs::read(&dst).unwrap(), &payload[300..]);
        close_stream_handle(h);

        let h2 = open_file_handle(&src);
        assert_eq!(copy_stream_to_path(h2, &dst, false), -1);
        assert_eq!(copy_stream_to_path(h2, &dst, true), 1024);
        assert_eq!(std::fs::read(&dst).unwrap(), payload);
        close_stream_handle(h2);
    }

    #[test]
    fn zip_extraction_handles_directories_and_files() {
        let dir = tempdir().unwrap();
        let archive_path = dir.path().join("bundle.zip");
        {
            let file = File::create(&archive_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .add_directory("nested/", SimpleFileOptions::default())
                .unwrap();
            writer
                .start_file("nested/hello.txt", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"hello cobblemon").unwrap();
            writer.finish().unwrap();
        }

        let stream = open_file_handle(&archive_path);
        let zip_h = open_zip_handle(stream);
        assert!(zip_h >= 0);

        assert_eq!(next_zip_entry(zip_h).as_deref(), Some("nested/"));
        assert!(zip_entry_is_dir(zip_h));

        assert_eq!(next_zip_entry(zip_h).as_deref(), Some("nested/hello.txt"));
        assert!(!zip_entry_is_dir(zip_h));

        let out = dir.path().join("hello.txt");
        assert_eq!(copy_zip_entry_to_path(zip_h, &out, false), 15);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "hello cobblemon");

        assert_eq!(next_zip_entry(zip_h), None);
        close_zip_handle(zip_h);
        close_stream_handle(stream);
    }

    #[test]
    fn open_resource_resolves_absolute_relative_and_missing() {
        let dir = tempdir().unwrap();
        let jar_path = dir.path().join("mod.jar");
        {
            let file = File::create(&jar_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("com/cobblemon/rel.json", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(br#"{"rel":true}"#).unwrap();
            writer
                .start_file("assets/cobblemon/abs.txt", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"absolute").unwrap();
            writer.finish().unwrap();
        }
        let jars = [jar_path];

        let h_rel = open_resource_in(&jars, "com.cobblemon.Unbundler", "rel.json");
        assert!(h_rel >= 0);
        assert_eq!(read_stream_chunk(h_rel, 64).as_deref(), Some(r#"{"rel":true}"#));
        assert_eq!(read_stream_chunk(h_rel, 64).as_deref(), Some(""));
        close_stream_handle(h_rel);

        let h_abs = open_resource_in(&jars, "com.cobblemon.Unbundler", "/assets/cobblemon/abs.txt");
        assert!(h_abs >= 0);
        assert_eq!(read_stream_chunk(h_abs, 64).as_deref(), Some("absolute"));
        close_stream_handle(h_abs);

        assert_eq!(
            open_resource_in(&jars, "com.cobblemon.Unbundler", "/missing/file.txt"),
            -1
        );
    }
}
