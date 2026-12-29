use super::*;
use crate::CURRENT as CONTRACT;
use crate::events::{self, Writeback};
use wit_encoder::{InterfaceItem, PackageItem, TypeDefKind};

fn resolve(events: &BTreeMap<String, Event>) -> Result<Vec<ResolvedEvent<'_>>, String> {
    let locked = CONTRACT.read_lock().unwrap();
    assert_eq!(
        events.len(),
        locked.len(),
        "update abi.lock with event-wit-sync"
    );
    CONTRACT.resolve(events)
}

#[test]
fn matches_published_event_types_and_records() {
    let events = events::collect().unwrap();
    let resolved = resolve(&events).unwrap();
    let mut parser = wit_parser::Resolve::default();
    parser.push_dir(CONTRACT.wit_dir()).unwrap();
    let packages = wit_encoder::packages_from_parsed(&parser);
    // Pin the pre-generation event interface independently of the tracked output.
    // This digest excludes documentation and declaration layout, but includes ABI order.
    use sha2::{Digest, Sha256};
    let interface = event_interface(&packages);
    let digest = Sha256::digest(serde_json::to_vec(interface).unwrap());
    let expected =
        std::fs::read_to_string(std::path::Path::new(CONTRACT.lock).with_file_name("event.sha256"))
            .unwrap();
    assert_eq!(
        hex::encode(digest),
        expected.trim(),
        "review the public event ABI before updating the baseline"
    );
    let definitions = event_definitions(&packages);
    let TypeDefKind::Enum(cases) = definitions["event-type"] else {
        panic!("expected event-type enum")
    };
    assert_eq!(cases.cases().len(), resolved.len());
    for (case, event) in cases.cases().iter().zip(&resolved) {
        assert_eq!(case.name().raw_name(), event.case);
        let TypeDefKind::Record(record) = definitions[event.record.as_str()] else {
            panic!("expected record {}", event.record)
        };
        assert_eq!(record.fields().len(), event.fields.len(), "{}", event.case);
        for (expected, actual) in record.fields().iter().zip(&event.fields) {
            assert_eq!(expected.name().raw_name(), actual.name, "{}", event.case);
            assert_eq!(
                expected.type_(),
                &actual.ty,
                "{}.{}",
                event.case,
                actual.name
            );
        }
    }
}

#[test]
fn projections_and_writeback() {
    let events = events::collect().unwrap();
    let resolved = resolve(&events).unwrap();
    let event = |name: &str| resolved.iter().find(|e| e.case == name).unwrap();
    let field = |name: &str, key: &str| event(name).fields.iter().find(|f| f.name == key).unwrap();
    assert_eq!(
        event("block-damage-abort").core.writeback,
        Writeback::Only(vec![])
    );
    assert!(!field("player-transfer", "player").writable);
    assert!(field("player-transfer", "host").writable);
    assert!(field("player-transfer", "cancelled").writable);
    assert_eq!(
        field("prepare-item-enchant", "offers").sources,
        ["level_requirements", "enchantment_id", "enchantment_level"]
    );
    assert_eq!(field("chunk-load", "chunk-x").sources, ["chunk"]);
    assert_eq!(field("chunk-load", "chunk-z").sources, ["chunk"]);
    assert!(!field("chunk-unload", "chunk-z").writable);
    assert_eq!(
        field("packet-received", "packet").sources,
        ["player", "packet_id", "payload"]
    );
    assert!(!field("packet-received", "packet").writable);
    assert!(field("packet-received", "raw-payload").writable);
    assert_eq!(
        event("block-damage").defaults["block"],
        events::FieldDefault::Air
    );
    assert!(!field("inventory-click", "cursor").writable);
    assert!(
        event("inventory-click")
            .extensions
            .iter()
            .flat_map(|e| &e.fields)
            .all(|field| !field.writable)
    );
    assert!(
        event("player-teleport")
            .extensions
            .iter()
            .flat_map(|e| &e.fields)
            .any(|field| field.writable)
    );
    let crafter = event("crafter-craft");
    assert!(!field("crafter-craft", "result").writable);
    assert_eq!(
        crafter
            .extensions
            .iter()
            .flat_map(|e| &e.fields)
            .filter(|field| field.writable)
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        ["output"]
    );
    assert!(!field("entity-dye", "color").writable);
    assert!(event("entity-dye").defaults.contains_key("color"));
    assert_eq!(
        field("player-move", "from-position").conversion,
        Conversion::Position
    );
    assert_eq!(
        field("dialog-show", "dialog").conversion,
        Conversion::Dialog
    );
    assert_eq!(
        field("player-chat", "recipients").conversion,
        Conversion::List(Box::new(Conversion::OwnedResource))
    );
    assert_eq!(
        field("player-pre-login", "player-uuid").conversion,
        Conversion::Text
    );
    assert_eq!(
        field("player-fish", "hook-uuid").conversion,
        Conversion::Record
    );
}

#[test]
fn invalid_mappings_fail_at_the_field() {
    let mut events = events::collect().unwrap();
    let transfer = events.get_mut("PlayerTransferEvent").unwrap();
    transfer.fields[0].ty = Type::Named {
        path: "another_crate::Player".into(),
        args: vec![],
    };
    let error = resolve(&events).unwrap_err();
    assert!(
        error.contains("PlayerTransferEvent: player:") && error.contains("another_crate::Player"),
        "{error}"
    );
    let join = events.get_mut("PlayerJoinEvent").unwrap();
    join.writeback = Writeback::Only(vec!["unknown".into()]);
    let error = resolve_event("PlayerJoinEvent", join).unwrap_err();
    assert!(error.contains("unknown"));
}

#[test]
fn incomplete_projections_and_invalid_defaults_fail() {
    let mut events = events::collect().unwrap();
    let enchant = events.get_mut("PrepareItemEnchantEvent").unwrap();
    enchant.fields.retain(|f| f.name != "level_requirements");
    let error = resolve_event("PrepareItemEnchantEvent", enchant).unwrap_err();
    assert!(
        error.contains("unmapped core field enchantment_id"),
        "{error}"
    );

    let damage = events.get_mut("BlockDamageEvent").unwrap();
    damage
        .fields
        .iter_mut()
        .find(|f| f.name == "block")
        .unwrap()
        .ty = Type::Named {
        path: "String".into(),
        args: vec![],
    };
    let error = resolve_event("BlockDamageEvent", damage).unwrap_err();
    assert!(error.contains("block: incompatible default"), "{error}");
}

#[test]
fn generated_interface_preserves_package_contract() {
    CONTRACT.sync_events(true).unwrap();
    let dir = CONTRACT.wit_dir();
    let mut baseline = wit_parser::Resolve::default();
    baseline.push_dir(&dir).unwrap();
    let generated = CONTRACT.render(&events::collect().unwrap()).unwrap();
    let mut sources = wit_parser::SourceMap::new();
    for file in std::fs::read_dir(&dir).unwrap() {
        let path = file.unwrap().path();
        if path.ends_with("event.wit") {
            sources.push(&path, generated.as_str());
        } else if path.extension().is_some_and(|ext| ext == "wit") {
            sources.push_file(&path).unwrap();
        }
    }
    let mut candidate = wit_parser::Resolve::default();
    candidate
        .push_group(sources.parse().map_err(|(_, e)| e).unwrap())
        .unwrap();
    let event_interface = |parser: &wit_parser::Resolve| {
        parser
            .interfaces
            .iter()
            .find(|(_, interface)| interface.name.as_deref() == Some("event"))
            .unwrap()
            .0
    };
    let before = &baseline.interfaces[event_interface(&baseline)];
    let after = &candidate.interfaces[event_interface(&candidate)];
    assert_eq!(before.stability, after.stability);
    // Line wrapping in Rust docs may differ from the published WIT.
    let words = |docs: &wit_parser::Docs| {
        docs.contents
            .as_deref()
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    for (name, id) in &before.types {
        let old = &baseline.types[*id];
        let new = &candidate.types[after.types[name]];
        if old.docs.contents.is_some() {
            assert_eq!(words(&old.docs), words(&new.docs), "{name}");
        }
        if let (wit_parser::TypeDefKind::Record(left), wit_parser::TypeDefKind::Record(right)) =
            (&old.kind, &new.kind)
        {
            for (a, b) in left.fields.iter().zip(&right.fields) {
                if a.docs.contents.is_some() {
                    assert_eq!(words(&a.docs), words(&b.docs), "{name}.{}", a.name);
                }
            }
        }
    }
    // wit-encoder normalizes declaration order but retains field, case and method order.
    assert!(
        wit_encoder::packages_from_parsed(&baseline)
            == wit_encoder::packages_from_parsed(&candidate),
        "generated WIT changed the published contract"
    );
}

fn event_interface(packages: &[wit_encoder::Package]) -> &wit_encoder::Interface {
    packages
        .iter()
        .flat_map(|p| p.items())
        .find_map(|item| match item {
            PackageItem::Interface(i) if i.name().raw_name() == "event" => Some(i),
            _ => None,
        })
        .unwrap()
}

fn event_definitions(packages: &[wit_encoder::Package]) -> BTreeMap<&str, &TypeDefKind> {
    event_interface(packages)
        .items()
        .iter()
        .filter_map(|item| match item {
            InterfaceItem::TypeDef(def) => Some((def.name().raw_name(), def.kind())),
            _ => None,
        })
        .collect()
}

#[test]
fn old_join_handler_preserves_new_fields() {
    let mut parser = wit_parser::Resolve::default();
    parser.push_dir(CONTRACT.wit_dir()).unwrap();
    let packages = wit_encoder::packages_from_parsed(&parser);
    let definitions = event_definitions(&packages);
    let TypeDefKind::Record(previous) = definitions["player-join-event"] else {
        panic!("missing join record");
    };

    // Simulate a new development version without modifying the published contract.
    let mut events = events::collect().unwrap();
    let join = events.get_mut("PlayerJoinEvent").unwrap();
    join.fields.push(events::Field {
        default: None,
        hidden: false,
        extension: None,
        read_only_extension: false,
        name: "first_join".into(),
        docs: None,
        ty: Type::Named {
            path: "bool".into(),
            args: vec![],
        },
    });
    let next = resolve_event("PlayerJoinEvent", join).unwrap();
    assert!(
        next.fields
            .iter()
            .any(|f| f.name == "first-join" && f.writable)
    );
    // Even a permissive policy cannot expose a field missing from the older record.
    let old_permissions = ["join-message", "cancelled", "first-join"]
        .into_iter()
        .collect();
    let assignments = next.additive_writeback(previous, &old_permissions).unwrap();
    let names: Vec<_> = assignments
        .iter()
        .flat_map(|field| field.sources.iter().copied())
        .collect();
    assert_eq!(names, ["join_message", "cancelled"]);
}

#[test]
fn resource_tuple_fails_before_host_generation() {
    let mut events = events::collect().unwrap();
    let transfer = events.get_mut("PlayerTransferEvent").unwrap();
    transfer.fields[0].ty = Type::Tuple(vec![
        Type::named("pumpkin_data::item_stack::ItemStack"),
        Type::named("i32"),
    ]);
    let error = resolve_event("PlayerTransferEvent", transfer).unwrap_err();
    assert!(
        error.contains("player:") && error.contains("tuple"),
        "{error}"
    );
}

#[test]
fn live_entity_adapter_rejects_new_write_permissions() {
    let mut events = events::collect().unwrap();
    let event = events.get_mut("PlayerInteractEntityEvent").unwrap();
    let Writeback::Only(fields) = &mut event.writeback else {
        panic!("expected selective retargeting")
    };
    fields.push("player".into());
    let resolved = resolve_event("PlayerInteractEntityEvent", event).unwrap();
    let err = events::conversion::generate(&resolved).unwrap_err();
    assert!(err.contains("live entity adapter"), "{err}");
}

#[test]
fn selective_text_does_not_require_entity_reconstruction() {
    let mut events = events::collect().unwrap();
    let entity = events
        .remove("PlayerInteractEntityEvent")
        .unwrap()
        .fields
        .remove(1)
        .ty;
    let event = events.get_mut("PlayerJoinEvent").unwrap();
    event.fields[0].ty = entity;
    event.writeback = Writeback::Only(vec!["join_message".into()]);
    let resolved = resolve_event("PlayerJoinEvent", event).unwrap();
    events::conversion::generate(&resolved).unwrap();
}

#[test]
fn direct_tuples_work_inside_containers() {
    let mut events = events::collect().unwrap();
    let event = events.get_mut("PlayerTransferEvent").unwrap();
    for ty in [
        Type::Tuple(vec![Type::named("i32"), Type::named("bool")]),
        Type::Named {
            path: "Vec".into(),
            args: vec![Type::Named {
                path: "Option".into(),
                args: vec![Type::Tuple(vec![Type::named("String"), Type::named("u32")])],
            }],
        },
    ] {
        event.fields[0].ty = ty;
        let resolved = resolve_event("PlayerTransferEvent", event).unwrap();
        events::conversion::generate(&resolved).unwrap();
    }
}
