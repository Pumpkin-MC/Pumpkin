//! A mod's own data files: `NbtIo` and what `java.io.File` leaves to the server's disk. Every
//! path stays inside the server's directory (`inside_server`).

use std::{io::Cursor, path::PathBuf};

use pumpkin_nbt::{
    Nbt,
    compound::NbtCompound,
    deserializer::NbtReadHelperJava,
    nbt_compress::{read_gzip_compound_tag, write_gzip_compound_tag_to_bytes},
};

use super::{Object, add, argument, inside_server, read_string, warn};

/// An uncompressed file as `NbtIo.read` reads it.
fn read(bytes: Vec<u8>) -> Result<NbtCompound, pumpkin_nbt::Error> {
    Nbt::read(&mut NbtReadHelperJava::new(Cursor::new(bytes))).map(|nbt| nbt.root_tag)
}

/// `None` when this model does not serve the call; inside, `None` when it fails, as Java's
/// `IOException` does.
pub(super) fn serve((class, name, descriptor): (&str, &str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<Option<i64>> {
    let path_at = |at: usize| match argument(*arguments.get(at)?)? {
        Object::Path(path) => inside_server(path),
        _ => None,
    };
    let failed = |path: &PathBuf, error: &dyn std::fmt::Display| warn(&format!("NbtIo.{name} {}: {error}", path.display()));
    Some(match (class, name, descriptor) {
        ("File", "<init>", "(Ljava/lang/String;Ljava/lang/String;)Ljava/io/File;") => (|| {
            let child = read_string(arguments[1])?;
            let path = if arguments[0] == 0 { PathBuf::new() } else { PathBuf::from(read_string(arguments[0])?) };
            Some(add(Object::Path(inside_server(path.join(child.trim_start_matches('/')))?)))
        })(),
        ("File", "length", _) => match this {
            // Java's is 0 for a file that is not there.
            Some(Object::Path(path)) => Some(std::fs::metadata(path).map_or(0, |data| data.len() as i64)),
            _ => None,
        },
        ("NbtIo", "read" | "readCompressed", _) if descriptor.starts_with("(Ljava/nio/file/Path;") => (|| {
            let path = path_at(0)?;
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if name == "read" && error.kind() == std::io::ErrorKind::NotFound => return Some(0),
                Err(error) => {
                    failed(&path, &error);
                    return None;
                }
            };
            let tag = if name == "read" { read(bytes) } else { read_gzip_compound_tag(Cursor::new(bytes)) };
            match tag {
                Ok(tag) => Some(super::codecs::new_compound(tag)),
                Err(error) => {
                    failed(&path, &error);
                    None
                }
            }
        })(),
        ("NbtIo", "write" | "writeCompressed", "(Lnet/minecraft/nbt/CompoundTag;Ljava/nio/file/Path;)V") => (|| {
            let Object::Compound(tag) = argument(arguments[0])? else { return None };
            let tag = tag.borrow().clone();
            let path = path_at(1)?;
            let bytes = if name == "write" {
                Nbt::new(String::new(), tag).write().to_vec()
            } else {
                write_gzip_compound_tag_to_bytes(tag).ok()?
            };
            match std::fs::write(&path, bytes) {
                Ok(()) => Some(0),
                Err(error) => {
                    failed(&path, &error);
                    None
                }
            }
        })(),
        _ => return None,
    })
}
