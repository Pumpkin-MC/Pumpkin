use super::*;

#[test]
fn core_event_inventory() {
    let events = collect().unwrap();
    for event in events.values() {
        assert_eq!(
            event.fields.iter().any(|f| f.name == "cancelled"),
            event.cancellable,
            "{}",
            event.path
        );
    }

    let join = &events["PlayerJoinEvent"];
    assert_eq!(
        join.path,
        "pumpkin_core::plugin::api::events::player::player_join::PlayerJoinEvent"
    );
    assert!(join.docs.as_ref().unwrap().contains("joining"));
    let fields: Vec<_> = join.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(fields, ["player", "join_message", "cancelled"]);
    assert_eq!(
        join.fields[0].ty,
        Type::Named {
            path: "std::sync::Arc".into(),
            args: vec![Type::named("pumpkin_core::entity::player::Player")],
        }
    );
    assert_eq!(join.fields[2].ty, Type::named("bool"));
    assert!(events.contains_key("ChunkLoad"));
    assert!(!events.contains_key("ServerListPingAddress"));
    assert!(events.contains_key("PacketReceivedEvent"));
    assert!(events.contains_key("PacketSentEvent"));

    let field = |event: &str, name: &str| {
        &events[event]
            .fields
            .iter()
            .find(|f| f.name == name)
            .unwrap()
            .ty
    };
    assert_eq!(
        *field("PrepareItemEnchantEvent", "level_requirements"),
        Type::Array {
            element: Box::new(Type::named("i32")),
            len: 3
        }
    );
    assert_eq!(
        *field("PacketSentEvent", "packet"),
        Type::Named {
            path: "std::sync::Arc".into(),
            args: vec![Type::Dyn(vec![
                "std::any::Any".into(),
                "Send".into(),
                "Sync".into()
            ])],
        }
    );
    assert_eq!(
        *field("EnchantItemEvent", "enchantments_to_add"),
        Type::Named {
            path: "Vec".into(),
            args: vec![Type::Tuple(vec![
                Type::Reference {
                    lifetime: Some("'static".into()),
                    mutable: false,
                    target: Box::new(Type::named("pumpkin_data::Enchantment")),
                },
                Type::named("i32")
            ])],
        }
    );
}

#[test]
fn grouped_imports_and_aliases() {
    let file = syn::parse_file(
        "use crate::{entity::player::{self as players, Player as P}, world::{self, World}};",
    )
    .unwrap();
    let names = Names::new("example::host", &file.items);
    let ty = syn::parse_quote!(Option<Vec<(P, World, players::Player, world::World)>>);
    let expected = syn::parse_quote!(
        Option<
            Vec<(
                example::entity::player::Player,
                example::world::World,
                example::entity::player::Player,
                example::world::World
            )>,
        >
    );
    assert_eq!(names.lower(&ty).unwrap(), names.lower(&expected).unwrap());
}

#[test]
fn invalid_events_report_the_source() {
    for (source, reason) in [
        (
            "#[cancellable] struct Bad { cancelled: bool }",
            "already adds cancelled",
        ),
        ("struct Bad { value: *const u8 }", "Bad.value"),
        ("struct Bad { #[cfg(unix)] platform: u8 }", "conditional"),
        ("struct Bad(u8);", "named fields"),
    ] {
        let item = syn::parse_str(source).unwrap();
        let err = parse_event(&item, "test::Bad".into(), &Names::default()).unwrap_err();
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn discovery_uses_the_derive_and_dispatch_name() {
    let file = syn::parse_file(
        r#"
        #[cfg(test)]
        mod tests { #[derive(Event)] struct Ignored {} }
        mod first {
            struct HelperEvent {}
            #[derive(Clone, pumpkin_macros::Event)]
            struct Tick {}
        }
        mod second {
            #[derive(Event)]
            struct Tick {}
        }
    "#,
    )
    .unwrap();
    let mut events = BTreeMap::new();
    let error = visit(Path::new("."), "test", &file.items, &mut events).unwrap_err();
    assert_eq!(events.len(), 1);
    assert!(error.contains("test::first::Tick") && error.contains("test::second::Tick"));
}

#[test]
fn writeback_annotations() {
    let policy = |source: &str| {
        let item = syn::parse_str(source).unwrap();
        parse_event(&item, "test::Tick".into(), &Names::default()).map(|e| e.writeback)
    };
    assert_eq!(policy("struct Tick {}").unwrap(), Writeback::Replace);
    assert_eq!(
        policy("#[cancellable] #[event(cancel_only)] struct Tick {}").unwrap(),
        Writeback::Only(vec!["cancelled".into()])
    );
    assert_eq!(policy(r#"#[event(writeback = "selective")] struct Tick { first: i32, #[event(writable)] next: i32 }"#).unwrap(), Writeback::Only(vec!["next".into()]));
    assert_eq!(
        policy(
            r#"#[cancellable] #[event(writeback = "selective")] struct Tick {
                #[event(extension = "details")] source: i32,
                #[event(writable_extension = "details")] output: i32,
            }"#,
        )
        .unwrap(),
        Writeback::Only(vec!["output".into(), "cancelled".into()])
    );
    for source in [
        "#[event(cancel_only)] struct Tick {}",
        r#"#[cancellable] #[event(cancel_only)] struct Tick { #[event(writable_extension = "details")] value: i32 }"#,
        "#[event()] struct Tick {}",
        r#"struct Tick { #[event(hidden = "unknown")] field: bool }"#,
        r#"struct Tick { #[event(default = "none")] #[event(writable)] field: bool }"#,
        "struct Tick { #[event(writable)] field: bool }",
        "#[cancellable] #[event(cancel_only)] struct Tick { #[event(writable)] field: bool }",
        "#[cancellable] #[event(cancel_only)] #[event(cancel_only)] struct Tick {}",
        r#"#[event(writeback = "typo")] struct Tick {}"#,
    ] {
        assert!(
            policy(source).unwrap_err().contains("test::Tick"),
            "{source}"
        );
    }
}

#[test]
fn aliased_event_macros_preserve_cancellation() {
    let file = syn::parse_file(
        "
        use pumpkin_macros::{Event as PayloadEvent, cancellable as cancel};
        #[cancel]
        #[derive(PayloadEvent, Clone)]
        #[event(cancel_only)]
        struct Tick {}
    ",
    )
    .unwrap();
    let mut events = BTreeMap::new();
    visit(Path::new("."), "test", &file.items, &mut events).unwrap();
    assert_eq!(events["Tick"].fields[0].name, "cancelled");
}
