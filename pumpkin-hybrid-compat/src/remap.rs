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

pub mod official;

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

/// A member of a version's Mojang mappings with its intermediary token.
struct Member {
    token: String,
    owner: String,
    name: String,
    descriptor: String,
}

/// One version's names: each intermediary class's Mojang name, and its members.
struct Version {
    classes: HashMap<String, String>,
    members: Vec<Member>,
}

impl Version {
    /// See `Names::load`.
    fn load(tiny: &str, proguard: &str) -> Result<Self> {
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
        let mut found = Vec::new();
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
                found.push(Member {
                    token: (*intermediary).to_owned(),
                    owner,
                    name: name.to_owned(),
                    descriptor: desc,
                });
            }
        }
        if names.is_empty() || found.is_empty() {
            return Err("los mapeos de intermediary y de Mojang no casan".into());
        }
        Ok(Self {
            classes: names,
            members: found,
        })
    }
}

/// Minecraft's type hierarchy, by Mojang's names: each class's superclass and interfaces, read
/// from the version's server JAR (the one its bundler nests). Its classes are obfuscated, so
/// Mojang's mappings of the version name them; a class without a mapping keeps its name.
/// As TSV: `class superclass interface…` per line.
pub fn hierarchy_tsv(server: &Path, proguard: &str) -> Result<String> {
    let mut named = HashMap::new(); // official -> named
    for line in proguard.lines().filter(|line| !line.starts_with('#') && !line.starts_with(' ')) {
        if let Some((name, official)) = line.strip_suffix(':').and_then(|line| line.split_once(" -> ")) {
            named.insert(official.replace('.', "/"), name.replace('.', "/"));
        }
    }
    let rename = |name: &str| named.get(name).cloned().unwrap_or_else(|| name.to_owned());
    let mut bundler = ZipArchive::new(File::open(server)?)?;
    let inner = (0..bundler.len())
        .filter_map(|at| bundler.by_index(at).ok().map(|entry| entry.name().to_owned()))
        .find(|name| name.starts_with("META-INF/versions/") && name.ends_with(".jar"));
    let mut bytes = Vec::new();
    let mut archive = match inner {
        Some(inner) => {
            bundler.by_name(&inner)?.read_to_end(&mut bytes)?;
            ZipArchive::new(std::io::Cursor::new(bytes))?
        }
        None => {
            std::fs::File::open(server)?.read_to_end(&mut bytes)?;
            ZipArchive::new(std::io::Cursor::new(bytes))?
        }
    };
    let mut rows = Vec::new();
    for at in 0..archive.len() {
        let mut entry = archive.by_index(at)?;
        if !entry.name().ends_with(".class") {
            continue;
        }
        let mut class = Vec::new();
        entry.read_to_end(&mut class)?;
        let Ok(parsed) = cafebabe::parse_class(&class) else {
            continue;
        };
        let name = rename(&parsed.this_class);
        if !name.starts_with("net/minecraft/") && !name.starts_with("com/mojang/") {
            continue;
        }
        let mut row = vec![name, parsed.super_class.as_deref().map_or_else(String::new, |parent| rename(parent))];
        row.extend(parsed.interfaces.iter().map(|interface| rename(interface)));
        rows.push(row.join("\t"));
    }
    rows.sort();
    Ok(rows.into_iter().map(|row| row + "\n").collect())
}

/// The Mojang names of an older version mapped to those of a newer one, joined by Fabric's
/// intermediary tokens, which stay the same across versions: `ResourceLocation` of 1.21.1 is
/// `Identifier` of 1.21.11. Only the names that changed are kept.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ApiBridge {
    classes: HashMap<String, String>,
    /// (old owner, old name, old descriptor) to the new name.
    members: HashMap<(String, String, String), String>,
}

impl ApiBridge {
    /// From the intermediary and Mojang mappings of the old version and of the new one.
    pub fn load(old: (&str, &str), new: (&str, &str)) -> Result<Self> {
        let (old, new) = (Version::load(old.0, old.1)?, Version::load(new.0, new.1)?);
        let classes = old
            .classes
            .iter()
            .filter_map(|(token, name)| {
                let renamed = new.classes.get(token)?;
                (renamed != name).then(|| (name.clone(), renamed.clone()))
            })
            .collect();
        let new_members: HashMap<&str, &str> = new
            .members
            .iter()
            .map(|member| (member.token.as_str(), member.name.as_str()))
            .collect();
        let members = old
            .members
            .into_iter()
            .filter_map(|member| {
                let renamed = *new_members.get(member.token.as_str())?;
                (renamed != member.name).then(|| {
                    (
                        (member.owner, member.name, member.descriptor),
                        renamed.to_owned(),
                    )
                })
            })
            .collect();
        Ok(Self { classes, members })
    }

    /// The new names of an old member: owner, name and descriptor.
    pub fn member(&self, owner: &str, name: &str, descriptor: &str) -> (String, String, String) {
        let renamed = self
            .members
            .get(&(owner.to_owned(), name.to_owned(), descriptor.to_owned()))
            .map_or(name, String::as_str);
        (
            self.class(owner),
            renamed.to_owned(),
            remap_descriptor(descriptor, |class| self.class(class)),
        )
    }

    /// A host slot of old code (`general_host`): a method, or a field's `get.`, `set.` or
    /// `static.` access, whose descriptor is `()T` or `(T)V`.
    pub fn slot(&self, owner: &str, name: &str, descriptor: &str) -> (String, String, String) {
        for prefix in ["get.", "set.", "static."] {
            let Some(field) = name.strip_prefix(prefix) else {
                continue;
            };
            let (parameters, returned) = descriptor
                .strip_prefix('(')
                .and_then(|rest| rest.split_once(')'))
                .unwrap_or_default();
            let field_type = if prefix == "set." { parameters } else { returned };
            let (owner, renamed, _) = self.member(owner, field, field_type);
            return (
                owner,
                format!("{prefix}{renamed}"),
                remap_descriptor(descriptor, |class| self.class(class)),
            );
        }
        self.member(owner, name, descriptor)
    }

    /// The new name of an old class, inner classes through their outer one.
    pub fn class(&self, name: &str) -> String {
        if let Some(renamed) = self.classes.get(name) {
            return renamed.clone();
        }
        match name.rsplit_once('$') {
            Some((outer, inner)) if self.classes.contains_key(outer) => {
                format!("{}${inner}", self.classes[outer])
            }
            _ => name.to_owned(),
        }
    }

    /// As TSV: `c old new` per class and `m owner name descriptor new` per member.
    pub fn to_tsv(&self) -> String {
        let mut rows: Vec<String> = self
            .classes
            .iter()
            .map(|(old, new)| format!("c\t{old}\t{new}"))
            .chain(
                self.members
                    .iter()
                    .map(|((owner, name, desc), new)| format!("m\t{owner}\t{name}\t{desc}\t{new}")),
            )
            .collect();
        rows.sort();
        rows.into_iter().map(|row| row + "\n").collect()
    }

    pub fn from_tsv(text: &str) -> Result<Self> {
        let mut bridge = Self::default();
        for line in text.lines() {
            match line.split('\t').collect::<Vec<_>>().as_slice() {
                ["c", old, new] => {
                    bridge.classes.insert((*old).to_owned(), (*new).to_owned());
                }
                ["m", owner, name, desc, new] => {
                    bridge.members.insert(
                        ((*owner).to_owned(), (*name).to_owned(), (*desc).to_owned()),
                        (*new).to_owned(),
                    );
                }
                _ => return Err(format!("fila de API incorrecta: {line}").into()),
            }
        }
        Ok(bridge)
    }
}

impl Names {
    /// Joins Fabric's intermediary mappings (tiny v2: official to intermediary) and Mojang's
    /// mappings (ProGuard: named to official) of the same version.
    pub fn load(tiny: &str, proguard: &str) -> Result<Self> {
        let version = Version::load(tiny, proguard)?;
        let mut names = version.classes;
        names.extend(
            version
                .members
                .into_iter()
                .map(|member| (member.token, member.name)),
        );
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
    fn bridges_renamed_classes_and_members() {
        let newer = "# comment\n\
            net.minecraft.world.item.Stack -> zz:\n    \
            int count -> q\n    \
            1:5:net.minecraft.world.item.Stack take(int):10:14 -> r\n\
            net.minecraft.world.item.Stack$Inner -> zz$a:\n";
        let newer_tiny = "tiny\t2\t0\tofficial\tintermediary\n\
            c\tzz\tnet/minecraft/class_1799\n\
            \tm\t(I)Lzz;\tr\tmethod_7971\n\
            \tf\tI\tq\tfield_8037\n\
            c\tzz$a\tnet/minecraft/class_1799$class_9000\n";
        let bridge = ApiBridge::load((TINY, MOJANG), (newer_tiny, newer)).unwrap();
        let old = "net/minecraft/world/item/ItemStack";
        assert_eq!(
            bridge.member(old, "split", "(I)Lnet/minecraft/world/item/ItemStack;"),
            (
                "net/minecraft/world/item/Stack".to_owned(),
                "take".to_owned(),
                "(I)Lnet/minecraft/world/item/Stack;".to_owned()
            )
        );
        assert_eq!(bridge.member(old, "count", "I").1, "count");
        assert_eq!(bridge.slot(old, "get.count", "()I").1, "get.count");
        assert_eq!(
            bridge.slot(old, "static.EMPTY", "()Lnet/minecraft/world/item/ItemStack;"),
            (
                "net/minecraft/world/item/Stack".to_owned(),
                "static.EMPTY".to_owned(),
                "()Lnet/minecraft/world/item/Stack;".to_owned()
            )
        );
        assert_eq!(bridge.class("net/minecraft/world/item/ItemStack$Inner"), "net/minecraft/world/item/Stack$Inner");
        assert_eq!(bridge.class("java/lang/String"), "java/lang/String");
        assert_eq!(ApiBridge::from_tsv(&bridge.to_tsv()).unwrap(), bridge);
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
