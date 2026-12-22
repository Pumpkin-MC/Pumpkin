//! Fabric API registry ID synchronization, in the format of 26.3 and in that of 1.21.1.

use std::collections::{BTreeMap, HashSet};

/// The IDs actually assigned by the server in one registry.
#[derive(Clone, Copy)]
pub struct Registry<'a> {
    pub key: &'a str,
    pub optional: bool,
    pub entries: &'a [(&'a str, u16)],
}

/// The registries Fabric API syncs in 1.21.1, each with its vanilla entries in raw ID order.
pub fn vanilla_1_21_1() -> Vec<(&'static str, Vec<&'static str>)> {
    include_str!("fabric_sync/1.21.1.txt")
        .split("# ")
        .filter_map(|registry| {
            let mut lines = registry.lines();
            Some((lines.next()?, lines.collect()))
        })
        .collect()
}

/// Encodes the body of `fabric:registry/sync`. The caller owns the packet framing.
pub fn encode(registries: &[Registry<'_>]) -> crate::Result<Vec<u8>> {
    body(registries, true)
}

/// The payloads of 1.21.1's `fabric:registry/sync/direct`: the body, which has no `optional`
/// flags, in parts of at most 1 MiB, then the empty one that ends it.
pub fn encode_direct(registries: &[Registry<'_>]) -> crate::Result<Vec<Box<[u8]>>> {
    let body = body(registries, false)?;
    let parts = body.chunks(1 << 20).chain([&[][..]]);
    Ok(parts.map(Box::from).collect())
}

fn body(registries: &[Registry<'_>], with_optional: bool) -> crate::Result<Vec<u8>> {
    let mut groups = BTreeMap::<_, BTreeMap<_, _>>::new();
    for registry in registries {
        let (namespace, path) = split_key(registry.key)?;
        if groups
            .entry(namespace)
            .or_default()
            .insert(path, registry)
            .is_some()
        {
            return Err(format!("Duplicate Fabric registry {}", registry.key).into());
        }
    }

    let mut bytes = Vec::new();
    varint(&mut bytes, groups.len() as u32);
    for (namespace, registries) in groups {
        string(&mut bytes, namespace);
        varint(&mut bytes, registries.len() as u32);
        for (path, registry) in registries {
            string(&mut bytes, path);
            if with_optional {
                bytes.push(u8::from(registry.optional));
            }
            encode_entries(&mut bytes, registry)?;
        }
    }
    Ok(bytes)
}

fn encode_entries(bytes: &mut Vec<u8>, registry: &Registry<'_>) -> crate::Result<()> {
    let mut groups = BTreeMap::<_, BTreeMap<_, _>>::new();
    let mut ids = HashSet::with_capacity(registry.entries.len());
    for &(key, id) in registry.entries {
        let (namespace, path) = split_key(key)?;
        if !ids.insert(id)
            || groups
                .entry(namespace)
                .or_default()
                .insert(path, id)
                .is_some()
        {
            return Err(format!(
                "Duplicate Fabric entry {key} or raw ID {id} in {}",
                registry.key
            )
            .into());
        }
    }

    varint(bytes, groups.len() as u32);
    let mut last_id = 0;
    for (namespace, entries) in groups {
        string(bytes, namespace);
        let mut sorted: Vec<_> = entries.into_iter().collect();
        sorted.sort_unstable_by_key(|(_, id)| *id);
        let runs = sorted.chunk_by(|left, right| left.1.checked_add(1) == Some(right.1));
        varint(bytes, runs.clone().count() as u32);
        for run in runs {
            let delta = i32::from(run[0].1) - i32::from(last_id);
            varint(bytes, delta as u32);
            varint(bytes, run.len() as u32);
            for &(path, id) in run {
                string(bytes, path);
                last_id = id;
            }
        }
    }
    Ok(())
}

fn split_key(key: &str) -> crate::Result<(&str, &str)> {
    let (namespace, path) = key.split_once(':').unwrap_or_default();
    let common =
        |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte);
    if namespace.is_empty()
        || namespace.len() > 32767
        || !namespace.bytes().all(common)
        || path.is_empty()
        || path.len() > 32767
        || !path.bytes().all(|byte| common(byte) || byte == b'/')
    {
        return Err(format!("Invalid Fabric registry identifier {key:?}").into());
    }
    // Fabric encodes the default namespace as an empty string.
    Ok((
        if namespace == "minecraft" {
            ""
        } else {
            namespace
        },
        path,
    ))
}

fn string(bytes: &mut Vec<u8>, value: &str) {
    varint(bytes, value.len() as u32);
    bytes.extend_from_slice(value.as_bytes());
}

fn varint(bytes: &mut Vec<u8>, mut value: u32) {
    while value >= 128 {
        bytes.push((value as u8 & 127) | 128);
        value >>= 7;
    }
    bytes.push(value as u8);
}

#[cfg(test)]
mod tests {
    use super::{Registry, encode, encode_direct, vanilla_1_21_1};

    #[test]
    fn encodes_groups_and_signed_raw_id_deltas() {
        let payload = encode(&[Registry {
            key: "minecraft:item",
            optional: true,
            entries: &[
                ("minecraft:c", 8),
                ("sample:x", 3),
                ("minecraft:b", 2),
                ("minecraft:a", 1),
            ],
        }])
        .unwrap();
        assert_eq!(
            payload,
            b"\x01\x00\x01\x04item\x01\x02\x00\x02\x01\x02\x01a\x01b\x06\x01\x01c\x06sample\x01\xfb\xff\xff\xff\x0f\x01\x01x"
        );
    }

    #[test]
    fn encodes_1_21_1_without_flags_and_ends_with_an_empty_part() {
        let parts = encode_direct(&[Registry {
            key: "minecraft:item",
            optional: false,
            entries: &[("minecraft:a", 0), ("sample:x", 1)],
        }])
        .unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(
            *parts[0],
            *b"\x01\x00\x01\x04item\x02\x00\x01\x00\x01\x01a\x06sample\x01\x01\x01\x01x"
        );
        assert!(parts[1].is_empty());
    }

    #[test]
    fn lists_the_vanilla_entries_of_1_21_1() {
        let registries = vanilla_1_21_1();
        assert_eq!(registries.len(), 25);
        let of = |key| &registries.iter().find(|(name, _)| *name == key).unwrap().1;
        assert_eq!(of("minecraft:block").len(), 1060);
        assert_eq!(of("minecraft:item").len(), 1333);
        assert_eq!(of("minecraft:block")[1], "minecraft:stone");
    }

    #[test]
    fn rejects_ambiguous_registries_and_entries() {
        for entries in [
            [("minecraft:a", 0), ("minecraft:a", 1)],
            [("minecraft:a", 0), ("sample:b", 0)],
            [("minecraft:a", 0), ("bad path", 1)],
        ] {
            assert!(
                encode(&[Registry {
                    key: "minecraft:item",
                    optional: false,
                    entries: &entries,
                }])
                .is_err()
            );
        }
        let registry = Registry {
            key: "minecraft:item",
            optional: false,
            entries: &[],
        };
        assert!(encode(&[registry, registry]).is_err());
    }
}
