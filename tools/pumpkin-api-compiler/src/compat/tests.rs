use super::*;
use serde_json::json;

fn contract(version: u8, body: &str) -> Result<Resolve, String> {
    let mut r = Resolve::default();
    r.push_str(
        "fixture.wit",
        &format!("package fixture:api@0.{version}.0; {body}"),
    )
    .map_err(|e| e.to_string())?;
    Ok(r)
}

#[test]
fn current_contract_plans_without_adapters() -> Result<(), String> {
    let mut current = Resolve::default();
    current
        .push_dir(crate::CURRENT.wit_dir())
        .map_err(|e| e.to_string())?;
    let routes = plan(&[&current, &current], &[Rules::default()])?;
    assert!(routes.iter().any(|route| route.source
        == "pumpkin:plugin/world:plugin/export/on-load"
        && route.callback));
    assert!(routes.iter().any(|route| route.source
        == "pumpkin:plugin/event/[method]event.get-player-join"
        && !route.callback));
    Ok(())
}

#[test]
fn compose_rename_and_checked_enum_default() -> Result<(), String> {
    let a = contract(2, "interface player { teleport: func(x: s32); }")?;
    let b = contract(
        3,
        "interface player { travel: func(x: s32); hunger: func() -> u8; }",
    )?;
    let c = contract(
        4,
        "interface player { enum cause { plugin, game } travel: func(x: s32, reason: cause); hunger: func() -> u8; }",
    )?;
    let rename = Rules {
        renames: BTreeMap::from([(
            "fixture:api/player/teleport".into(),
            "fixture:api/player/travel".into(),
        )]),
        ..Rules::default()
    };
    let mut rules = [rename, Rules::default()];
    let versions = [&a, &b, &c];
    assert!(plan(&versions, &rules).is_err());
    let key = "fixture:api/player/travel/reason".to_string();
    rules[1].defaults.insert(key.clone(), json!("made-up"));
    assert!(plan(&versions, &rules).is_err());
    rules[1].defaults.insert(key, json!("plugin"));
    let routes = plan(&versions, &rules)?;
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].source, "fixture:api/player/teleport");
    assert_eq!(routes[0].target, "fixture:api/player/travel");
    assert_eq!(
        routes[0].args,
        [Argument::Input(0), Argument::Default(json!("plugin"))]
    );
    Ok(())
}

#[test]
fn nested_discriminants_and_ownership_reach_consumers() -> Result<(), String> {
    let base = "interface inv { resource item; enum action { open, close } record entry { mode: action } type entries = list<option<entry>>; read: func() -> entries; put: func(value: item); }";
    let a = contract(2, base)?;
    let b = contract(
        3,
        &base
            .replace("open, close", "close, open")
            .replace("value: item", "value: borrow<item>"),
    )?;
    let diff: Value = serde_json::from_str(&compare(&a, &b)?).map_err(|e| e.to_string())?;
    assert_eq!(diff["fixture:api/inv/read"][0], "requires_adapter");
    assert_eq!(diff["fixture:api/inv/put"][0], "requires_adapter");
    assert!(plan(&[&a, &b], &[Rules::default()]).is_err());
    assert!(
        merge_fields(
            &a,
            &b,
            "fixture:api/inv/type:entry",
            &["mode"],
            &["mode"],
            true
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn additive_updates_respect_both_contracts_and_listener_access() -> Result<(), String> {
    let a = contract(
        2,
        "interface events { record join { message: string, id: u32 } }",
    )?;
    let b = contract(
        3,
        "interface events { record join { message: string, id: u32, first: bool } }",
    )?;
    let fields = |access| {
        merge_fields(
            &a,
            &b,
            "fixture:api/events/type:join",
            &["message", "id"],
            &["message", "first"],
            access,
        )
    };
    assert_eq!(fields(true)?, ["message"]);
    assert!(fields(false)?.is_empty());
    Ok(())
}

#[test]
fn world_removal_and_callback_changes_require_explicit_handling() -> Result<(), String> {
    let base = "interface player { fly: func(value: bool); } world plugin { import player; export on-enable: func(); }";
    let a = contract(2, base)?;
    let b = contract(3, &base.replace("import player;", ""))?;
    assert!(plan(&[&a, &b], &[Rules::default()]).is_err());
    let c = contract(
        3,
        &base.replace("on-enable: func()", "on-enable: func(context: u32)"),
    )?;
    assert!(plan(&[&a, &c], &[Rules::default()]).is_err());
    let mut rules = Rules::default();
    rules.adapters.insert(
        "fixture:api/world:plugin/export/on-enable".into(),
        "enable_legacy".into(),
    );
    assert!(
        plan(&[&a, &c], &[rules]).is_err_and(|e| e.contains("callback") && e.contains("on-enable"))
    );
    Ok(())
}

#[test]
fn service_migration_preserves_the_original_receiver_across_a_rename() -> Result<(), String> {
    let old = contract(
        2,
        "interface hub { resource meter { read: func() -> u32; reset: func(n: u32) -> result<_, string>; } resource root { acquire: func() -> meter; } } world plugin { import hub; }",
    )?;
    let mid = contract(
        3,
        "interface hub { resource root; } interface metrics { read: func() -> u32; reset: async func(n: u32) -> result<_, string>; } world plugin { import hub; import metrics; }",
    )?;
    let current = contract(
        4,
        "interface hub { resource root; } interface metrics { count: func() -> u32; reset: async func(n: u32) -> result<_, string>; } world plugin { import hub; import metrics; }",
    )?;
    let mut first = Rules::default();
    let source = "fixture:api/hub/type:meter";
    let pair = [&old, &mid];
    assert!(plan(&pair, std::slice::from_ref(&first)).is_err());
    first.services.insert(
        source.into(),
        Service {
            to: "fixture:api/metrics".into(),
            getter: Some("fixture:api/hub/[method]root.acquire".into()),
            legacy_marker: None,
            suspend: false,
        },
    );
    assert!(
        plan(&pair, std::slice::from_ref(&first))
            .unwrap_err()
            .contains("suspension")
    );
    first.services.get_mut(source).unwrap().suspend = true;
    let mut rename = Rules::default();
    rename.renames.insert(
        "fixture:api/metrics/read".into(),
        "fixture:api/metrics/count".into(),
    );
    let routes = plan(&[&old, &mid, &current], &[first, rename])?;
    assert_eq!(routes.len(), 2);
    assert_eq!(routes[0].target, "fixture:api/metrics/count");
    assert_eq!(routes[0].source, "fixture:api/hub/[method]meter.read");
    assert_eq!(routes[1].args, [Argument::Input(1)]);
    let modules = [crate::api::discover(
        "metrics",
        r#"
        #[api] pub fn count()->u32 {0}
        #[api(blocking)] pub fn reset(n:u32)->Result<(),String>{Ok(())}
    "#,
    )?];
    let generate = || {
        legacy::emit(
            &old,
            &current,
            &modules,
            &routes,
            &RustBindings::default(),
            &mut Default::default(),
        )
        .map(|v| v.to_string())
    };
    let output = generate()?;
    assert_eq!(output, generate()?);
    syn::parse_str::<syn::Block>(&format!("{{{output}}}")).map_err(|e| e.to_string())?;
    Ok(())
}

#[test]
fn shared_service_target_still_requires_valid_getter_and_matching_signatures() -> Result<(), String>
{
    let old = contract(
        2,
        "interface hub { resource meter { add: func(n: u32); set: func(n: u32); } resource root { acquire: func() -> meter; } }",
    )?;
    let current = contract(
        3,
        "interface hub { resource root; } interface metrics { add: func(n: u32); set: func(n: u32); }",
    )?;
    let mut rules = Rules::default();
    let source = "fixture:api/hub/type:meter";
    rules.services.insert(
        source.into(),
        Service {
            to: "fixture:api/metrics".into(),
            getter: Some("fixture:api/hub/[method]meter.set".into()),
            legacy_marker: None,
            suspend: false,
        },
    );
    assert!(plan(&[&old, &current], std::slice::from_ref(&rules)).is_err());
    rules.services.get_mut(source).unwrap().getter =
        Some("fixture:api/hub/[method]root.acquire".into());
    let broken = contract(
        3,
        "interface hub { resource root; } interface metrics { add: func(n: u32); set: func(n: u64); }",
    )?;
    assert!(
        plan(&[&old, &broken], std::slice::from_ref(&rules))
            .unwrap_err()
            .contains("incompatible")
    );
    rules.renames.insert(
        "fixture:api/hub/[method]meter.set".into(),
        "fixture:api/metrics/add".into(),
    );
    let routes = plan(&[&old, &current], &[rules])?;
    assert_eq!(
        routes
            .iter()
            .filter(|r| r.target == "fixture:api/metrics/add" && r.receiver.is_some())
            .count(),
        2
    );
    Ok(())
}

#[test]
fn converters_require_the_retained_input_layout() -> Result<(), String> {
    let input =
        "interface common { resource text; record options { reason: option<text>, kick: bool } }";
    let old = contract(
        2,
        &format!(
            "{input} interface hub {{ use common.{{options}}; resource meter {{ reset: async func(opts: options); }} resource root {{ acquire: func() -> meter; }} }}"
        ),
    )?;
    let make = |layout: &str| {
        contract(
            3,
            &format!(
                "{layout} interface hub {{ resource root; }} interface metrics {{ reset: async func(opts: string); }}"
            ),
        )
    };
    let mut rules = Rules::default();
    rules.services.insert(
        "fixture:api/hub/type:meter".into(),
        Service {
            to: "fixture:api/metrics".into(),
            getter: Some("fixture:api/hub/[method]root.acquire".into()),
            legacy_marker: None,
            suspend: false,
        },
    );
    rules.adapters.insert(
        "fixture:api/hub/[method]meter.reset".into(),
        "convert".into(),
    );
    let valid = make(input)?;
    let removed = make("interface common { resource text; }")?;
    let routes = plan(&[&old, &removed], std::slice::from_ref(&rules))?;
    let method = services::interface_fn(&old, "fixture:api/hub", "[method]meter.reset")?;
    let mut defs = types::Definitions::new();
    types::wire(&old, method.params[1].ty, &routes[0].layout, &mut defs)?;
    assert!(defs["v0_2_common"].contains_key("fixture:api/common/type:options"));
    let missing_handle = make("interface common {}")?;
    assert!(
        plan(&[&old, &missing_handle], std::slice::from_ref(&rules))
            .is_err_and(|error| error.contains("common/type:text changed"))
    );
    let changed = make(&input.replace(
        "reason: option<text>, kick: bool",
        "kick: bool, reason: option<text>",
    ))?;
    assert!(
        plan(&[&old, &changed], std::slice::from_ref(&rules))
            .unwrap_err()
            .contains("converter input")
    );
    let steps = [Rules::default(), rules];
    plan(&[&old, &old, &valid], &steps)?;
    let [_, rules] = steps;
    assert!(
        plan(&[&old, &valid, &changed], &[rules, Rules::default()])
            .unwrap_err()
            .contains("converter input")
    );
    Ok(())
}

#[test]
fn draft_reports_all_independent_decisions_and_preserves_rules() -> Result<(), String> {
    let old = contract(
        2,
        "interface player { get-name: func(); kick: func(); teleport: func(x:u32); }",
    )?;
    let new = contract(
        3,
        "interface player { name: func(); kick: func(reason:string,notify:bool); teleport: func(x:string); }",
    )?;
    let mut rules = Rules::default();
    let versions = [&old, &new];
    let draft = |rules: &Rules| plan(&versions, std::slice::from_ref(rules)).unwrap_err();
    let first = draft(&rules);
    assert_eq!(first.lines().count(), 4);
    for path in [
        "player/get-name",
        "player/kick/reason",
        "player/kick/notify",
        "player/teleport",
    ] {
        assert!(first.contains(path), "{first}");
    }
    rules.renames.insert(
        "fixture:api/player/get-name".into(),
        "fixture:api/player/name".into(),
    );
    rules
        .defaults
        .insert("fixture:api/player/kick/notify".into(), json!(true));
    let before = serde_json::to_string(&rules).unwrap();
    let remaining = draft(&rules);
    assert_eq!(remaining, draft(&rules));
    assert_eq!(before, serde_json::to_string(&rules).unwrap());
    assert_eq!(remaining.lines().count(), 2);
    rules.defaults.insert(
        "fixture:api/player/kick/reason".into(),
        json!("disconnected"),
    );
    rules.adapters.insert(
        "fixture:api/player/teleport".into(),
        "legacy_teleport".into(),
    );
    assert_eq!(plan(&versions, &[rules])?.len(), 3);
    Ok(())
}

#[test]
fn consecutive_renames_and_defaults_keep_abi_order() -> Result<(), String> {
    let a = contract(2, "interface chat { send: func(); }")?;
    let b = contract(3, "interface chat { write: func(); }")?;
    let c = contract(4, "interface chat { post: func(message:string); }")?;
    let d = contract(
        5,
        "interface chat { post: func(message:string, public:bool); }",
    )?;
    let mut steps = [Rules::default(), Rules::default(), Rules::default()];
    steps[0].renames.insert(
        "fixture:api/chat/send".into(),
        "fixture:api/chat/write".into(),
    );
    steps[1].renames.insert(
        "fixture:api/chat/write".into(),
        "fixture:api/chat/post".into(),
    );
    steps[1]
        .defaults
        .insert("fixture:api/chat/write/message".into(), json!("test"));
    steps[2]
        .defaults
        .insert("fixture:api/chat/post/public".into(), json!(false));
    let routes = plan(&[&a, &b, &c, &d], &steps)?;
    assert_eq!(routes[0].target, "fixture:api/chat/post");
    assert_eq!(
        routes[0].args,
        [
            Argument::Default(json!("test")),
            Argument::Default(json!(false))
        ]
    );
    Ok(())
}

#[test]
fn custom_then_rename_and_direct_override_without_editing_history() -> Result<(), String> {
    let a = contract(2, "interface chat { send: func(value:string); }")?;
    let b = contract(3, "interface chat { send: func(value:u32); }")?;
    let c = contract(4, "interface chat { post: func(value:u32); }")?;
    let d = contract(5, "interface chat { post: func(value:bool); }")?;
    let mut steps = [Rules::default(), Rules::default(), Rules::default()];
    let source = "fixture:api/chat/send";
    let target = "fixture:api/chat/post";
    steps[0].adapters.insert(source.into(), "parse".into());
    steps[1].renames.insert(source.into(), target.into());
    let routes = plan(&[&a, &b, &c], &steps[..2])?;
    assert_eq!(routes[0].adapter.as_deref(), Some("parse"));
    assert_eq!(routes[0].target, target);
    steps[2].adapters.insert(target.into(), "is_enabled".into());
    let all = [&a, &b, &c, &d];
    let error = plan(&all, &steps).unwrap_err();
    assert!(error.contains(source) && error.contains("rules.direct"));
    steps[2].direct.insert(
        "0.2".into(),
        BTreeMap::from([(source.into(), "legacy_send".into())]),
    );
    let routes = plan(&all, &steps)?;
    assert_eq!(routes[0].adapter.as_deref(), Some("legacy_send"));
    assert_eq!(routes[0].args, [Argument::Input(0)]);
    Ok(())
}

#[test]
fn frozen_world_needs_an_explicit_rename_and_compatible_callbacks() -> Result<(), String> {
    let world = |minor, operation, exports| {
        let mut resolve = Resolve::default();
        resolve
            .push_str(
                "probe.wit",
                &format!(
                    "package pumpkin:plugin@0.{minor}.0;
             interface probe {{ {operation} }}
             world plugin {{ import probe; export start: func(); {exports} }}"
                ),
            )
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(resolve)
    };
    let old = world(2, "log: func(text: string);", "")?;
    let new = world(3, "write: func(text: string, urgent: bool);", "")?;
    let source = "pumpkin:plugin/probe/log";
    assert!(plan(&[&old, &new], &[Rules::default()]).is_err_and(|e| e.contains(source)));
    let mut rules = Rules::default();
    rules
        .renames
        .insert(source.into(), "pumpkin:plugin/probe/write".into());
    rules
        .defaults
        .insert(format!("{source}/urgent"), json!(false));
    let emit = |target: &Resolve| {
        let routes = plan(&[&old, target], std::slice::from_ref(&rules))?;
        tracks::imports(
            &old,
            target,
            &routes,
            &RustBindings::default(),
            &mut BTreeMap::new(),
        )
    };
    let body = emit(&new)?;
    syn::parse2::<syn::Block>(quote::quote!({ #body })).map_err(|e| e.to_string())?;
    let extra = world(
        3,
        "write: func(text: string, urgent: bool);",
        "export shutdown: func();",
    )?;
    assert!(emit(&extra).is_err_and(|e| e.contains("shutdown")));
    Ok(())
}

#[test]
fn retained_receivers_survive_a_shared_target_rename() -> Result<(), String> {
    let old = contract(
        2,
        "interface hub { resource one { read: func() -> u32; } resource two { read: func() -> u32; } }",
    )?;
    let mid = contract(
        3,
        "interface hub { resource one; resource two; } interface metrics { read: func() -> u32; }",
    )?;
    let mut first = Rules::default();
    for resource in ["one", "two"] {
        first.services.insert(
            format!("fixture:api/hub/type:{resource}"),
            Service {
                to: "fixture:api/metrics".into(),
                getter: None,
                legacy_marker: None,
                suspend: false,
            },
        );
    }
    let mut next = Rules::default();
    next.renames.insert(
        "fixture:api/metrics/read".into(),
        "fixture:api/metrics/count".into(),
    );
    let rules = [first, next];
    let current = contract(
        4,
        "interface hub { resource one; resource two; } interface metrics { count: func() -> u32; }",
    )?;
    let routes = plan(&[&old, &mid, &current], &rules)?;
    assert_eq!(routes.len(), 2);
    for (route, name) in routes.iter().zip(["one", "two"]) {
        assert_eq!(route.source, format!("fixture:api/hub/[method]{name}.read"));
        assert_eq!(route.target, "fixture:api/metrics/count");
    }
    let broken = contract(
        4,
        "interface hub { resource one; type two = string; } interface metrics { count: func() -> u32; }",
    )?;
    assert!(
        plan(&[&old, &mid, &broken], &rules).is_err_and(|e| e.contains("invalid legacy receiver"))
    );
    Ok(())
}

#[test]
fn rename_alone_cannot_remove_a_borrowed_receiver() -> Result<(), String> {
    let old = contract(
        2,
        "interface hub { resource settings { get-flag: func() -> bool; } }",
    )?;
    let new = contract(
        3,
        "interface hub { resource settings; } interface status { is-enabled: func() -> bool; }",
    )?;
    let mut rules = Rules::default();
    rules.renames.insert(
        "fixture:api/hub/[method]settings.get-flag".into(),
        "fixture:api/status/is-enabled".into(),
    );
    assert!(
        plan(&[&old, &new], std::slice::from_ref(&rules))
            .is_err_and(|e| e.contains("validate the borrowed receiver"))
    );
    rules.services.insert(
        "fixture:api/hub/type:settings".into(),
        Service {
            to: "fixture:api/status".into(),
            getter: None,
            legacy_marker: None,
            suspend: false,
        },
    );
    let routes = plan(&[&old, &new], &[rules])?;
    let [route] = routes.as_slice() else {
        return Err("expected one migrated method".into());
    };
    assert_eq!(
        route.receiver.as_ref().map(|r| r.resource.as_str()),
        Some("fixture:api/hub/type:settings")
    );
    assert!(route.args.is_empty());
    Ok(())
}

#[test]
fn nested_enum_requires_only_the_directions_used_by_the_guest() -> Result<(), String> {
    let fixture = |version, case, output: &str| {
        let mut world = Resolve::default();
        world
            .push_str(
                "probe.wit",
                &format!(
                    "package pumpkin:plugin@0.{version}.0;
          interface probe {{
            enum action {{ {case}, skip }}
            record entry {{ id: u32, action: action }}
            send: func(entries: list<option<entry>>) {output};
          }}
          world plugin {{ import probe; }}"
                ),
            )
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(world)
    };
    let source = "pumpkin:plugin/probe/type:action";
    let mut rules = Rules::default();
    rules.type_adapters.insert(
        source.into(),
        TypeAdapter {
            to_current: Some("upgrade".into()),
            to_legacy: None,
            ..Default::default()
        },
    );
    let pair = [fixture(2, "read", "")?, fixture(3, "inspect", "")?];
    let plan_for = |pair: &[Resolve; 2], rules: &Rules| {
        plan(&[&pair[0], &pair[1]], std::slice::from_ref(rules))
    };
    plan_for(&pair, &rules)?;
    let output = "-> list<option<entry>>";
    let both = [fixture(2, "read", output)?, fixture(3, "inspect", output)?];
    assert!(plan_for(&both, &rules).unwrap_err().contains("to_legacy"));
    rules.type_adapters.get_mut(source).unwrap().to_legacy = Some("downgrade".into());
    assert!(plan_for(&pair, &rules).unwrap_err().contains("unused"));
    let routes = plan_for(&both, &rules)?;
    let mut bindings = RustBindings::default();
    let generate = |bindings: &RustBindings| {
        let mut defs = BTreeMap::new();
        let body = tracks::imports(&both[0], &both[1], &routes, bindings, &mut defs)?;
        let types = types::declarations(defs);
        Ok::<_, String>(quote::quote!(#types fn register(){#body}))
    };
    assert!(generate(&bindings).unwrap_err().contains("missing adapter"));
    bindings
        .adapters
        .insert("upgrade".into(), syn::parse_quote!(host::upgrade));
    bindings
        .adapters
        .insert("downgrade".into(), syn::parse_quote!(host::downgrade));
    let code = generate(&bindings)?;
    assert_eq!(code.to_string(), generate(&bindings)?.to_string());
    syn::parse2::<syn::File>(code).map_err(|e| e.to_string())?;
    // Both predecessors should pass the exact same historical Rust types
    // to the single pair of conversion functions.
    let first = fixture(1, "read", output)?;
    let composed = plan(
        &[&first, &both[0], &both[1]],
        &[Rules::default(), rules.clone()],
    )?;
    let mut defs = BTreeMap::new();
    tracks::imports(&first, &both[1], &composed, &bindings, &mut defs)?;
    let earlier = types::declarations(defs.clone());
    tracks::imports(&both[0], &both[1], &routes, &bindings, &mut defs)?;
    assert_eq!(earlier.to_string(), types::declarations(defs).to_string());
    rules.type_adapters.get_mut(source).unwrap().to_current = None;
    assert!(plan_for(&both, &rules).unwrap_err().contains("to_current"));
    Ok(())
}

#[test]
fn moved_function_keeps_the_identity_of_an_imported_alias() -> Result<(), String> {
    let old = contract(
        2,
        "interface ids { record key { value: u32 } }
        interface hub { use ids.{key as player-id}; find: func(id: player-id); }",
    )?;
    let new = contract(
        3,
        "interface ids { record key { value: u32 } }
        interface players { use ids.{key}; find: func(id: key); }",
    )?;
    let mut rules = Rules::default();
    rules.renames.insert(
        "fixture:api/hub/find".into(),
        "fixture:api/players/find".into(),
    );
    let routes = plan(&[&old, &new], &[rules])?;
    assert_eq!(routes[0].args, [Argument::Input(0)]);
    Ok(())
}

#[test]
fn creates_may_default_but_updates_must_preserve_hidden_fields() -> Result<(), String> {
    let fixture = |version, extra: &str| {
        contract(
            version,
            &format!(
                "interface data {{
        record entry {{ id: u32, {extra} }}
        read: func() -> entry;
        insert: func(value: entry);
        update: func(value: option<entry>);
    }}"
            ),
        )
    };
    let old = fixture(2, "")?;
    let new = fixture(3, "revision: u8")?;
    let versions = [&old, &new];
    let mut rules = Rules::default();
    let op = "fixture:api/data/update";
    let field = "fixture:api/data/type:entry/revision";
    let run = |rules: &Rules| plan(&versions, std::slice::from_ref(rules));
    rules.creates.insert("fixture:api/data/insert".into());
    rules.defaults.insert(field.into(), json!(256));
    let error = run(&rules).unwrap_err();
    assert!(error.contains("valid explicit default") && error.contains("update adapter"));
    rules.defaults.insert(field.into(), json!(1));
    assert!(run(&rules).unwrap_err().contains(op));
    rules.adapters.insert(op.into(), "merge_existing".into());
    let routes = run(&rules)?;
    assert_eq!(routes.len(), 3);
    rules.adapters.clear();
    rules.type_adapters.insert(
        "fixture:api/data/type:entry".into(),
        TypeAdapter {
            to_current: Some("new_entry".into()),
            ..Default::default()
        },
    );
    rules.defaults.clear();
    assert!(run(&rules).unwrap_err().contains("update adapter"));
    Ok(())
}

#[test]
fn reject_lossy_or_ambiguous_fields_and_stale_rules() -> Result<(), String> {
    let old = contract(
        2,
        "interface data { record entry { id: u32, label: u32 } put: func(value: entry); }",
    )?;
    let new = contract(
        3,
        "interface data { record entry { label: u32 } put: func(value: entry); }",
    )?;
    for (fields, diagnostic) in [
        (json!({"id":{"rename":"label"}}), "duplicate destination"),
        (
            json!({"id":{"remove":true,"to_current":"drop_id"}}),
            "conflicting",
        ),
        (
            json!({"id":{"remove":true},"gone":{"remove":true}}),
            "unused field",
        ),
        (
            json!({"label":{"rename":"name"}}),
            "declare rename or remove",
        ),
    ] {
        let rule = serde_json::from_value(
            json!({"type_adapters":{"fixture:api/data/type:entry":{"fields":fields}}}),
        )
        .map_err(|e| e.to_string())?;
        let error = plan(&[&old, &new], &[rule]).unwrap_err();
        assert!(error.contains(diagnostic), "{error}");
    }
    Ok(())
}

#[test]
fn opaque_converters_cannot_hide_updates_through_aliases() -> Result<(), String> {
    let fixture = |version, extra: &str| {
        contract(
            version,
            &format!(
                "interface data {{
        record entry {{ id: u32, {extra} }}
        type entries = list<entry>;
        type batch = option<entries>;
        record envelope {{ items: batch }}
        update: func(value: envelope);
    }}"
            ),
        )
    };
    let old = fixture(2, "")?;
    let new = fixture(3, "revision: u8")?;
    for migration in [
        json!({"to_current":"replace"}),
        json!({"fields":{"items":{"to_current":"replace_items"}}}),
    ] {
        let rules = serde_json::from_value(
            json!({"type_adapters":{"fixture:api/data/type:envelope":migration}}),
        )
        .map_err(|e| e.to_string())?;
        let error = plan(&[&old, &new], &[rules]).unwrap_err();
        assert!(
            error.contains("revision") && error.contains("update adapter"),
            "{error}"
        );
    }
    Ok(())
}

#[test]
fn explicit_aliases_can_share_an_operation() -> Result<(), String> {
    let current = contract(3, "interface chat { send: func(); }")?;
    let old = contract(2, "interface chat { send: func(); write: func(); }")?;
    let mut rules = Rules::default();
    let target = "fixture:api/chat/send";
    rules
        .renames
        .insert("fixture:api/chat/write".into(), target.into());
    let routes = plan(&[&old, &current], std::slice::from_ref(&rules))?;
    assert_eq!(routes.len(), 2);
    assert!(routes.iter().all(|r| r.target == target));
    let old = contract(2, "interface chat { post: func(); write: func(); }")?;
    rules
        .renames
        .insert("fixture:api/chat/post".into(), target.into());
    let aliases = plan(&[&old, &current], &[rules])?;
    assert_eq!(aliases.len(), 2);
    assert!(aliases.iter().all(|r| r.target == target));
    Ok(())
}

#[test]
fn method_move_forwards_an_identical_borrow_only() -> Result<(), String> {
    let old = contract(
        2,
        "interface hub { resource item { read: func(id:u32) -> bool; } resource other; }",
    )?;
    let mut rules = Rules::default();
    rules.renames.insert(
        "fixture:api/hub/[method]item.read".into(),
        "fixture:api/lookup/read".into(),
    );
    for (parameter, kind, valid) in [
        ("borrow<item>", "func", true),
        ("item", "func", false),
        ("borrow<other>", "func", false),
        ("borrow<item>", "async func", false),
    ] {
        let new = contract(
            3,
            &format!(
                "interface hub {{ resource item; resource other; }} interface lookup {{ use hub.{{item,other}}; read: {kind}(entry:{parameter},id:u32) -> bool; }}"
            ),
        )?;
        let result = plan(&[&old, &new], std::slice::from_ref(&rules));
        if valid {
            assert_eq!(result?[0].args, [Argument::Input(0), Argument::Input(1)]);
        } else {
            assert!(
                result.is_err_and(|error| error.contains("borrowed receiver")),
                "{parameter} {kind}"
            );
        }
    }
    Ok(())
}

#[test]
fn moved_method_requires_an_explicit_optional_default() -> Result<(), String> {
    let old = contract(2, "interface hub { resource item { reset: func(); } }")?;
    let source = "fixture:api/hub/[method]item.reset";
    let mut rules = Rules::default();
    rules
        .renames
        .insert(source.into(), "fixture:api/hub/set".into());
    let updated = |ty| {
        contract(
            3,
            &format!(
                "interface hub {{ resource item; set: func(entry: borrow<item>, target: {ty}); }}"
            ),
        )
    };
    let new = updated("option<borrow<item>>")?;
    let key = format!("{source}/target");
    assert!(plan(&[&old, &new], std::slice::from_ref(&rules)).is_err_and(|e| e.contains(&key)));
    rules.defaults.insert(key.clone(), Value::Null);
    let routes = plan(&[&old, &new], std::slice::from_ref(&rules))?;
    assert_eq!(
        routes[0].args,
        [Argument::Input(0), Argument::Default(Value::Null)]
    );
    assert!(plan(&[&old, &updated("borrow<item>")?], &[rules]).is_err_and(|e| e.contains(&key)));
    Ok(())
}

#[test]
fn ordinary_adapter_lifts_removed_record_with_retained_handle() -> Result<(), String> {
    let fixture = |minor, input: &str| {
        let mut resolve = Resolve::default();
        resolve
            .push_str(
                "probe.wit",
                &format!(
                    "package pumpkin:plugin@0.{minor}.0;
            interface probe {{
                resource text;
                variant target {{ label(text), point(tuple<u32, u32>) }}
                {input}
            }}
            world plugin {{ import probe; }}"
                ),
            )
            .map_err(|error| error.to_string())?;
        Ok::<_, String>(resolve)
    };
    let old = fixture(
        2,
        "record options { reason: option<text> } submit: func(dest: target, opts: options);",
    )?;
    let current = fixture(3, "submit: func(dest: target);")?;
    let mut rules = Rules::default();
    rules
        .adapters
        .insert("pumpkin:plugin/probe/submit".into(), "convert".into());
    let output = fixture(
        2,
        "record options { reason: option<text> } submit: func(dest: target) -> options;",
    )?;
    assert!(
        plan(&[&output, &current], std::slice::from_ref(&rules))
            .is_err_and(|e| e.contains("submit: result") && e.contains("type:options"))
    );
    let routes = plan(&[&old, &current], &[rules])?;
    let mut bindings = RustBindings::default();
    bindings
        .adapters
        .insert("convert".into(), syn::parse_quote!(host::convert));
    let mut defs = types::Definitions::new();
    tracks::imports(&old, &current, &routes, &bindings, &mut defs)?;
    assert!(defs["v0_2_probe"].contains_key("pumpkin:plugin/probe/type:options"));
    Ok(())
}

#[test]
fn removed_provider_shares_one_marker_with_getters_and_operation_adapters() -> Result<(), String> {
    let parse = |wit: &str| {
        let mut resolve = Resolve::default();
        resolve
            .push_str("hub.wit", wit)
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(resolve)
    };
    let old = parse(
        "package pumpkin:plugin@0.2.0;
         interface hub {
             resource meter { read: func() -> u32; }
             resource root { acquire: func() -> meter; active: func() -> bool; }
             open: func() -> root;
             check: func(handle: borrow<root>);
         }
         world plugin { import hub; }",
    )?;
    let current = parse(
        "package pumpkin:plugin@0.3.0;
         interface hub { read: func() -> u32; active: func() -> bool; }
         world plugin { import hub; }",
    )?;
    let mut rules: Rules = serde_json::from_value(json!({
        "services": {
            "pumpkin:plugin/hub/type:root": {"to":"pumpkin:plugin/hub","legacy_marker":"crate::host::OldRoot"},
            "pumpkin:plugin/hub/type:meter": {"to":"pumpkin:plugin/hub","getter":"pumpkin:plugin/hub/[method]root.acquire"}
        },
        "adapters": {"pumpkin:plugin/hub/open":"acquire", "pumpkin:plugin/hub/check":"validate"}
    })).map_err(|e|e.to_string())?;
    let plan_pair = |rules: &Rules| plan(&[&old, &current], std::slice::from_ref(rules));
    let routes = plan_pair(&rules)?;
    let mut bindings = RustBindings::default();
    for name in ["acquire", "validate"] {
        bindings.adapters.insert(
            name.into(),
            syn::parse_str(name).map_err(|e| e.to_string())?,
        );
    }
    let mut defs = types::Definitions::new();
    let wrappers = tracks::imports(&old, &current, &routes, &bindings, &mut defs)?;
    let modules = [crate::api::discover(
        "hub",
        "#[api] pub fn read()->u32 {0} #[api] pub fn active()->bool {true}",
    )?];
    let managers = legacy::emit(&old, &current, &modules, &routes, &bindings, &mut defs)?;
    let output = quote::quote!({ #wrappers #managers });
    syn::parse2::<syn::Block>(output.clone()).map_err(|e| e.to_string())?;
    let code = output.to_string();
    assert!(code.contains("ResourceType :: host :: < crate :: host :: OldRoot >"));
    assert!(code.contains("Resource :: < crate :: host :: OldRoot > :: new_own"));
    assert!(code.contains("manager :: < HubMeter , crate :: host :: OldRoot >"));
    assert!(!code.contains("plugin :: hub :: Root"));

    let root = "pumpkin:plugin/hub/type:root";
    rules.services.get_mut(root).unwrap().legacy_marker = None;
    assert!(plan_pair(&rules).is_err_and(|e| e.contains("legacy_marker")));
    rules.services.get_mut(root).unwrap().legacy_marker = Some("make()".into());
    assert!(plan_pair(&rules).is_err_and(|e| e.contains("invalid legacy marker")));
    Ok(())
}

#[test]
fn callback_context_only_removes_the_declared_owned_service() -> Result<(), String> {
    let before = |resource: &str| {
        contract(2,&format!(
        "interface hub {{ resource root {{ active: func() -> bool; }} }}
         world plugin {{ import hub; use hub.{{root}}; export tick: async func(id: u32, ctx: {resource}, label: string); }}"
    ))
    };
    let after = |minor, signature: &str| {
        contract(
            minor,
            &format!(
                "interface hub {{ active: func() -> bool; }}
         world plugin {{ import hub; export tick: {signature}; }}"
            ),
        )
    };
    let old = before("root")?;
    let new = after(3, "async func(id: u32, label: string)")?;
    let path = "fixture:api/world:plugin/export/tick";
    let mut rules:Rules=serde_json::from_value(json!({
        "services":{"fixture:api/hub/type:root":{"to":"fixture:api/hub","legacy_marker":"crate::host::OldRoot"}}
    })).map_err(|e|e.to_string())?;
    assert!(plan(&[&old, &new], std::slice::from_ref(&rules)).is_err());
    rules.callback_context.insert(path.into(), "ctx".into());
    let step = std::slice::from_ref(&rules);
    assert!(plan(&[&before("borrow<root>")?, &new], step).is_err());
    for signature in [
        "func(id: u32, label: string)",
        "async func(id: u64, label: string)",
        "async func(label: string, id: u32)",
        "async func(id: u32, label: string) -> bool",
    ] {
        assert!(plan(&[&old, &after(3, signature)?], step).is_err());
    }
    let third = after(4, "async func(id: u32, label: string)")?;
    let routes = plan(&[&old, &new, &third], &[rules.clone(), Rules::default()])?;
    assert!(
        routes
            .iter()
            .any(|route| route.source == path && route.callback_context.is_some())
    );
    rules.callback_context.insert(path.into(), "id".into());
    assert!(plan(&[&old, &new], &[rules]).is_err());
    Ok(())
}

#[test]
fn only_explicitly_retired_stub_interfaces_can_lose_all_operations() -> Result<(), String> {
    let old = contract(
        2,
        "interface probe { resource builder { run: func(); } register: func() -> result<builder, string>; } world plugin { import probe; }",
    )?;
    let new = contract(
        3,
        "interface probe { run-test: func(); } world plugin { import probe; }",
    )?;
    let mut rules = Rules::default();
    assert!(plan(&[&old, &new], &[rules.clone()]).is_err());
    rules.retired_stubs.insert("fixture:api/probe".into());
    let routes = plan(&[&old, &new], &[rules.clone()])?;
    assert_eq!(routes.len(), 2);
    assert!(routes.iter().all(|route| route.retired_stub));
    assert!(plan(&[&old, &old], &[rules.clone()]).is_err());
    assert!(plan(&[&new, &new], &[rules.clone()]).is_err());
    let owned = contract(
        2,
        "interface probe { resource builder; consume: func(value: builder); } world plugin { import probe; }",
    )?;
    assert!(plan(&[&owned, &new], &[rules]).is_err());
    Ok(())
}

#[test]
fn void_methods_require_explicit_status_discard_and_keep_their_borrow() -> Result<(), String> {
    let old = contract(2, "interface hub { resource item { write: func(n:u32); } }")?;
    let source = "fixture:api/hub/[method]item.write";
    let target = "fixture:api/hub/write";
    let mut rules = Rules::default();
    rules.discard_status.insert(source.into(), target.into());
    let next = |signature: &str| {
        contract(
            3,
            &format!("interface hub {{ resource item; write: {signature}; }}"),
        )
    };
    for signature in [
        "func(item: item, n:u32) -> bool",
        "func(i:borrow<item>, n:u64) -> bool",
        "async func(i:borrow<item>, n:u32) -> bool",
        "func(i:borrow<item>, n:u32) -> item",
        "func(i:borrow<item>, n:u32) -> result<item,string>",
        "func(i:borrow<item>, n:u32)",
    ] {
        assert!(
            plan(&[&old, &next(signature)?], std::slice::from_ref(&rules))
                .is_err_and(|e| e.contains("discard_status")),
            "{signature}"
        );
    }
    let middle = next("func(i:borrow<item>, n:u32) -> result<_,string>")?;
    let latest = contract(
        4,
        "interface hub { resource item; save: func(i:borrow<item>,n:u32) -> result<_,string>; }",
    )?;
    let mut rename = Rules::default();
    rename
        .renames
        .insert(target.into(), "fixture:api/hub/save".into());
    let routes = plan(&[&old, &middle, &latest], &[rules.clone(), rename])?;
    assert!(routes[0].discard_status);
    assert_eq!(routes[0].target, "fixture:api/hub/save");
    assert_eq!(routes[0].args, [Argument::Input(0), Argument::Input(1)]);
    rules.renames.insert(source.into(), target.into());
    assert!(plan(&[&old, &middle], std::slice::from_ref(&rules)).is_err());
    rules.discard_status.clear();
    assert!(plan(&[&old, &middle], &[rules]).is_err());
    Ok(())
}

#[test]
fn projected_receiver_follows_only_explicit_compatible_renames() -> Result<(), String> {
    let a = contract(
        2,
        "interface hub { resource player { read: func(n: u32); } resource entity; }",
    )?;
    let body = "interface hub { resource player; resource entity; view: func(p: borrow<player>) -> entity; read: func(e: borrow<entity>, count: u32); }";
    let b = contract(3, body)?;
    let c = contract(4, &body.replace("view:", "project:"))?;
    let path = "fixture:api/hub/[method]player.read";
    let mut rules = Rules::default();
    rules
        .renames
        .insert(path.into(), "fixture:api/hub/read".into());
    rules
        .parameter_renames
        .insert(format!("{path}/n"), "count".into());
    assert!(plan(&[&a, &b], &[rules.clone()]).is_err());
    rules
        .resource_projections
        .insert(format!("{path}/self"), "fixture:api/hub/view".into());
    for bad in [
        "view: async func(p: borrow<player>)",
        "view: func(p: player)",
        "view: func(p: borrow<entity>)",
    ] {
        let invalid = contract(3, &body.replace("view: func(p: borrow<player>)", bad))?;
        assert!(
            plan(&[&a, &invalid], &[rules.clone()])
                .unwrap_err()
                .contains("must project")
        );
    }
    let mut rename = Rules::default();
    rename.renames.insert(
        "fixture:api/hub/view".into(),
        "fixture:api/hub/project".into(),
    );
    let routes = plan(&[&a, &b, &c], &[rules.clone(), rename.clone()])?;
    assert_eq!(
        routes[0].resources[&0],
        ResourceInput::Project("fixture:api/hub/project".into())
    );
    rename
        .adapters
        .insert("fixture:api/hub/view".into(), "custom".into());
    assert!(
        plan(&[&a, &b, &c], &[rules, rename])
            .unwrap_err()
            .contains("rules.direct")
    );
    Ok(())
}

#[test]
fn ownership_transfer_requires_exact_direction_and_shape() -> Result<(), String> {
    let path = "fixture:api/hub/send";
    let api = |v, ty: &str| {
        contract(
            v,
            &format!("interface hub {{ resource msg; resource other; send: func(text: {ty}); }}"),
        )
    };
    let mut rules = Rules::default();
    rules.take_inputs.insert(format!("{path}/text"));
    for (from, to) in [
        ("msg", "borrow<msg>"),
        ("option<msg>", "option<borrow<msg>>"),
    ] {
        let a = api(2, from)?;
        let b = api(3, to)?;
        assert!(plan(&[&a, &b], &[Rules::default()]).is_err());
        assert_eq!(
            plan(&[&a, &b], &[rules.clone()])?[0].resources[&0],
            ResourceInput::Take
        );
    }
    for (from, to) in [
        ("borrow<msg>", "msg"),
        ("msg", "borrow<other>"),
        ("msg", "option<borrow<msg>>"),
        ("msg", "msg"),
    ] {
        assert!(
            plan(&[&api(2, from)?, &api(3, to)?], &[rules.clone()])
                .unwrap_err()
                .contains("take_inputs")
        );
    }
    Ok(())
}

#[test]
fn manual_adapter_audit_respects_explicit_semantics() -> Result<(), String> {
    let a = contract(2, "interface hub { read: func(); }")?;
    let b = contract(3, "interface hub { inspect: func(); }")?;
    let path = "fixture:api/hub/read";
    let mut rules = Rules::default();
    rules.adapters.insert(path.into(), "read".into());
    plan_checked(&[&a, &b], &[rules.clone()], true)?;
    rules
        .renames
        .insert(path.into(), "fixture:api/hub/inspect".into());
    assert!(
        plan_checked(&[&a, &b], &[rules.clone()], true)
            .unwrap_err()
            .contains("redundant manual adapter")
    );
    rules
        .semantics
        .insert(path.into(), "Check a historical permission".into());
    plan_checked(&[&a, &b], &[rules], true)?;
    Ok(())
}

#[test]
fn parameter_renames_are_positional_and_cannot_drop_inputs() -> Result<(), String> {
    let old = contract(2, "interface hub { send: func(first: u32, second: u32); }")?;
    let new = contract(3, "interface hub { send: func(x: u32, y: u32); }")?;
    let mut rules = Rules::default();
    let key = "fixture:api/hub/send/first";
    rules.parameter_renames.insert(key.into(), "x".into());
    assert!(plan(&[&old, &new], &[rules.clone()]).is_err());
    rules
        .parameter_renames
        .insert("fixture:api/hub/send/second".into(), "y".into());
    let routes = plan(&[&old, &new], &[rules.clone()])?;
    assert_eq!(routes[0].args, [Argument::Input(0), Argument::Input(1)]);
    let removed = contract(3, "interface hub { send: func(x: u32); }")?;
    assert!(
        plan(&[&old, &removed], &[rules.clone()])
            .unwrap_err()
            .contains("missing target parameter")
    );
    rules.parameter_renames.insert(key.into(), "y".into());
    assert!(
        plan(&[&old, &new], &[rules])
            .unwrap_err()
            .contains("invalid or redundant")
    );
    Ok(())
}

#[test]
fn direct_adapter_keeps_the_original_service_receiver_on_ownership_change() -> Result<(), String> {
    let old = contract(
        2,
        "interface hub { resource item; resource meter { send: func(value: item); } resource root { acquire: func() -> meter; } }",
    )?;
    let mid = "interface hub { resource item; resource root; } interface metrics { use hub.{item}; send: func(value: item); }";
    let b = contract(3, mid)?;
    let c = contract(4, &mid.replace("value: item", "value: borrow<item>"))?;
    let mut first = Rules::default();
    first.services.insert(
        "fixture:api/hub/type:meter".into(),
        Service {
            to: "fixture:api/metrics".into(),
            getter: Some("fixture:api/hub/[method]root.acquire".into()),
            legacy_marker: None,
            suspend: false,
        },
    );
    let mut second = Rules::default();
    second
        .take_inputs
        .insert("fixture:api/metrics/send/value".into());
    let versions = [&old, &b, &c];
    assert!(
        plan(&versions, &[first.clone(), second.clone()])
            .unwrap_err()
            .contains("rules.direct")
    );
    second.direct.entry("0.2".into()).or_default().insert(
        "fixture:api/hub/[method]meter.send".into(),
        "send_original".into(),
    );
    let routes = plan(&versions, &[first, second])?;
    assert!(routes[0].receiver.is_some());
    assert_eq!(routes[0].adapter.as_deref(), Some("send_original"));
    assert!(routes[0].resources.is_empty());
    Ok(())
}

#[test]
fn service_keeps_defaults_from_an_earlier_method() -> Result<(), String> {
    let old = contract(
        2,
        "interface hub { resource meter { read: func() -> u32; } resource root { acquire: func() -> meter; } } world plugin { import hub; }",
    )?;
    let mid = contract(
        3,
        "interface hub { resource meter { read: func(verbose: bool) -> u32; } resource root { acquire: func() -> meter; } } world plugin { import hub; }",
    )?;
    let current = contract(
        4,
        "interface hub { resource root; } interface metrics { read: func(verbose: bool) -> u32; } world plugin { import hub; import metrics; }",
    )?;
    let mut first = Rules::default();
    first.defaults.insert(
        "fixture:api/hub/[method]meter.read/verbose".into(),
        json!(false),
    );
    let mut second = Rules::default();
    second.services.insert(
        "fixture:api/hub/type:meter".into(),
        Service {
            to: "fixture:api/metrics".into(),
            getter: Some("fixture:api/hub/[method]root.acquire".into()),
            legacy_marker: None,
            suspend: false,
        },
    );
    let routes = plan(&[&old, &mid, &current], &[first, second])?;
    assert_eq!(routes[0].args, [Argument::Default(json!(false))]);
    let module = crate::api::discover("metrics", "#[api] pub fn read(verbose:bool)->u32 {0}")?;
    let code = legacy::emit(
        &old,
        &current,
        &[module],
        &routes,
        &RustBindings::default(),
        &mut Default::default(),
    )?
    .to_string();
    assert!(code.contains("read (state , false"), "{code}");
    Ok(())
}

#[test]
fn removed_import_registers_its_historical_operations() -> Result<(), String> {
    let mut old = Resolve::default();
    let mut current = Resolve::default();
    old.push_str("old.wit","package pumpkin:plugin@0.2.0; interface probe { read: func() -> u32; } world plugin { import probe; }").map_err(|e|e.to_string())?;
    current.push_str("new.wit","package pumpkin:plugin@0.3.0; interface metrics { read: func() -> u32; } world plugin { import metrics; }").map_err(|e|e.to_string())?;
    let mut rules = Rules::default();
    rules.renames.insert(
        "pumpkin:plugin/probe/read".into(),
        "pumpkin:plugin/metrics/read".into(),
    );
    let routes = plan(&[&old, &current], &[rules])?;
    let output = tracks::imports(
        &old,
        &current,
        &routes,
        &RustBindings::default(),
        &mut Default::default(),
    )?;
    assert!(output.to_string().contains("pumpkin:plugin/probe@0.2.0"));
    Ok(())
}

#[test]
fn blocking_service_rejects_nested_handle_transfers() -> Result<(), String> {
    let old = contract(
        2,
        "interface hub { resource item; resource meter { read: func() -> list<item>; } resource root { acquire: func() -> meter; } } world plugin { import hub; }",
    )?;
    let current = contract(
        3,
        "interface hub { resource item; resource root; } interface metrics { use hub.{item}; read: async func() -> list<item>; } world plugin { import hub; import metrics; }",
    )?;
    let mut rules = Rules::default();
    rules.services.insert(
        "fixture:api/hub/type:meter".into(),
        Service {
            to: "fixture:api/metrics".into(),
            getter: Some("fixture:api/hub/[method]root.acquire".into()),
            legacy_marker: None,
            suspend: true,
        },
    );
    let routes = plan(&[&old, &current], &[rules])?;
    let module = crate::api::discover_with_resources(
        &[("hub", "item")],
        "metrics",
        r#"#[api(import = "hub")] pub type Item = crate::Item; #[api(blocking)] pub fn read()->Vec<Item> {vec![]}"#,
    )?;
    let error = legacy::emit(
        &old,
        &current,
        &[module],
        &routes,
        &RustBindings::default(),
        &mut Default::default(),
    )
    .unwrap_err();
    assert!(error.contains("explicit adapter"), "{error}");
    Ok(())
}

#[test]
fn service_preserves_renamed_historical_getter_across_hops() -> Result<(), String> {
    let src = "interface hub { resource meter { read: func() -> u32; } resource root { acquire: func() -> meter; } } world plugin { import hub; }";
    let mid = contract(3, src)?;
    let cur = contract(
        4,
        "interface hub { resource root; } interface metrics { read: func() -> u32; } world plugin { import hub; import metrics; }",
    )?;
    for name in ["acquire", "get"] {
        let old = contract(2, &src.replace("acquire", name))?;
        let mut first = Rules::default();
        if name != "acquire" {
            first.renames.insert(
                "fixture:api/hub/[method]root.get".into(),
                "fixture:api/hub/[method]root.acquire".into(),
            );
        }
        let second: Rules = serde_json::from_str(
            r#"{"services":{"fixture:api/hub/type:meter":{"to":"fixture:api/metrics","getter":"fixture:api/hub/[method]root.acquire","suspend":false}}}"#,
        )
        .unwrap();
        let routes = plan(&[&old, &mid, &cur], &[first, second])?;
        assert_eq!(routes.len(), 1);
        let expected_getter = format!("fixture:api/hub/[method]root.{name}");
        assert_eq!(
            routes[0]
                .receiver
                .as_ref()
                .and_then(|r| r.getter.as_deref()),
            Some(expected_getter.as_str())
        );
        let module = crate::api::discover("metrics", "#[api] pub fn read() -> u32 { 0 }")?;
        let code = legacy::emit(
            &old,
            &cur,
            &[module],
            &routes,
            &RustBindings::default(),
            &mut Default::default(),
        )?
        .to_string();
        assert!(code.contains(&format!("[method]root.{name}")), "{code}");
    }
    Ok(())
}

#[test]
fn moving_a_free_function_to_a_method_preserves_owned_world() -> Result<(), String> {
    let old = contract(
        2,
        "interface worlds { resource realm; players: func(world-ref: realm) -> list<u32>; }",
    )?;
    let new = contract(
        3,
        "interface worlds { resource realm { players: func() -> list<u32>; } }",
    )?;
    let source = "fixture:api/worlds/players";
    let mut rules = Rules::default();
    rules.renames.insert(
        source.into(),
        "fixture:api/worlds/[method]realm.players".into(),
    );
    assert!(plan(&[&old, &new], &[rules.clone()]).is_err());
    rules.take_inputs.insert(format!("{source}/world-ref"));
    let routes = plan(&[&old, &new], &[rules])?;
    assert_eq!(routes[0].resources.get(&0), Some(&ResourceInput::Take));
    let module = crate::api::discover(
        "worlds",
        r#"
        pub struct Realm;
        #[api(resource, name = "realm")] impl Realm { pub fn players(&self) -> Vec<u32> { vec![] } }
    "#,
    )?;
    crate::operations::resource_adapter(&[module], &routes[0], &syn::parse_quote!(old_players))?;
    Ok(())
}

#[test]
fn method_discard_status_method_projection_and_service_to_method_work() -> Result<(), String> {
    let old = contract(
        1,
        r#"
        interface %world {
            resource server {
                count: func(target: realm) -> u32;
            }
            resource realm {
                paint: func(color: u32);
            }
            resource actor {
                speed: func() -> u32;
            }
            resource mob {
                speed: func() -> u32;
            }
        }
        world plugin { import %world; }
    "#,
    )?;
    let new = contract(
        2,
        r#"
        interface %world {
            resource realm {
                count: func() -> u32;
                paint: func(color: u32) -> bool;
            }
            resource actor {
                speed: func() -> u32;
            }
            resource mob {
                as-actor: func() -> actor;
            }
        }
        world plugin { import %world; }
    "#,
    )?;
    let mut rules = Rules::default();
    rules.services.insert(
        "fixture:api/world/type:server".into(),
        Service {
            to: "fixture:api/world".into(),
            getter: None,
            legacy_marker: Some("crate::Server".into()),
            suspend: false,
        },
    );
    rules.renames.insert(
        "fixture:api/world/[method]server.count".into(),
        "fixture:api/world/[method]realm.count".into(),
    );
    rules
        .take_inputs
        .insert("fixture:api/world/[method]server.count/target".into());
    rules.parameter_renames.insert(
        "fixture:api/world/[method]server.count/target".into(),
        "self".into(),
    );
    rules.discard_status.insert(
        "fixture:api/world/[method]realm.paint".into(),
        "fixture:api/world/[method]realm.paint".into(),
    );
    rules.renames.insert(
        "fixture:api/world/[method]mob.speed".into(),
        "fixture:api/world/[method]actor.speed".into(),
    );
    rules.resource_projections.insert(
        "fixture:api/world/[method]mob.speed/self".into(),
        "fixture:api/world/[method]mob.as-actor".into(),
    );
    let routes = plan(&[&old, &new], &[rules])?;
    let paint = routes
        .iter()
        .find(|r| r.source.ends_with("realm.paint"))
        .ok_or("missing paint route")?;
    assert!(paint.discard_status);
    assert!(!tracks::unchanged(paint));
    let mob_speed = routes
        .iter()
        .find(|r| r.source.ends_with("mob.speed"))
        .ok_or("missing mob.speed route")?;
    assert_eq!(
        mob_speed.resources.get(&0),
        Some(&ResourceInput::Project(
            "fixture:api/world/[method]mob.as-actor".into()
        ))
    );
    let count = routes
        .iter()
        .find(|r| r.source.ends_with("server.count"))
        .ok_or("missing server.count route")?;
    assert_eq!(count.target, "fixture:api/world/[method]realm.count");
    assert_eq!(count.resources.get(&0), Some(&ResourceInput::Take));

    // A retired service method forwarding a borrowed handle directly to a #[api(resource_method)]
    // (without adapter or take_inputs) must emit HostRealm::count in legacy::generate.
    let old_borrow = contract(
        1,
        r#"
        interface %world {
            resource server {
                count: func(target: borrow<realm>) -> u32;
            }
            resource realm;
        }
        world plugin { import %world; }
    "#,
    )?;
    let new_borrow = contract(
        2,
        r#"
        interface %world {
            resource realm {
                count: func() -> u32;
            }
        }
        world plugin { import %world; }
    "#,
    )?;
    let mut borrow_rules = Rules::default();
    borrow_rules.services.insert(
        "fixture:api/world/type:server".into(),
        Service {
            to: "fixture:api/world".into(),
            getter: None,
            legacy_marker: Some("crate::Server".into()),
            suspend: false,
        },
    );
    borrow_rules.renames.insert(
        "fixture:api/world/[method]server.count".into(),
        "fixture:api/world/[method]realm.count".into(),
    );
    borrow_rules.parameter_renames.insert(
        "fixture:api/world/[method]server.count/target".into(),
        "self".into(),
    );
    let borrow_routes = plan(&[&old_borrow, &new_borrow], &[borrow_rules])?;
    let host_mod = crate::api::discover_with_resources(
        &[("world", "realm")],
        "realms",
        r#"
        #[api(import = "world")] pub type Realm = crate::Realm;
        #[api(resource_method)] pub fn count(realm: &Realm) -> u32 { 0 }
    "#,
    )?;
    let mut defs = types::Definitions::default();
    let generated = legacy::emit(
        &old_borrow,
        &new_borrow,
        &[host_mod],
        &borrow_routes,
        &RustBindings::default(),
        &mut defs,
    )?
    .to_string();
    assert!(
        generated.contains("HostRealm :: count"),
        "expected HostRealm::count in generated legacy adapter: {generated}"
    );
    Ok(())
}

#[test]
fn manual_adapter_allows_retained_record_with_updated_non_handle_field() -> Result<(), String> {
    let old = contract(
        1,
        r#"
        interface %world {
            resource item;
            enum tint { red, blue }
            record offer { item: item, tint: tint }
            get-offer: func() -> result<offer>;
            set-offer: func(value: offer) -> result;
        }
        world plugin { import %world; }
    "#,
    )?;
    let new = contract(
        2,
        r#"
        interface common {
            enum tint { red, blue, green }
        }
        interface %world {
            use common.{tint};
            resource item;
            record offer { item: item, tint: tint }
            get-offer: func() -> result<offer>;
            set-offer: func(value: offer) -> result;
        }
        world plugin { import common; import %world; }
    "#,
    )?;
    let mut rules = Rules::default();
    rules
        .adapters
        .insert("fixture:api/world/get-offer".into(), "get_offer".into());
    rules
        .adapters
        .insert("fixture:api/world/set-offer".into(), "set_offer".into());
    let routes = plan(&[&old, &new], &[rules.clone()])?;
    assert_eq!(routes.len(), 2);

    // Dropping the handle resource inside the retained record must still be rejected.
    let dropped_handle = contract(
        2,
        r#"
        interface common {
            enum tint { red, blue, green }
        }
        interface %world {
            use common.{tint};
            record offer { tint: tint }
            get-offer: func() -> result<offer>;
            set-offer: func(value: offer) -> result;
        }
        world plugin { import common; import %world; }
    "#,
    )?;
    let err = plan(&[&old, &dropped_handle], &[rules]).expect_err("removed nested handle");
    assert!(err.contains("item"), "unexpected error: {err}");
    Ok(())
}

#[test]
fn type_renames_auto_convert_identical_enums_and_records() -> Result<(), String> {
    let old = contract(
        1,
        r#"
        interface legacy {
            enum color { red, blue }
            record banner { color: color, label: string }
            get-color: func() -> color;
            set-banner: func(value: banner);
        }
        world plugin { import legacy; }
    "#,
    )?;
    let new = contract(
        2,
        r#"
        interface common {
            enum color { red, blue }
            record banner { color: color, label: string }
        }
        interface legacy {
            use common.{color, banner};
            get-color: func() -> color;
            set-banner: func(value: banner);
        }
        world plugin { import common; import legacy; }
    "#,
    )?;
    let mut rules = Rules::default();
    rules.type_renames.insert(
        "fixture:api/legacy/type:color".into(),
        "fixture:api/common/type:color".into(),
    );
    rules.type_renames.insert(
        "fixture:api/legacy/type:banner".into(),
        "fixture:api/common/type:banner".into(),
    );
    let routes = plan(&[&old, &new], &[rules.clone()])?;
    assert_eq!(routes.len(), 2);

    // Adding a new enum variant is lossless on input (old -> new) but must still
    // require an explicit to_legacy adapter on output (new -> old).
    let widened = contract(
        2,
        r#"
        interface common {
            enum color { red, blue, green }
            record banner { color: color, label: string }
        }
        interface legacy {
            use common.{color, banner};
            get-color: func() -> color;
            set-banner: func(value: banner);
        }
        world plugin { import common; import legacy; }
    "#,
    )?;
    let err = plan(&[&old, &widened], &[rules]).expect_err("widened output enum");
    assert!(err.contains("to_legacy"), "unexpected error: {err}");
    Ok(())
}

#[test]
fn type_renames_added_field_checks_actual_old_record() -> Result<(), String> {
    // Even when the destination record already existed in v1 with both fields,
    // renaming a narrower legacy record onto it must still require `creates`.
    let old = contract(
        1,
        r#"
        interface common {
            record item { id: u32, count: u32 }
        }
        interface legacy {
            record item { id: u32 }
            update: func(value: item);
        }
        world plugin { import common; import legacy; }
    "#,
    )?;
    let new = contract(
        2,
        r#"
        interface common {
            record item { id: u32, count: u32 }
        }
        interface legacy {
            use common.{item};
            update: func(value: item);
        }
        world plugin { import common; import legacy; }
    "#,
    )?;
    let mut rules = Rules::default();
    rules.type_renames.insert(
        "fixture:api/legacy/type:item".into(),
        "fixture:api/common/type:item".into(),
    );
    rules
        .defaults
        .insert("fixture:api/legacy/type:item/count".into(), json!(1));
    let err = plan(&[&old, &new], &[rules.clone()]).expect_err("must require creates");
    assert!(err.contains("declare creates"), "unexpected error: {err}");

    rules.creates.insert("fixture:api/legacy/update".into());
    let routes = plan(&[&old, &new], &[rules])?;
    assert_eq!(routes.len(), 1);
    Ok(())
}

#[test]
fn explicit_removal_does_not_hide_other_breaks() -> Result<(), String> {
    let old = contract(2, "interface player { first: func(); second: func(); }")?;
    let new = contract(3, "interface player { second: func(); }")?;
    let empty = contract(3, "interface player {}")?;
    let rules = Rules {
        removed: BTreeSet::from(["fixture:api/player/first".into()]),
        ..Default::default()
    };
    assert!(plan(&[&old, &new], &[Rules::default()]).is_err());
    assert!(plan(&[&old, &old], std::slice::from_ref(&rules)).is_err());
    assert!(plan(&[&old, &empty], std::slice::from_ref(&rules)).is_err());
    let routes = plan(&[&old, &new], &[rules])?;
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].source, "fixture:api/player/second");
    Ok(())
}

#[test]
fn explicit_removal_covers_a_changed_operation() -> Result<(), String> {
    let old = contract(2, "interface player { first: func(); second: func(); }")?;
    let new = contract(
        3,
        "interface player { first: func(id: u32); second: func(); }",
    )?;
    let rules = Rules {
        removed: BTreeSet::from(["fixture:api/player/first".into()]),
        ..Default::default()
    };
    assert!(plan(&[&old, &new], &[Rules::default()]).is_err());
    let routes = plan(&[&old, &new], &[rules])?;
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].source, "fixture:api/player/second");
    Ok(())
}
