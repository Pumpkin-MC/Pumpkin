//! Structure tags from the installed JARs, resolved before generation starts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use pumpkin_data::structures::StructureKeys;
use pumpkin_data::tag::{RegistryKey, get_tag_values};
use pumpkin_hybrid_compat::{Result, worldgen::TagDefinition};

fn qualified(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

type Definitions<'a> = BTreeMap<String, Vec<(&'a Path, &'a str, bool)>>;

fn resolve(
    name: &str,
    definitions: &Definitions<'_>,
    structures: &BTreeSet<String>,
    visiting: &mut Vec<String>,
    resolved: &mut BTreeMap<String, Vec<String>>,
) -> Result<()> {
    if resolved.contains_key(name) {
        return Ok(());
    }
    if visiting.iter().any(|seen| seen == name) || visiting.len() == 64 {
        return Err(format!("etiqueta #{name}: ciclo o demasiadas referencias anidadas").into());
    }
    visiting.push(name.to_owned());
    let mut members = Vec::new();
    let mut push = |member: String| {
        if !members.contains(&member) {
            members.push(member);
        }
    };
    for &(jar, entry, required) in &definitions[name] {
        let found = if let Some(reference) = entry.strip_prefix('#') {
            let reference = qualified(reference);
            if definitions.contains_key(&reference) {
                resolve(&reference, definitions, structures, visiting, resolved)?;
                resolved[&reference].iter().cloned().for_each(&mut push);
                true
            } else if let Some(names) = get_tag_values(RegistryKey::WorldgenStructure, &reference) {
                names.iter().map(|name| qualified(name)).for_each(&mut push);
                true
            } else {
                false
            }
        } else {
            let id = qualified(entry);
            let known = structures.contains(&id)
                || StructureKeys::from_name(&id)
                    .is_some_and(|key| !matches!(key, StructureKeys::Dynamic(_)));
            if known {
                push(id);
            }
            known
        };
        if !found && required {
            return Err(format!("{}: etiqueta #{name} requiere {entry}", jar.display()).into());
        }
    }
    visiting.pop();
    resolved.insert(name.to_owned(), members);
    Ok(())
}

/// Resolves the tags against vanilla structures, the JAR structures and other tags, and
/// publishes them for the lookups that read structure tags.
pub(super) fn install(
    jars: Vec<(PathBuf, Vec<TagDefinition>)>,
    structures: &BTreeSet<String>,
) -> Result<()> {
    let mut definitions: Definitions<'_> = BTreeMap::new();
    for (jar, tags) in &jars {
        for tag in tags {
            definitions
                .entry(tag.name.clone())
                .or_default()
                .extend(tag.values.iter().map(|value| {
                    let (id, required) = value.parts();
                    (jar.as_path(), id, required)
                }));
        }
    }
    if definitions.is_empty() {
        return Ok(());
    }
    let mut resolved = BTreeMap::new();
    let mut visiting = Vec::new();
    let names: Vec<String> = definitions.keys().cloned().collect();
    for name in &names {
        resolve(name, &definitions, structures, &mut visiting, &mut resolved)?;
    }
    println!("Etiquetas de estructuras Fabric: {}", resolved.len());
    pumpkin_data::structure_tags::install(resolved).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(name: &str, document: &str) -> TagDefinition {
        let mut definition: TagDefinition = serde_json::from_str(document).unwrap();
        definition.name = name.to_owned();
        definition
    }

    #[test]
    fn rejects_unknown_required_members() {
        let structures = BTreeSet::from(["example:hut".to_owned()]);
        let jars = vec![(
            PathBuf::from("bad.jar"),
            vec![tag("example:huts", r#"{"values":["example:castle"]}"#)],
        )];
        let mut definitions: Definitions<'_> = BTreeMap::new();
        for (jar, tags) in &jars {
            for tag in tags {
                definitions
                    .entry(tag.name.clone())
                    .or_default()
                    .extend(tag.values.iter().map(|value| {
                        let (id, required) = value.parts();
                        (jar.as_path(), id, required)
                    }));
            }
        }
        let error = resolve(
            "example:huts",
            &definitions,
            &structures,
            &mut Vec::new(),
            &mut BTreeMap::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("bad.jar") && error.contains("example:castle"),
            "{error}"
        );
    }

    #[test]
    fn expands_vanilla_and_jar_references() {
        let structures = BTreeSet::from(["example:hut".to_owned()]);
        let jars = vec![(
            PathBuf::from("a.jar"),
            vec![
                tag(
                    "example:all",
                    r##"{"values":["#example:huts","#minecraft:village","igloo"]}"##,
                ),
                tag(
                    "example:huts",
                    r#"{"values":["example:hut",{"id":"example:gone","required":false}]}"#,
                ),
            ],
        )];
        let mut definitions: Definitions<'_> = BTreeMap::new();
        for (jar, tags) in &jars {
            for tag in tags {
                definitions
                    .entry(tag.name.clone())
                    .or_default()
                    .extend(tag.values.iter().map(|value| {
                        let (id, required) = value.parts();
                        (jar.as_path(), id, required)
                    }));
            }
        }
        let mut resolved = BTreeMap::new();
        resolve(
            "example:all",
            &definitions,
            &structures,
            &mut Vec::new(),
            &mut resolved,
        )
        .unwrap();
        let all = &resolved["example:all"];
        assert!(all.contains(&"example:hut".to_owned()));
        assert!(all.contains(&"minecraft:village_plains".to_owned()));
        assert!(all.contains(&"minecraft:igloo".to_owned()));
        assert!(!all.iter().any(|name| name == "example:gone"));
    }
}
