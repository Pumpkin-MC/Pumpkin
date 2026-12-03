//! Fabric JARs built for Minecraft 1.21.1 name Minecraft's classes and members in Fabric's
//! intermediary namespace (`net/minecraft/class_1799`, `method_7971`). The compiler and the host
//! know Mojang's names, so such a JAR is rewritten once, at install time, to Mojang's 1.21.1
//! names, which 26.3 mostly keeps.
//!
//! Intermediary names are unique tokens, so every string of a class file's constant pool, and of
//! its mixin configs, refmaps and access wideners, has them replaced as text. Nested JARs are
//! copied as they are.

use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
};

use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::Result;

/// Whether a JAR's manifest says Loom built it in the intermediary namespace.
pub fn is_intermediary(archive: &mut ZipArchive<impl Read + Seek>) -> bool {
    let Ok(entry) = archive.by_name("META-INF/MANIFEST.MF") else {
        return false;
    };
    let mut manifest = String::new();
    entry
        .take(64 * 1024)
        .read_to_string(&mut manifest)
        .is_ok_and(|_| {
            manifest
                .lines()
                .any(|line| line.trim_end() == "Fabric-Mapping-Namespace: intermediary")
        })
}

/// Intermediary token (`net/minecraft/class_1799`, `method_7971`, `field_8037`, `comp_349`) to
/// Mojang's name (`net/minecraft/world/item/ItemStack`, `split`, ...).
pub struct Names(HashMap<String, String>);

impl Names {
    /// Joins Fabric's intermediary mappings (tiny v2: official to intermediary) and Mojang's
    /// mappings (ProGuard: named to official) of the same version.
    pub fn load(tiny: &str, proguard: &str) -> Result<Self> {
        let mut classes = HashMap::new(); // official -> intermediary
        let mut members = HashMap::new(); // (official owner, official name, official desc)
        let mut owner = "";
        for line in tiny.lines().skip(1) {
            let fields: Vec<&str> = line.split('\t').collect();
            match fields.as_slice() {
                ["c", official, intermediary, ..] => {
                    classes.insert(*official, *intermediary);
                    owner = official;
                }
                ["", "m" | "f", desc, official, intermediary, ..] => {
                    members.insert((owner, *official, *desc), *intermediary);
                }
                _ => {}
            }
        }
        let mut obfuscated = HashMap::new(); // named class -> official
        let mut named_members = Vec::new();
        let mut named_owner = String::new();
        for line in proguard.lines().filter(|line| !line.starts_with('#')) {
            if let Some(member) = line.strip_prefix("    ") {
                named_members.push((named_owner.clone(), member));
            } else if let Some((named, official)) = line
                .strip_suffix(':')
                .and_then(|line| line.split_once(" -> "))
            {
                named_owner = named.replace('.', "/");
                obfuscated.insert(named_owner.clone(), official.replace('.', "/"));
            }
        }
        let mut names = HashMap::new();
        for (named, official) in &obfuscated {
            if let Some(intermediary) = classes.get(official.as_str()) {
                names.insert((*intermediary).to_owned(), named.clone());
            }
        }
        let official = |desc: &str| {
            remap_descriptor(desc, |class| {
                obfuscated
                    .get(class)
                    .cloned()
                    .unwrap_or_else(|| class.to_owned())
            })
        };
        for (owner, member) in named_members {
            let Some(official_owner) = obfuscated.get(&owner) else {
                continue;
            };
            let Some((signature, obf)) = member.rsplit_once(" -> ") else {
                return Err(format!("mapeo de Mojang incorrecto: {member}").into());
            };
            // `[start:end:]type name[(args)][:start:end]`, with line numbers only on methods.
            let signature = signature.trim_start_matches(|c: char| c.is_ascii_digit() || c == ':');
            let Some((kind, rest)) = signature.split_once(' ') else {
                return Err(format!("mapeo de Mojang incorrecto: {member}").into());
            };
            let rest = rest.split(':').next().unwrap_or(rest);
            let (name, desc) = match rest.split_once('(') {
                Some((name, args)) => {
                    let args = args.trim_end_matches(')');
                    let args: String = args
                        .split(',')
                        .filter(|arg| !arg.is_empty())
                        .map(java_descriptor)
                        .collect();
                    (name, format!("({args}){}", java_descriptor(kind)))
                }
                None => (rest, java_descriptor(kind)),
            };
            if let Some(intermediary) =
                members.get(&(official_owner.as_str(), obf, official(&desc).as_str()))
            {
                names.insert((*intermediary).to_owned(), name.to_owned());
            }
        }
        if names.is_empty() {
            return Err("los mapeos de intermediary y de Mojang no casan".into());
        }
        Ok(Self(names))
    }

    /// A text with every intermediary token replaced; `None` when it had none.
    fn rename(&self, text: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let mut copied = 0;
        let mut at = 0;
        while at < text.len() {
            let Some((end, name)) = self.token(text, at) else {
                at += 1;
                continue;
            };
            out.extend_from_slice(&text[copied..at]);
            out.extend_from_slice(name.as_bytes());
            copied = end;
            at = end;
        }
        if copied == 0 {
            return None;
        }
        out.extend_from_slice(&text[copied..]);
        Some(out)
    }

    /// The intermediary token at `at` and its Mojang name, with the end of the token.
    fn token(&self, text: &[u8], at: usize) -> Option<(usize, String)> {
        let rest = &text[at..];
        for (prefix, separator) in [
            (&b"net/minecraft/class_"[..], b'/'),
            (b"net.minecraft.class_", b'.'),
        ] {
            if rest.starts_with(prefix) {
                // `net/minecraft/class_1799$class_1800`: an inner class keeps its own entry.
                let mut end = digits(rest, prefix.len())?;
                while rest[end..].starts_with(b"$class_") {
                    end = digits(rest, end + 7)?;
                }
                let token = std::str::from_utf8(&rest[..end]).ok()?.replace('.', "/");
                let name = self.class(&token)?;
                let name = if separator == b'.' {
                    name.replace('/', ".")
                } else {
                    name
                };
                return Some((at + end, name));
            }
        }
        // A member token starts at a word boundary; a class one may follow a descriptor's `L`.
        if at > 0 && (text[at - 1].is_ascii_alphanumeric() || text[at - 1] == b'_') {
            return None;
        }
        for prefix in [&b"method_"[..], b"field_", b"comp_"] {
            if rest.starts_with(prefix) {
                let end = digits(rest, prefix.len())?;
                if rest
                    .get(end)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    return None;
                }
                let name = self.0.get(std::str::from_utf8(&rest[..end]).ok()?)?;
                return Some((at + end, name.clone()));
            }
        }
        None
    }

    /// The Mojang name of an intermediary class, from its outermost mapped part.
    fn class(&self, token: &str) -> Option<String> {
        let parts: Vec<&str> = token.split('$').collect();
        (1..=parts.len()).rev().find_map(|n| {
            let mapped = self.0.get(&parts[..n].join("$"))?;
            Some(
                [mapped.as_str()]
                    .into_iter()
                    .chain(parts[n..].iter().copied())
                    .collect::<Vec<_>>()
                    .join("$"),
            )
        })
    }
}

/// The end of the digits after `start`, which must be one at least.
fn digits(text: &[u8], start: usize) -> Option<usize> {
    let count = text[start..]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .count();
    (count > 0).then_some(start + count)
}

fn java_descriptor(java: &str) -> String {
    let dimensions = java.matches("[]").count();
    let base = java.trim_end_matches("[]");
    let base = match base {
        "void" => "V".to_owned(),
        "boolean" => "Z".to_owned(),
        "byte" => "B".to_owned(),
        "char" => "C".to_owned(),
        "short" => "S".to_owned(),
        "int" => "I".to_owned(),
        "long" => "J".to_owned(),
        "float" => "F".to_owned(),
        "double" => "D".to_owned(),
        class => format!("L{};", class.replace('.', "/")),
    };
    "[".repeat(dimensions) + &base
}

fn remap_descriptor(desc: &str, class: impl Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = desc;
    while let Some(start) = rest.find('L') {
        let Some(end) = rest[start..].find(';') else {
            break;
        };
        out.push_str(&rest[..=start]);
        out.push_str(&class(&rest[start + 1..start + end]));
        out.push(';');
        rest = &rest[start + end + 1..];
    }
    out + rest
}

/// A class file with the strings of its constant pool renamed.
fn remap_class(bytes: &[u8], names: &Names) -> Result<Vec<u8>> {
    let read_u16 = |at: usize| -> Result<usize> {
        Ok(usize::from(u16::from_be_bytes(
            bytes.get(at..at + 2).ok_or("clase truncada")?.try_into()?,
        )))
    };
    let count = read_u16(8)?;
    let mut out = bytes.get(..10).ok_or("clase truncada")?.to_vec();
    let (mut at, mut index) = (10, 1);
    while index < count {
        let tag = *bytes.get(at).ok_or("clase truncada")?;
        let size = match tag {
            1 => {
                let length = read_u16(at + 1)?;
                let text = bytes.get(at + 3..at + 3 + length).ok_or("clase truncada")?;
                let text = names.rename(text).unwrap_or_else(|| text.to_vec());
                out.push(1);
                out.extend_from_slice(&u16::try_from(text.len())?.to_be_bytes());
                out.extend_from_slice(&text);
                at += 3 + length;
                index += 1;
                continue;
            }
            7 | 8 | 16 | 19 | 20 => 3,
            15 => 4,
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => 5,
            5 | 6 => 9,
            _ => return Err(format!("constante de clase desconocida {tag}").into()),
        };
        out.extend_from_slice(bytes.get(at..at + size).ok_or("clase truncada")?);
        at += size;
        // Longs and doubles take two slots.
        index += if matches!(tag, 5 | 6) { 2 } else { 1 };
    }
    out.extend_from_slice(&bytes[at..]);
    Ok(out)
}

/// Writes `source` with Mojang's names to `target`.
pub fn remap_jar(source: &Path, target: &Path, names: &Names) -> Result<()> {
    const TEXT: [&str; 4] = [".json", ".accesswidener", ".classtweaker", ".mixins"];
    let mut archive = ZipArchive::new(crate::jar_reader::JarReader::open(source)?)?;
    let partial = target.with_extension(format!("jar.part-{}", std::process::id()));
    let mut writer = ZipWriter::new(File::create(&partial)?);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry.name().to_owned();
        if entry.is_dir() {
            writer.add_directory(name, options)?;
            continue;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        let bytes = if name.ends_with(".class") {
            remap_class(&bytes, names).map_err(|error| format!("{name}: {error}"))?
        } else if name == "META-INF/MANIFEST.MF" {
            String::from_utf8_lossy(&bytes)
                .replace(
                    "Fabric-Mapping-Namespace: intermediary",
                    "Fabric-Mapping-Namespace: named",
                )
                .into_bytes()
        } else if TEXT.iter().any(|suffix| name.ends_with(suffix)) {
            names.rename(&bytes).unwrap_or(bytes)
        } else {
            bytes
        };
        writer.start_file(name, options)?;
        writer.write_all(&bytes)?;
    }
    writer.finish()?;
    std::fs::rename(partial, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINY: &str = "tiny\t2\t0\tofficial\tintermediary\n\
        c\tcpe\tnet/minecraft/class_1799\n\
        \tm\t(I)Lcpe;\ta\tmethod_7971\n\
        \tf\tI\tb\tfield_8037\n\
        c\tcpe$a\tnet/minecraft/class_1799$class_9000\n";
    const MOJANG: &str = "# comment\n\
        net.minecraft.world.item.ItemStack -> cpe:\n    \
        int count -> b\n    \
        1:5:net.minecraft.world.item.ItemStack split(int):10:14 -> a\n\
        net.minecraft.world.item.ItemStack$Inner -> cpe$a:\n";

    #[test]
    fn renames_classes_members_and_inner_classes() {
        let names = Names::load(TINY, MOJANG).unwrap();
        let text = b"Lnet/minecraft/class_1799;method_7971(I)Lnet/minecraft/class_1799$class_9000; field_8037 net.minecraft.class_1799 method_1 xmethod_7971";
        let renamed = String::from_utf8(names.rename(text).unwrap()).unwrap();
        assert_eq!(
            renamed,
            "Lnet/minecraft/world/item/ItemStack;split(I)Lnet/minecraft/world/item/ItemStack$Inner; count net.minecraft.world.item.ItemStack method_1 xmethod_7971"
        );
        assert!(names.rename(b"no tokens here").is_none());
    }

    #[test]
    fn rewrites_a_class_constant_pool() {
        let names = Names::load(TINY, MOJANG).unwrap();
        // magic, version, 4 constants: Utf8 class name, Class #1, Long (two slots).
        let mut class = vec![0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 65, 0, 5];
        let name = b"net/minecraft/class_1799";
        class.push(1);
        class.extend_from_slice(&(name.len() as u16).to_be_bytes());
        class.extend_from_slice(name);
        class.extend_from_slice(&[7, 0, 1]);
        class.extend_from_slice(&[5, 0, 0, 0, 0, 0, 0, 0, 42]);
        class.extend_from_slice(&[0, 0x21]);
        let out = remap_class(&class, &names).unwrap();
        let expected = b"net/minecraft/world/item/ItemStack";
        assert_eq!(&out[13..13 + expected.len()], expected);
        assert_eq!(&out[out.len() - 2..], &[0, 0x21]);
        assert_eq!(out.len(), class.len() + expected.len() - name.len());
    }
}
