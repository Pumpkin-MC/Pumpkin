use super::{Event, ResolvedEvent, projection::resolve_event};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

// The enum index is the discriminant. Only store a method placement when the
// published resource differs from enum order, so new cases need just one entry.
#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Entry {
    Case(String),
    Placed { case: String, methods_after: String },
}

impl Entry {
    fn case(&self) -> &str {
        match self {
            Self::Case(case) | Self::Placed { case, .. } => case,
        }
    }
}

pub(super) fn method_order<'a, 'core>(
    events: &'a [ResolvedEvent<'core>],
    lock: &[Entry],
) -> Result<Vec<&'a ResolvedEvent<'core>>, String> {
    let mut methods: Vec<_> = events.iter().collect();
    for entry in lock {
        if let Entry::Placed {
            case,
            methods_after,
        } = entry
        {
            let from = methods
                .iter()
                .position(|e| &e.case == case)
                .ok_or_else(|| format!("unknown method {case}"))?;
            let event = methods.remove(from);
            let after = methods
                .iter()
                .position(|e| &e.case == methods_after)
                .ok_or_else(|| format!("invalid method anchor {methods_after} for {case}"))?;
            methods.insert(after + 1, event);
        }
    }
    Ok(methods)
}

pub(super) fn read_lock(path: &Path) -> Result<Vec<Entry>, String> {
    let source = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&source).map_err(|e| format!("{}: {e}", path.display()))
}

// A shortened lock must not turn published discriminants into sorted additions.
pub(super) fn verify_prefix(lock: &[Entry], published: &str) -> Result<(), String> {
    use sha2::{Digest, Sha256};

    #[derive(Deserialize)]
    struct Prefix {
        entries: usize,
        sha256: String,
    }

    let prefix: Prefix = serde_json::from_str(published).map_err(|e| e.to_string())?;
    let entries = lock
        .get(..prefix.entries)
        .ok_or("truncated published event ABI lock")?;
    let bytes = serde_json::to_vec(entries).map_err(|e| e.to_string())?;
    if hex::encode(Sha256::digest(bytes)) != prefix.sha256 {
        return Err("published event ABI order or method placement changed".into());
    }
    Ok(())
}

pub(super) fn resolve_with_lock<'a>(
    events: &'a BTreeMap<String, Event>,
    path: &Path,
    mut locked: Vec<Entry>,
) -> Result<Vec<ResolvedEvent<'a>>, String> {
    let ordered = resolve(events, &locked)?;
    if ordered.len() > locked.len() {
        locked.extend(
            ordered[locked.len()..]
                .iter()
                .map(|e| Entry::Case(e.case.clone())),
        );
        let mut json = serde_json::to_string_pretty(&locked).map_err(|e| e.to_string())?;
        json.push('\n');
        crate::output::write_changed(path, json.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(ordered)
}

pub(super) fn resolve<'a>(
    events: &'a BTreeMap<String, Event>,
    locked: &[Entry],
) -> Result<Vec<ResolvedEvent<'a>>, String> {
    if locked.is_empty() {
        return Err("empty ABI lock would renumber all events".into());
    }
    let mut pending = BTreeMap::new();
    for (name, core) in events {
        let event = resolve_event(name, core).map_err(|e| format!("{name}: {e}"))?;
        if pending.insert(event.case.clone(), event).is_some() {
            return Err(format!("duplicate event case for {name}"));
        }
    }
    let mut ordered = Vec::with_capacity(events.len());
    for entry in locked {
        let case = entry.case();
        ordered.push(
            pending
                .remove(case)
                .ok_or_else(|| format!("missing or duplicate locked event {case}"))?,
        );
    }
    ordered.extend(pending.into_values());
    Ok(ordered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events;

    #[test]
    fn published_order_survives_only_suffix_additions() {
        let mut lock = crate::CURRENT.read_lock().unwrap();
        let published = crate::CURRENT.published;
        lock.push(Entry::Case("extra".into()));
        verify_prefix(&lock, published).unwrap();
        lock.swap(0, 1);
        assert!(verify_prefix(&lock, published).is_err());
        assert!(
            verify_prefix(&lock[..1], published)
                .unwrap_err()
                .contains("truncated")
        );
    }

    #[test]
    fn new_discriminants_are_append_only() {
        let mut events = events::collect().unwrap();
        events.retain(|name, _| {
            matches!(
                name.as_str(),
                "PlayerJoinEvent" | "PlayerLeaveEvent" | "BlockBreakEvent"
            )
        });
        let path = std::env::temp_dir().join(format!("pumpkin-events-{}.lock", std::process::id()));
        fs::write(
            &path,
            r#"[{"case":"player-leave","methods_after":"player-join"},"player-join"]"#,
        )
        .unwrap();
        let ordered = resolve_with_lock(&events, &path, read_lock(&path).unwrap()).unwrap();
        let cases: Vec<_> = ordered.iter().map(|e| e.case.as_str()).collect();
        assert_eq!(cases, ["player-leave", "player-join", "block-break"]);
        let saved = fs::read_to_string(&path).unwrap();
        let persisted = read_lock(&path).unwrap();
        let methods = method_order(&ordered, &persisted).unwrap();
        assert_eq!(
            methods.iter().map(|e| e.case.as_str()).collect::<Vec<_>>(),
            ["player-join", "player-leave", "block-break"]
        );
        resolve_with_lock(&events, &path, read_lock(&path).unwrap()).unwrap();
        events.remove("BlockBreakEvent");
        assert!(
            resolve_with_lock(&events, &path, read_lock(&path).unwrap())
                .unwrap_err()
                .contains("block-break")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        fs::remove_file(path).unwrap();
        assert!(
            resolve(
                &events,
                &[
                    Entry::Case("player-join".into()),
                    Entry::Case("player-join".into())
                ],
            )
            .is_err()
        );
    }
}
