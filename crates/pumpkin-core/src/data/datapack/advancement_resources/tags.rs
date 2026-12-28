use super::{Resources, read_resource, resource_identity};
use pumpkin_util::identifier::Identifier;
use serde_json::Value;
use std::collections::BTreeMap;

type TagKey = (String, Identifier);
type TagValue = (Identifier, bool, bool);

fn insert_bounded(
    values: &mut indexmap::IndexSet<Identifier>,
    member: &Identifier,
    expanded_members: usize,
    max_members: usize,
) -> Result<(), String> {
    if !values.contains(member) {
        if expanded_members + values.len() >= max_members {
            return Err("Expanded tag membership exceeds snapshot budget".to_owned());
        }
        values.insert(member.clone());
    }
    Ok(())
}

pub(super) fn prepare(
    resources: &Resources,
    context: &mut super::super::definition_codec::DefinitionCodecContext,
) -> Result<BTreeMap<(String, Identifier), Vec<Identifier>>, String> {
    let pending = load_entries(resources)?;
    let mut dependencies = BTreeMap::<TagKey, indexmap::IndexSet<TagKey>>::new();
    // DependencySorter adds required edges first, then optional edges that do not create cycles.
    for required in [true, false] {
        for (key, entries) in &pending {
            for (id, tag, entry_required) in entries {
                if !tag || *entry_required != required {
                    continue;
                }
                let dependency = (key.0.clone(), id.clone());
                let mut frontier = vec![dependency.clone()];
                let mut visited = std::collections::BTreeSet::new();
                let mut cyclic = false;
                while let Some(node) = frontier.pop() {
                    if &node == key {
                        cyclic = true;
                        break;
                    }
                    if visited.insert(node.clone())
                        && let Some(edges) = dependencies.get(&node)
                    {
                        frontier.extend(edges.iter().cloned());
                    }
                }
                if !cyclic {
                    dependencies
                        .entry(key.clone())
                        .or_default()
                        .insert(dependency);
                }
            }
        }
    }
    let mut resolved = BTreeMap::<TagKey, indexmap::IndexSet<Identifier>>::new();
    let mut expanded_members = 0usize;
    let max_members =
        super::MAX_ADVANCEMENT_SNAPSHOT_BYTES / (3 * std::mem::size_of::<Identifier>());
    let mut visited = std::collections::BTreeSet::new();
    for key in pending.keys() {
        let mut frontier = vec![(key.clone(), false)];
        while let Some((key, ready)) = frontier.pop() {
            if !ready {
                if visited.insert(key.clone()) {
                    frontier.push((key.clone(), true));
                    if let Some(edges) = dependencies.get(&key) {
                        frontier.extend(edges.iter().rev().map(|edge| (edge.clone(), false)));
                    }
                }
                continue;
            }
            let Some(entries) = pending.get(&key) else {
                continue;
            };
            let mut values = indexmap::IndexSet::new();
            let mut valid = true;
            for (id, tag, required) in entries {
                if *tag {
                    if let Some(nested) = resolved.get(&(key.0.clone(), id.clone())) {
                        for member in nested {
                            insert_bounded(&mut values, member, expanded_members, max_members)?;
                        }
                    } else if *required {
                        valid = false;
                    }
                } else if context.contains(&key.0, id) {
                    insert_bounded(&mut values, id, expanded_members, max_members)?;
                } else if *required {
                    valid = false;
                }
            }
            if valid {
                expanded_members += values.len();
                resolved.insert(key, values);
            } else {
                tracing::error!(
                    "Couldn't load tag {} in {}: missing required references or cycle",
                    key.1,
                    key.0
                );
            }
        }
    }
    for ((registry, id), values) in &resolved {
        context.insert_tag(
            registry.clone(),
            id.clone(),
            values.iter().cloned().collect(),
        );
    }
    Ok(resolved
        .into_iter()
        .map(|(key, values)| (key, values.into_iter().collect()))
        .collect())
}

fn load_entries(resources: &Resources) -> Result<BTreeMap<TagKey, Vec<TagValue>>, String> {
    let mut pending = BTreeMap::<TagKey, Vec<TagValue>>::new();
    let mut total_bytes = 0;
    for (path, stack) in resources {
        let Some(tag_path) = path.path().strip_prefix("tags/") else {
            continue;
        };
        let tag_path = Identifier::new(path.namespace().to_owned(), tag_path.to_owned())
            .map_err(|error| error.to_string())?;
        let Some(key) = resource_identity(&tag_path)? else {
            continue;
        };
        let mut entries = Vec::new();
        let mut valid = false;
        for resource in stack {
            let json = read_resource(path, resource, &mut total_bytes)?;
            let parsed = (|| -> Result<(), String> {
                let value: Value =
                    serde_json::from_str(&json).map_err(|error| error.to_string())?;
                let object = value.as_object().ok_or("Expected a tag object")?;
                let replace = object
                    .get("replace")
                    .filter(|value| !value.is_null())
                    .map_or(Ok(false), |replace| {
                        replace.as_bool().ok_or("Expected boolean replace")
                    })?;
                let mut additions = Vec::new();
                for entry in object
                    .get("values")
                    .and_then(Value::as_array)
                    .ok_or("Expected tag values list")?
                {
                    let (name, required) = if let Some(name) = entry.as_str() {
                        (name, true)
                    } else {
                        let name = entry
                            .get("id")
                            .and_then(Value::as_str)
                            .ok_or("Expected tag entry id")?;
                        let required = entry
                            .get("required")
                            .filter(|value| !value.is_null())
                            .map_or(Ok(true), |value| {
                                value.as_bool().ok_or("Expected boolean required")
                            })?;
                        (name, required)
                    };
                    let tag = name.starts_with('#');
                    additions.push((
                        Identifier::parse(name.strip_prefix('#').unwrap_or(name))
                            .map_err(|error| error.to_string())?,
                        tag,
                        required,
                    ));
                }
                if replace {
                    entries.clear();
                }
                entries.extend(additions);
                Ok(())
            })();
            if let Err(error) = parsed {
                tracing::error!("Couldn't read tag {path} from {}: {error}", resource.pack);
            } else {
                valid = true;
            }
        }
        if valid {
            pending.insert(key, entries);
        }
    }
    Ok(pending)
}
