use super::{Execution, Interface, Kind, collect, discover, discover_with_resources};
use crate::operations;
use std::{collections::BTreeMap, fs};
use wit_parser::{FunctionKind, Handle, InterfaceId, Resolve, Type, TypeDefKind};

fn render(api: &Interface) -> (Resolve, InterfaceId, String) {
    let source = format!("package test:fixture;\n{}", operations::wit(api));
    let mut resolve = Resolve::default();
    let package = resolve.push_str("fixture.wit", &source).unwrap();
    let interface = resolve.packages[package].interfaces[&api.name];
    let host = operations::host(api).unwrap();
    syn::parse2::<syn::File>(host.clone()).unwrap();
    (resolve, interface, host.to_string())
}

#[test]
fn discovers_an_unrelated_public_module_and_resolves_import_aliases() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("lib.rs"),
        "pub mod air_quality; mod hidden; pub mod helpers { pub fn internal() {} }",
    )
    .unwrap();
    let ignored = "use pumpkin_macros::api; #[api] pub fn hidden() {}";
    fs::write(root.join("hidden.rs"), ignored).unwrap();
    fs::write(root.join("unreachable.rs"), ignored).unwrap();
    fs::create_dir(root.join("air_quality")).unwrap();
    fs::write(
        root.join("air_quality/mod.rs"),
        r#"
        use pumpkin_macros::api as expose;
        use std::vec::Vec as Samples;
        use super::{HostContext as Ctx, HostResult as Host};
        #[expose]
        pub struct Reading { pub air_pressure: u32 }
        #[expose]
        pub enum Filter { All, Above(u32) }
        #[expose]
        pub fn recent(filter: Filter, ctx: &Ctx<'_>) -> Host<Samples<Reading>> { todo!() }
        #[other::api]
        pub fn unrelated() {}
        pub fn internal() {}
        "#,
    )
    .unwrap();
    let interfaces = collect(root).unwrap();
    let [api] = interfaces.as_slice() else {
        panic!("expected only air-quality, got {interfaces:?}");
    };
    assert_eq!(api.name, "air-quality");
    let (resolve, id, _) = render(api);
    let interface = &resolve.interfaces[id];
    assert_eq!(interface.functions.len(), 1);
    let recent = &interface.functions["recent"];
    assert_eq!(recent.params.len(), 1);
    assert_eq!(recent.params[0].ty, Type::Id(interface.types["filter"]));
    let Some(Type::Id(list)) = recent.result else {
        panic!("expected list of readings");
    };
    assert!(matches!(
        resolve.types[list].kind,
        TypeDefKind::List(Type::Id(item)) if item == interface.types["reading"]
    ));
}

#[test]
fn separates_resource_construction_static_methods_and_borrowed_receivers() {
    let api = discover(
        "meters",
        r#"
        use pumpkin_macros::api;
        pub struct Meter(u32);
        #[api(resource)]
        impl Meter {
            #[api(constructor)]
            pub fn open(value: u32) -> Self { Self(value) }
            pub fn new_pair(first: &Self, second: Self) -> Self { Self(first.0 + second.0) }
            pub fn read(&self) -> u32 { self.0 }
            pub fn reset(&mut self, ctx: &crate::HostContext<'_>) { self.0 = 0; }
            #[api(skip)]
            pub fn finish(self) {}
            fn helper(self) {}
        }
        "#,
    )
    .unwrap();
    let (resolve, id, host) = render(&api);
    let interface = &resolve.interfaces[id];
    let meter = interface.types["meter"];
    let functions = &interface.functions;
    assert_eq!(functions.len(), 4);
    assert_eq!(
        functions["[constructor]meter"].kind,
        FunctionKind::Constructor(meter)
    );
    let pair = &functions["[static]meter.new-pair"];
    assert_eq!(pair.kind, FunctionKind::Static(meter));
    for (param, expected) in pair
        .params
        .iter()
        .zip([Handle::Borrow(meter), Handle::Own(meter)])
    {
        let Type::Id(id) = param.ty else {
            panic!("expected handle")
        };
        assert!(matches!(resolve.types[id].kind, TypeDefKind::Handle(h) if h == expected));
    }
    assert_eq!(pair.params.len(), 2);
    assert_eq!(
        functions["[method]meter.read"].kind,
        FunctionKind::Method(meter)
    );
    assert_eq!(
        functions["[method]meter.reset"].kind,
        FunctionKind::Method(meter)
    );
    assert_eq!(functions["[method]meter.reset"].params.len(), 1);
    assert!(host.contains("api_snapshot"));
    assert_eq!(api.operations[3].kind, Kind::Method { mutable: true });
    assert!(host.contains("get_mut") && host.contains("take") && host.contains("drop"));
}

#[test]
fn context_is_injected_and_host_failures_stay_outside_guest_results() {
    let api = discover(
        "queries",
        r#"
        use pumpkin_macros::api;
        use crate::{HostContext, HostResult};
        #[api]
        pub fn count(ctx: &HostContext<'_>) -> HostResult<u32> { todo!() }
        #[api(blocking)]
        pub fn refresh(ctx: &HostContext<'_>, key: &str) -> HostResult<Result<(), String>> { todo!() }
        #[api]
        pub async fn query(id: u32, ctx: &HostContext<'_>) -> Result<u32, String> { todo!() }
        #[api]
        pub fn sample() -> Result<u32, ()> { Ok(1) }
        "#,
    )
    .unwrap();
    let (resolve, id, host) = render(&api);
    let functions = &resolve.interfaces[id].functions;
    let count = &functions["count"];
    assert!(count.params.is_empty());
    assert_eq!(count.result, Some(Type::U32));
    let Some(Type::Id(sample)) = functions["sample"].result else {
        panic!("expected guest result")
    };
    assert!(matches!(&resolve.types[sample].kind,
        TypeDefKind::Result(result) if result.ok == Some(Type::U32) && result.err.is_none()
    ));
    for (name, ty, ok) in [
        ("refresh", Type::String, None),
        ("query", Type::U32, Some(Type::U32)),
    ] {
        let function = &functions[name];
        assert_eq!(function.kind, FunctionKind::AsyncFreestanding);
        assert_eq!(function.params.len(), 1);
        assert_eq!(function.params[0].ty, ty);
        let Some(Type::Id(id)) = function.result else {
            panic!("expected guest result")
        };
        let TypeDefKind::Result(result) = &resolve.types[id].kind else {
            panic!("expected guest result")
        };
        assert_eq!(result.ok, ok);
        assert_eq!(result.err, Some(Type::String));
    }
    assert_eq!(api.operations[1].execution, Execution::Blocking);
    assert_eq!(api.operations[2].execution, Execution::Async);
    assert!(!api.operations[2].host_result);
    assert!(host.contains("run_blocking") && host.contains("in_active_context"));
    assert_eq!(host.matches("api_snapshot").count(), 2);
}

#[test]
fn rejects_inaccessible_exports_and_conflicting_annotations() {
    for (source, diagnostic) in [
        ("#[api] pub(crate) fn hidden() {}", "public"),
        ("#[api] pub type Numbers = Option<u32>;", "scalar"),
        ("#[api] pub enum Case { Invalid(()) }", "payload"),
        (
            "#[api] pub fn bad(ctx: &crate::HostContext<'static>) {}",
            "HostContext",
        ),
        ("#[api] pub struct Data { secret: u32 }", "secret"),
        ("#[api] pub struct Data { pub type_: u32 }", "field name"),
        (
            r#"struct Secret; #[api(resource)] impl Secret { pub fn read(&self) {} }"#,
            "public",
        ),
        ("#[api(blocking)] pub async fn both() {}", "blocking"),
        (
            "#[api(name = \"read\")] pub fn first() {} #[api] pub fn read() {}",
            "duplicate",
        ),
        ("#[api] pub fn wrong(ctx: &foreign::HostContext) {}", "ctx"),
    ] {
        let err = discover("probe", &format!("use pumpkin_macros::api; {source}")).unwrap_err();
        assert!(err.contains(diagnostic), "{source}: {err}");
    }
}

#[test]
fn rejects_unsupported_resource_ownership_before_generation() {
    for method in [
        "pub fn consume(self) {}",
        "pub fn nested_slice(value: Option<&[u8]>) {}",
        "pub fn handles(value: &[Self]) {}",
        "pub fn borrowed(&self) -> &[u8] { &[] }",
        "pub fn drop(&self) {}",
        "pub fn invalid(value: Vec<()>) {}",
        "#[api(constructor)] pub fn open() -> Self { Self } pub fn new() -> Self { Self }",
        "pub fn borrow(&self) -> &Self { self }",
        "pub fn nested(other: Option<Self>) {}",
        "pub fn alias(&mut self, other: &Self) {}",
        "pub async fn create() -> Self { Self }",
        "pub async fn wait(&self) {}",
        "#[api(constructor)] pub fn invalid() -> u32 { 1 }",
        "#[api(static_method)] pub fn invalid(&self) {}",
    ] {
        let source = format!(
            r#"use pumpkin_macros::api;
               pub struct Meter;
               #[api(resource)] impl Meter {{ {method} }}"#
        );
        assert!(discover("meters", &source).is_err(), "{method}");
    }
}

#[test]
fn shared_types_resolve_across_modules_in_any_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("lib.rs"), "pub mod reports; pub mod samples;").unwrap();
    fs::write(
        root.join("reports.rs"),
        r#"
        use pumpkin_macros::api;
        use super::samples::Reading as Value;
        #[api]
        pub struct Report { pub readings: Vec<Value> }
        #[api]
        pub fn latest() -> Option<Value> { None }
    "#,
    )
    .unwrap();
    let samples = root.join("samples.rs");
    fs::write(
        &samples,
        "use pumpkin_macros::api; #[api] pub struct Reading { pub amount: u32 }",
    )
    .unwrap();
    let interfaces = collect(root).unwrap();
    let mut resolve = Resolve::default();
    let source = format!(
        "package test:shared;\n{}\n{}",
        operations::wit(&interfaces[0]),
        operations::wit(&interfaces[1])
    );
    let package = resolve.push_str("test.wit", &source).unwrap();
    let map = &resolve.packages[package].interfaces;
    let source = resolve.interfaces[map["samples"]].types["reading"];
    let alias = resolve.interfaces[map["reports"]].types["reading"];
    assert!(matches!(resolve.types[alias].kind, TypeDefKind::Type(Type::Id(id)) if id == source));
    fs::write(
        &samples,
        r#"
        #[api(import = "sensor")] pub type Reading = native::Reading;
        #[api(import = "sensor")] pub type Internal = native::Internal;
        #[api] pub fn refresh() {}
    "#,
    )
    .unwrap();
    let interfaces = collect(root).unwrap();
    assert_eq!(
        interfaces[1].imports,
        [("sensor".into(), "Reading".into())].into()
    );
    fs::write(
        &samples,
        r#"
        #[api(import = "samples")] pub type Reading = native::Reading;
        #[api] pub fn refresh() {}
    "#,
    )
    .unwrap();
    assert!(
        collect(root)
            .unwrap_err()
            .contains("import must name another interface")
    );
    fs::write(&samples, "pub struct Reading { pub amount: u32 }").unwrap();
    assert!(
        collect(root)
            .unwrap_err()
            .contains("does not export API value Reading")
    );
}

#[test]
fn owned_fields_transfer_before_await_and_nested_handles_roll_back() {
    let declaration = r#"
        #[api(import = "cache")] pub type Entry = Internal;
        #[api] pub struct Request { pub entry: self::Entry, pub keys: Vec<(String,u32)> }
    "#;
    let api = discover_with_resources(
        &[("cache", "entry")],
        "lookup",
        &format!("{declaration} #[api] pub async fn run(request: Request) {{}}"),
    )
    .unwrap();
    let mut resolve = Resolve::default();
    resolve
        .push_str(
            "lookup.wit",
            &format!(
                "package test:fixture; interface cache {{ resource entry; }} {}",
                operations::wit(&api)
            ),
        )
        .unwrap();
    let host = operations::host(&api).unwrap().to_string();
    assert_eq!(host.matches("state . take").count(), 1);
    assert!(host.find("into_host (state)").unwrap() < host.find("in_active_context").unwrap());
    // Every argument is taken before any conversion error propagates.
    let pair = discover_with_resources(
        &[("cache", "entry")],
        "lookup",
        &format!(
            "{declaration}#[api] pub async fn pair(a: Request, b: Request) {{}}
            #[api] pub fn merge(items: Vec<Entry>, other: Option<Entry>) {{}}"
        ),
    )
    .unwrap();
    let host = operations::host(&pair).unwrap().to_string();
    let pair = &host[host.find("fn pair").unwrap()..];
    assert!(pair.find("let arg_1 = accessor").unwrap() < pair.find("let arg_0 = arg_0 ?").unwrap());
    let nested = discover_with_resources(
        &[("cache", "entry")],
        "lookup",
        &format!(
            "{declaration}
            #[api] pub struct Batch {{ pub entries: Vec<Entry>, pub first: Option<(Entry, u32)> }}
            #[api] pub enum Choice {{ Fixed(u8), Labeled((Entry, bool, f32)) }}
            #[api] pub fn choose(c: Choice) -> Result<Choice, String> {{ Ok(c) }}
            #[api] pub async fn many(a: Vec<Request>) -> Vec<Request> {{ a }}
            #[api] pub fn batch(b: Batch) -> Batch {{ b }}"
        ),
    )
    .unwrap();
    let host = operations::host(&nested).unwrap();
    syn::parse2::<syn::File>(host.clone()).unwrap();
    let host = host.to_string();
    assert!(host.contains("Request :: from_host"), "{host}");
    assert!(host.contains("break 'transfer_0 Err (error)"), "{host}");
    assert!(host.contains("item_0 . discard (state)"), "{host}");
    // Non-handle tuple elements pass through without a `Result` wrapper.
    assert!(!host.contains("let item_0_1 = item_0_1"), "{host}");
    assert!(
        host.contains("Ok :: < _ , wasmtime :: Error > (Err ("),
        "{host}"
    );
}

#[test]
fn owned_aggregates_generate_transfer_conversions() {
    let api = discover_with_resources(
        &[("cache", "entry")],
        "lookup",
        r#"
        #[api(import = "cache")] pub type Entry = Internal;
        #[api] pub enum Filter { All, Only(Entry) }
        #[api] pub struct Hit { pub key: Entry, pub value: Entry }
        #[api] pub async fn lookup(filter:Filter) -> Option<Hit> { None }
    "#,
    )
    .unwrap();
    let host = operations::host(&api).unwrap().to_string();
    assert_eq!(host.matches("fn into_host").count(), 2);
    assert_eq!(host.matches("fn from_host").count(), 2);
    assert!(host.contains("state . discard (field_key)"));
    assert!(host.contains("Hit :: from_host"));
}

#[test]
fn pair_results_evaluate_the_host_operation_once() {
    let api = discover("cursor", "#[api] pub fn advance() -> (u32,u32) { (1,2) }").unwrap();
    let (_, _, host) = render(&api);
    assert_eq!(host.matches(":: advance (").count(), 1);
}

#[test]
fn binary_aliases_preserve_docs_and_list_element_types() {
    let api = discover(
        "transport",
        r#"
        use pumpkin_macros::api;
        /// Encoded frame.
        #[api] pub type Frame = Vec<u8>;
        #[api] pub fn receive(data: Frame) -> Option<Frame> { None }
    "#,
    )
    .unwrap();
    let (resolve, interface, _) = render(&api);
    let frame = &resolve.types[resolve.interfaces[interface].types["frame"]];
    assert_eq!(frame.docs.contents.as_deref(), Some("Encoded frame."));
    assert!(matches!(frame.kind, TypeDefKind::List(Type::U8)));
}

#[test]
fn shared_resources_cannot_mutably_borrow_or_return_a_store_reference() {
    for operation in [
        "pub async fn escape(&self) -> &Self { self }",
        "pub async fn replace(&mut self) {}",
    ] {
        let source = format!(
            r#"
            pub struct Counter(pub Arc<Mutex<u32>>);
            #[api(resource,mapped)]
            impl Counter {{ {operation} }}
        "#
        );
        assert!(discover("counter", &source).is_err(), "{operation}");
    }
}

#[test]
fn imported_handle_borrows_cannot_escape_the_store_call() {
    let api = discover_with_resources(
        &[("items", "item")],
        "inventory",
        r#"
        #[api(import = "items")] pub type Item = std::sync::Arc<ItemData>;
        #[api] pub async fn inspect(item: &Item) {}
    "#,
    )
    .unwrap();
    let host = operations::host(&api).unwrap().to_string();
    assert!(host.find("get_res").unwrap() < host.find("async move").unwrap());
    for signature in [
        "pub fn leak() -> &Item { unreachable!() }",
        "pub fn nested(items: Vec<&Item>) {}",
        "pub fn leak_optional() -> Option<&Item> { None }",
        "pub fn nested_optional(items: Vec<Option<&Item>>) {}",
    ] {
        let source = format!(
            r#"#[api(import = "items")] pub type Item = std::sync::Arc<ItemData>; #[api] {signature}"#
        );
        assert!(
            discover_with_resources(&[("items", "item")], "inventory", &source).is_err(),
            "{signature}"
        );
    }
}

#[test]
fn optional_borrow_is_resolved_before_blocking_work() {
    let api = discover_with_resources(
        &[("items", "item")],
        "storage",
        r#"
        #[api(import = "items")] pub type Item = std::sync::Arc<ItemData>;
        #[api(blocking)] pub fn inspect(item: Option<&Item>) -> bool { item.is_some() }
        "#,
    )
    .unwrap();
    let host = operations::host(&api).unwrap().to_string();
    assert!(host.find("get_res").unwrap() < host.find("run_blocking").unwrap());
    assert!(!host.contains("take_res"));
    let wit = operations::wit(&api);
    assert!(wit.contains("use items.{item}"));
    assert!(wit.contains("option<borrow<item>>"));
}

#[test]
fn synchronous_transfers_reject_ambiguous_cleanup_and_error_policies() {
    for (operation, diagnostic) in [
        (
            "#[api(guest_allocation_error)] pub fn read() -> Result<Entry, u32> {}",
            "Result<owned handle, String>",
        ),
        (
            "#[api(guest_allocation_error)] pub fn check() -> Result<bool, String> {}",
            "Result<owned handle, String>",
        ),
    ] {
        let source = format!(r#"#[api(import = "entries")] pub type Entry = Data; {operation}"#);
        let error =
            discover_with_resources(&[("entries", "entry")], "reader", &source).unwrap_err();
        assert!(error.contains(diagnostic), "{error}");
    }
}

#[test]
fn mapped_resource_aliases_keep_distinct_receivers() {
    let source = r#"
        #[repr(transparent)]
        #[derive(ref_cast::RefCast)]
        pub struct View<T>(pub T);
        pub type Left = View<u32>;
        pub type Right = View<String>;
        #[api(resource, mapped)]
        impl Left { pub async fn value(&self) -> u32 { self.0 } }
        #[api(resource, mapped)]
        impl Right { pub fn value(&self) -> String { self.0.clone() } }
        #[api] pub fn consume(left: Left) {}
    "#;
    let api = discover("views", source).unwrap();
    let (resolve, id, host) = render(&api);
    assert!(host.contains("views :: View (receiver)"));
    assert!(host.contains("views :: Left :: value"));
    assert!(host.contains("let arg_0 = pumpkin_plugin_host :: views :: View ("));
    for alias in ["Left", "Right"] {
        assert!(host.contains(&format!(
            "views :: {alias} as ref_cast :: RefCast > :: From"
        )));
    }
    let interface = &resolve.interfaces[id];
    for name in ["left", "right"] {
        let method = &interface.functions[&format!("[method]{name}.value")];
        assert!(
            matches!(method.kind, FunctionKind::Method(ty) | FunctionKind::AsyncMethod(ty) if ty == interface.types[name])
        );
    }
    for invalid in ["type Left", "pub type Left<T>"] {
        assert!(discover("views", &source.replace("pub type Left", invalid)).is_err());
    }
}

#[test]
fn opaque_resource_uses_one_backing_alias_regardless_of_import_order() {
    let mut resolve = Resolve::default();
    resolve
        .push_str(
            "fixture.wit",
            "package test:fixture;
        interface storage { resource file; }
        world plugin { import storage; }",
        )
        .unwrap();
    let source = r#"
        #[api(import = "storage")] pub type File = std::sync::Arc<FileData>;
        #[api] pub fn size(file: &File) -> u64 { 1 }
    "#;
    let mut services = [
        discover_with_resources(&[("storage", "file")], "writes", source).unwrap(),
        discover_with_resources(&[("storage", "file")], "reads", source).unwrap(),
    ];
    let render = |apis: &[Interface]| {
        operations::opaque_handles(apis, &resolve)
            .unwrap()
            .to_string()
    };
    let output = render(&services);
    services.reverse();
    assert_eq!(output, render(&services));
    assert_eq!(output.matches("impl FromResource").count(), 1);
    assert!(output.contains("pumpkin_plugin_host :: reads :: File"));
    services[0] = discover_with_resources(
        &[("storage", "file")],
        "other",
        &source.replace("FileData", "OtherData"),
    )
    .unwrap();
    let error = operations::opaque_handles(&services, &resolve).unwrap_err();
    assert!(
        error.contains("other::File") && error.contains("writes::File"),
        "{error}"
    );
}

#[test]
fn workspace_values_round_trip_through_a_reexport() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let api = dir.path().join("host/src");
    let model = dir.path().join("model/src");
    fs::create_dir_all(&api)?;
    fs::create_dir_all(&model)?;
    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace.dependencies]\nexample-model={path='model'}",
    )?;
    fs::write(api.join("lib.rs"), "pub mod history;")?;
    fs::write(
        api.join("history.rs"),
        r#"
        use example_model::History as Input;
        /// Public mode.
        #[api(structural(Brief = "short"))]
        pub type View = example_model::model::Mode;
        #[api] pub fn echo(value: Input) -> example_model::model::History { value }
    "#,
    )?;
    fs::write(
        model.join("lib.rs"),
        "pub mod model; pub use model::History;",
    )?;
    let values = r#"
        pub type Entries = Vec<Option<Entry>>;
        pub enum Mode { Full, Brief }
        pub enum Entry { Snapshot(Mode), Message(String), Deleted }
        pub struct History { pub entries: Entries }
        pub struct Internal { pub ignored: usize }
    "#;
    fs::write(model.join("model.rs"), values)?;
    let interfaces = collect(&api)?;
    let history = &interfaces[0];
    let _ = render(history);
    let wit = operations::wit(history);
    assert!(wit.contains("entries: list<option<entry>>"));
    assert!(!wit.contains("internal"));
    assert!(wit.contains("/// Public mode.\n    enum view"));
    assert!(wit.contains("snapshot(view)"));
    let conversions = operations::value_conversions(history)?;
    let program = format!(
        r#"
        extern crate self as example_model;
        extern crate self as pumpkin_plugin_host;
        pub mod history {{ pub type View = crate::model::Mode; }}
        pub mod model {{ {values} }}
        pub use model::History;
        mod pumpkin {{ pub mod plugin {{ pub mod history {{
            pub enum View {{ Full, Short }}
            pub enum Entry {{ Snapshot(View), Message(String), Deleted }}
            pub struct History {{ pub entries: Vec<Option<Entry>> }}
        }} }} }}
        {conversions}
        fn main() {{
            use model::{{Entry,Mode}};
            let input=History{{entries:vec![None,Some(Entry::Snapshot(Mode::Brief)),Some(Entry::Message("hello".into())),Some(Entry::Deleted)]}};
            let wire:pumpkin::plugin::history::History=input.into();
            let output:History=wire.into();
            assert!(matches!(output.entries.as_slice(),[None,Some(Entry::Snapshot(Mode::Brief)),Some(Entry::Message(s)),Some(Entry::Deleted)] if s=="hello"));
        }}
    "#
    );
    let source = dir.path().join("probe.rs");
    let bin = dir.path().join("probe");
    fs::write(&source, program)?;
    assert!(
        std::process::Command::new("rustc")
            .arg("--edition=2024")
            .arg(&source)
            .arg("-o")
            .arg(&bin)
            .status()?
            .success()
    );
    assert!(std::process::Command::new(bin).status()?.success());
    fs::write(
        model.join("model.rs"),
        "pub enum Mode { Brief } pub struct History { pub nested: Vec<History> }",
    )?;
    assert!(collect(&api).unwrap_err().contains("recursive WIT value"));
    fs::write(
        model.join("lib.rs"),
        "pub mod model; #[cfg(feature = \"foo\")] pub use model::History;",
    )?;
    assert!(
        collect(&api)
            .unwrap_err()
            .contains("conditional or ambiguous Rust name History")
    );
    Ok(())
}

#[test]
fn structural_imports_check_field_order_before_emitting_glue()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let api = dir.path();
    fs::write(api.join("lib.rs"), "pub mod history; pub mod values;")?;
    fs::write(
        api.join("values.rs"),
        "pub struct Bounds { pub low: u32, pub high: u32 }",
    )?;
    fs::write(
        api.join("history.rs"),
        r#"
        #[api(import = "limits", name = "bounds", structural)]
        pub type Range = crate::values::Bounds;
        #[api] pub fn echo(value: Range) -> Range { value }
    "#,
    )?;
    let interfaces = collect(api)?;
    let def = &interfaces[0].structural[0].1;
    let render =
        |input| operations::structural_types(input, BTreeMap::from([("bounds".into(), def)]));
    let generated = render(
        "    record bounds {\n        high: u64,\n        /// Lower limit.\n        low: u32,\n    }\n",
    )?;
    assert_eq!(
        generated,
        "    record bounds {\n        /// Lower limit.\n        low: u32,\n        high: u32,\n    }\n"
    );
    assert_eq!(render(&generated)?, generated);
    assert_eq!(
        render(
            "    @since(version = 0.3.0)\n    record bounds {\n        high: u64,\n        /// Lower limit.\n        low: tuple<\n            u32, u64\n        >, // old type\n    }\n"
        )?,
        format!("    @since(version = 0.3.0)\n{generated}")
    );
    assert!(render("    // Generated type obsolete\n").is_err());
    assert!(render("    // Generated type bounds\n    // Generated type bounds\n").is_err());
    assert!(render("").is_err());
    for (fields, valid) in [
        ("low: u32, high: u32", true),
        ("high: u32, low: u32", false),
        ("low: u64, high: u32", false),
    ] {
        let mut package = Resolve::default();
        package.push_str(
            "limits.wit",
            &format!("package test:fixture; interface limits {{ record bounds {{ {fields} }} }}"),
        )?;
        assert_eq!(
            operations::imported_enums(&interfaces[0], &package).is_ok(),
            valid
        );
    }
    for (rename, message) in [
        ("lower = \"low\"", "unknown"),
        ("low = \"high\"", "duplicate"),
    ] {
        fs::write(
            api.join("history.rs"),
            format!("#[api(structural({rename}))] pub type Range = crate::values::Bounds;"),
        )?;
        assert!(collect(api).unwrap_err().contains(message));
    }
    Ok(())
}

#[test]
fn external_fields_require_one_exact_concrete_mapping() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(root.join("lib.rs"), "pub mod view; pub mod geometry;")?;
    fs::write(
        root.join("geometry.rs"),
        "pub struct Point<T>(T); pub struct Shape { pub end: Point<f64> }",
    )?;
    let input = r#"
        #[api(import = "coords", name = "position")]
        pub type Position = crate::geometry::Point<f64>;
        #[api(import = "shapes", structural)]
        pub type Shape = crate::geometry::Shape;
        #[api] pub fn draw(value: Shape) {}
    "#;
    let file = root.join("view.rs");
    fs::write(&file, input)?;
    let modules = collect(root)?;
    let generated = operations::structural_types(
        "    // Generated type shape\n",
        BTreeMap::from([("shape".into(), &modules[0].structural[0].1)]),
    )?;
    assert!(generated.contains("end: position,"));
    fs::write(&file, input.replace("Point<f64>", "Point<u32>"))?;
    assert!(collect(root).unwrap_err().contains("unsupported API type"));
    fs::write(
        &file,
        format!(
            r#"{input}
        #[api(import = "other", name = "vector")]
        pub type Vector = crate::geometry::Point<f64>;
    "#
        ),
    )?;
    assert!(collect(root).unwrap_err().contains("ambiguous API imports"));
    Ok(())
}

#[test]
fn conditional_skip_cannot_export_a_method() {
    let source = r#"
        #[cfg(feature="hidden")] use pumpkin_macros::api as ignore;
        pub struct Meter;
        #[api(resource)] impl Meter {
            #[ignore(skip)] pub fn hidden(&self) {}
        }
    "#;
    let error = discover("meters", source).unwrap_err();
    assert!(error.contains("ignore"), "{error}");
}

#[test]
fn imported_binary_alias_has_one_public_definition() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("lib.rs"),
        "pub mod ipc; pub mod bridge { #[api] pub fn send(message: crate::ipc::IpcMessage) {} }",
    )
    .unwrap();
    let path = root.join("ipc.rs");
    fs::write(&path, "#[api] pub type IpcMessage = Vec<u8>;").unwrap();
    let apis = collect(root).unwrap();
    let wit = apis.iter().map(operations::wit).collect::<String>();
    Resolve::default()
        .push_str("bridge.wit", &format!("package test:bridge; {wit}"))
        .unwrap();
    for invalid in [
        "",
        "type IpcMessage = Vec<u8>;",
        "#[api] pub type IpcMessage = Vec<u8>; #[api] pub type IpcMessage = String;",
    ] {
        fs::write(&path, invalid).unwrap();
        assert!(collect(root).is_err(), "{invalid}");
    }
}

#[test]
fn explicit_reexports_preserve_skips() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("lib.rs"),
        "pub use pumpkin_macros::api as export; pub mod meters;",
    )
    .unwrap();
    let source = r#"
        use super::export as hide;
        pub struct Meter;
        #[api(resource)] impl Meter {
            #[hide(skip)] pub fn hidden(&self) {}
            #[inline] pub fn read(&self) {}
        }
    "#;
    fs::write(root.join("meters.rs"), source).unwrap();
    assert_eq!(collect(root).unwrap()[0].operations.len(), 1);
    fs::write(
        root.join("prelude.rs"),
        "pub use pumpkin_macros::api as hide;",
    )
    .unwrap();
    fs::write(
        root.join("lib.rs"),
        "mod prelude; pub use pumpkin_macros::api as export; pub mod meters;",
    )
    .unwrap();
    for path in ["super::export", "crate::prelude::hide"] {
        fs::write(
            root.join("meters.rs"),
            source.replace("#[hide(skip)]", &format!("#[{path}(skip)]")),
        )
        .unwrap();
        assert_eq!(collect(root).unwrap()[0].operations.len(), 1, "{path}");
    }
    assert!(
        discover(
            "meters",
            &source
                .replace("super::export as hide", "super::*")
                .replace("hide(skip)", "hide(skip,)")
        )
        .is_err()
    );
}

#[test]
fn chained_macro_aliases_and_reexported_unsupported_items_resolve() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("lib.rs"),
        "pub use pumpkin_macros as pm; pub use pm::api as my_api; pub mod meters;",
    )
    .unwrap();
    for imports in [
        "use pumpkin_macros::api as hide;",
        "use pumpkin_macros as pm; use pm::api as hide;",
        "use pm::api as hide; use pumpkin_macros as pm;",
        "use crate::pm::api as hide;",
    ] {
        fs::write(
            root.join("meters.rs"),
            format!(
                r#"{imports}
                pub struct Meter;
                #[pumpkin_macros::api(resource)] impl Meter {{
                    #[hide(skip)] pub fn hidden(&self) {{}}
                    pub fn visible(&self) {{}}
                }}"#
            ),
        )
        .unwrap();
        let ops: Vec<_> = collect(root)
            .unwrap()
            .into_iter()
            .flat_map(|m| m.operations.into_iter().map(|o| o.name))
            .collect();
        assert_eq!(ops, ["visible"], "{imports}");
    }
    fs::write(
        root.join("meters.rs"),
        r#"
            #[cfg(feature="hidden")] use pumpkin_macros as pm;
            use pm::api as hide;
            pub struct Meter;
            #[pumpkin_macros::api(resource)] impl Meter {
                #[hide(skip)] pub fn hidden(&self) {}
            }
        "#,
    )
    .unwrap();
    assert!(collect(root).is_err());

    // Re-exported #[api] on unsupported items must be rejected at both crate root and module level.
    fs::write(
        root.join("meters.rs"),
        "#[crate::my_api] pub const BAD: u32 = 1;",
    )
    .unwrap();
    assert!(collect(root).is_err());

    // Ancestor crate re-export `pub use pumpkin_macros as pm;` used directly via `#[crate::pm::api(skip)]`.
    fs::write(
        root.join("lib.rs"),
        "pub use pumpkin_macros as pm; pub mod meters;",
    )
    .unwrap();
    fs::write(
        root.join("meters.rs"),
        r#"
            pub struct Meter;
            #[pumpkin_macros::api(resource)] impl Meter {
                pub fn visible(&self) {}
                #[crate::pm::api(skip)] pub fn hidden(&self) {}
            }
        "#,
    )
    .unwrap();
    let ops: Vec<_> = collect(root)
        .unwrap()
        .into_iter()
        .flat_map(|m| m.operations.into_iter().map(|o| o.name))
        .collect();
    assert_eq!(ops, ["visible"]);

    // Local `use self::a as b;` chained macro alias resolves even in standalone discover().
    let self_chained = discover(
        "meters",
        r#"
            use pumpkin_macros::api as a;
            use self::a as b;
            pub struct Meter;
            #[pumpkin_macros::api(resource)] impl Meter {
                pub fn visible(&self) {}
                #[b(skip)] pub fn hidden(&self) {}
            }
        "#,
    )
    .unwrap();
    assert_eq!(
        self_chained
            .operations
            .iter()
            .map(|o| o.name.as_str())
            .collect::<Vec<_>>(),
        ["visible"]
    );

    // Unrelated attributes with a `skip` argument must not be misclassified in a glob module.
    let unrelated = discover(
        "meters",
        r#"
            use super::*;
            #[api] pub struct Item { #[serde(skip)] pub id: u32 }
        "#,
    );
    assert!(unrelated.is_ok(), "{unrelated:?}");
}

#[test]
fn resource_methods_require_a_direct_borrow() {
    let api = |receiver: &str| {
        discover_with_resources(
            &[("actors", "actor")],
            "actions",
            &format!(
                r#"
        #[api(import = "actors")] pub type Actor = crate::Actor;
        #[api(resource_method)] pub async fn ping(actor: {receiver}, visible: bool) -> Result<(), String> {{ Ok(()) }}
    "#
            ),
        )
    };
    assert!(api("&Actor").is_ok());
    for invalid in ["Actor", "Option<&Actor>", "u32"] {
        assert!(api(invalid).is_err());
    }
}

#[test]
fn renders_frozen_v0_2_shapes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("lib.rs"), "pub mod realm;").unwrap();
    fs::write(
        root.join("realm.rs"),
        r#"
        use pumpkin_macros::api;
        pub const API_SINCE: &str = "0.1.0";
        pub const API_REEXPORTS: &[&str] = &["common.click-type"];
        #[api(flags)]
        pub struct Parts { pub cape: bool, pub left_sleeve: bool }
        #[api(since = "0.2.1")]
        pub enum Mode { Fast, Slow }
        #[api]
        pub struct Shape { pub r#type: Mode, pub size: (f64, f64, f64) }
        #[api(since = "0.2.1")]
        pub fn place(r#type: Mode, parts: Parts) -> (u8, u16, u32) { todo!() }
        #[api]
        pub type Position = (f64, f64, f64);
        #[api(since = "0.1.0", deprecated = "0.1.0")]
        pub type RawText = Vec<u8>;
        "#,
    )
    .unwrap();
    let interfaces = collect(root).unwrap();
    let [api] = interfaces.as_slice() else {
        panic!("expected realm, got {interfaces:?}");
    };
    let wit = operations::wit(api);
    for expected in [
        "use common.{click-type};",
        "flags parts {\n        cape,\n        left-sleeve,\n    }",
        "@since(version = 0.2.1)\n    enum mode {",
        "%type: mode,",
        "size: tuple<f64, f64, f64>,",
        "type position = tuple<f64, f64, f64>;",
        "@since(version = 0.1.0)\n    @deprecated(version = 0.1.0)\n    type raw-text = list<u8>;",
        "@since(version = 0.2.1)\n    place: func(%type: mode, parts: parts) -> tuple<u8, u16, u32>;",
    ] {
        assert!(wit.contains(expected), "missing {expected:?} in\n{wit}");
    }
    let host = operations::host(api).unwrap();
    syn::parse2::<syn::File>(host.clone()).unwrap();
    let host = host.to_string();
    assert!(host.contains("LEFT_SLEEVE"), "{host}");
    assert!(host.contains("type_"), "{host}");
}

#[test]
fn aliased_imports_keyword_methods_and_resource_lists() {
    let api = discover(
        "realm",
        r#"
        #[api(import = "packets", alias = "java-packet", mapped)]
        pub type ClientboundPacket = Packet;
        #[api(import = "other-packets", name = "clientbound-packet", alias = "bedrock-packet", mapped)]
        pub type BedrockPacket = Packet;
        pub struct Realm;
        #[api(resource)]
        impl Realm {
            pub fn r#move(&self, x: u32) {}
            pub fn all() -> Vec<Realm> { vec![] }
        }
        #[api]
        pub async fn send(java: ClientboundPacket, bedrock: BedrockPacket) {}
        "#,
    )
    .unwrap();
    let wit = operations::wit(&api);
    for expected in [
        "use packets.{clientbound-packet as java-packet};",
        "use other-packets.{clientbound-packet as bedrock-packet};",
        "move: func(x: u32);",
        "all: static func() -> list<realm>;",
        "send: async func(java: java-packet, bedrock: bedrock-packet);",
    ] {
        assert!(wit.contains(expected), "missing {expected:?} in\n{wit}");
    }
    let host = operations::host(&api).unwrap();
    syn::parse2::<syn::File>(host.clone()).unwrap();
    let host = host.to_string();
    assert!(host.contains("fn move_"), "{host}");
    assert!(host.contains("realm :: JavaPacket"), "{host}");
}

#[test]
fn handle_outputs_import_nested_handles_and_validate_other_members() {
    let declaration = r#"#[api(import = "cache")] pub type Entry = Internal;"#;
    let api = discover_with_resources(
        &[("cache", "entry")],
        "lookup",
        &format!(
            "{declaration}
            #[api] pub fn pair() -> (Entry, u32) {{ todo!() }}
            #[api] pub fn either() -> Result<Entry, Option<Entry>> {{ todo!() }}"
        ),
    )
    .unwrap();
    let wit = operations::wit(&api);
    assert!(wit.contains("use cache.{entry};"), "{wit}");
    let host = operations::host(&api).unwrap();
    syn::parse2::<syn::File>(host.clone()).unwrap();
    let host = host.to_string();
    let either = &host[host.find("fn either").unwrap()..];
    assert!(
        either.contains("map (| item_1 | state . add (item_1))"),
        "{either}"
    );
    assert!(
        discover_with_resources(
            &[("cache", "entry")],
            "lookup",
            &format!("{declaration} #[api] pub fn bad() -> (Entry, &'static str) {{ todo!() }}")
        )
        .is_err()
    );
}

#[test]
fn mapped_resource_parameters_use_their_own_wrapper() {
    let api = discover(
        "counters",
        r#"
        pub struct Counter(pub Arc<u32>);
        #[api(resource, mapped)]
        impl Counter { pub fn get(&self) -> u32 { 0 } }
        pub struct Gauge(pub Arc<u32>);
        #[api(resource, mapped)]
        impl Gauge { pub fn track(&self, counter: Counter) {} }
        #[api] pub fn consume(counter: Counter) {}
        #[api] pub fn inspect(counter: &Counter) {}
        "#,
    )
    .unwrap();
    let host = operations::host(&api).unwrap().to_string();
    for name in ["track", "consume", "inspect"] {
        let body = &host[host.find(&format!("fn {name} ")).unwrap()..];
        let body = &body[..body[3..].find("fn ").map_or(body.len(), |end| end + 3)];
        assert!(
            body.contains("let arg_0 = pumpkin_plugin_host :: counters :: Counter ("),
            "{body}"
        );
    }
}

#[test]
fn keyword_operations_escape_the_default_sdk_method_name() {
    let api = discover_with_resources(
        &[("objects", "actor")],
        "actions",
        r#"
        #[api(import = "objects")] pub type Actor = Internal;
        #[api(method)] pub fn r#move(actor: &Actor) {}
        "#,
    )
    .unwrap();
    assert_eq!(api.operations[0].name, "move");
    assert_eq!(api.operations[0].sdk_method.as_deref(), Some("move_"));
}

#[test]
fn resource_imports_resolve_before_signatures_and_across_sibling_modules() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("lib.rs"),
        r#"
        pub mod reader {
            #[api(import = "storage", name = "entry")] pub type File = crate::storage::Entry;
            #[api(import = "storage")] pub type Info = crate::storage::Info;
            #[api] pub enum Change { Added(File), Removed(Info) }
            #[api] pub struct Batch { pub changes: Vec<Option<Change>> }
            #[api] pub fn read(file: &File) -> Info {}
        }
        pub mod extra {
            pub const API_INTERFACE: &str = "storage";
            pub type Entry = crate::storage::Entry;
            #[api] pub fn all() -> Vec<Entry> {}
        }
        pub mod storage {
            pub type Entry = std::sync::Arc<Data>;
            #[api] pub struct Info { pub size: u32 }
            #[repr(transparent)]
            #[derive(ref_cast::RefCast)]
            pub struct EntryView(pub Entry);
            #[api(resource, name = "entry", mapped)]
            impl EntryView { pub fn size(&self) -> u32 {} }
            #[api] pub fn find() -> Option<Entry> {}
        }
    "#,
    )
    .unwrap();
    let apis = collect(root).unwrap();
    let reader = operations::wit(&apis[0]);
    let storage = operations::wit_group(&[&apis[1], &apis[2]]);
    assert_eq!(reader.matches("use storage.{entry};").count(), 1);
    assert!(reader.contains("use storage.{info};"));
    assert!(reader.contains("file: borrow<entry>"));
    assert!(!storage.contains("use storage."));
    assert_eq!(storage.matches("resource entry {").count(), 1);
    assert!(storage.contains("list<entry>"));
    let mut resolve = Resolve::default();
    resolve
        .push_str(
            "test.wit",
            &format!("package test:storage;\n{storage}\n{reader}"),
        )
        .unwrap();
    let host = operations::host(&apis[0]).unwrap().to_string();
    assert!(host.contains("state . take"));
    assert!(host.contains("state . add"));
}

#[test]
fn rejects_conflicting_and_invalid_resource_declarations() {
    for (source, expected) in [
        (
            r#"#[api(resource = "cache")] pub type Entry = Data;"#,
            "use import",
        ),
        (
            r#"#[api(resource, import = "cache")] pub type Entry = Data;"#,
            "local resource",
        ),
        (
            r#"#[api(resource)] pub type Entry = Data; #[api(resource, name = "entry")] impl View {}"#,
            "duplicate resource",
        ),
        (
            r#"#[api(resource, name = "entry")] impl View {} #[api] pub type Entry = u32;"#,
            "conflicting value",
        ),
        (
            r#"#[api(resource)] impl Missing {}"#,
            "missing local resource type",
        ),
        (
            r#"#[api(import = "cache", mapped)] pub type Entry = Data;"#,
            "value mappings",
        ),
        (
            r#"#[api(import = "missing")] pub type Unknown = Data; #[api] pub fn read(x: &Unknown) {}"#,
            "borrowed handle",
        ),
    ] {
        let error = discover_with_resources(&[("cache", "entry")], "reader", source).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn renamed_handles_keep_their_owner_when_projecting_methods() {
    let api = discover_with_resources(
        &[("storage", "file")],
        "reader",
        r#"
        #[api(import = "storage", name = "file", alias = "document")]
        pub type Document = crate::File;
        #[api] pub struct Folder { pub files: Vec<Document> }
        #[api] pub fn open(file: &Document) {}
        #[api(resource_method)] pub fn size(file: &Document) -> u32 {}
        "#,
    )
    .unwrap();
    let wit = operations::wit(&api);
    assert_eq!(wit.matches("use storage.").count(), 1);
    assert!(wit.contains("use storage.{file as document};"));
    assert!(wit.contains("files: list<document>"));
    assert!(wit.contains("file: borrow<document>"));
    assert_eq!(
        api.operations
            .iter()
            .find_map(|op| op.resource_method.clone()),
        Some(("storage".into(), "file".into()))
    );
}

#[test]
fn mirror_requires_a_rust_path() {
    for path in ["Color", "core_types::colors::Color"] {
        let source = format!("#[api(mirror = {path})] pub enum Tint {{ Red }}");
        discover("colors", &source).unwrap();
    }
    for path in ["\"Color\"", "42", "colors::", "Color<u8>", "Color::<u8>"] {
        let source = format!("#[api(mirror = {path})] pub enum Tint {{ Red }}");
        assert!(
            discover("colors", &source)
                .unwrap_err()
                .contains("mirror expects a Rust path")
        );
    }
}

#[test]
fn enum_conversions_are_declared_once_across_imports() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(root.join("lib.rs"), "pub mod event_types; pub mod gui;")?;
    fs::write(
        root.join("event_types.rs"),
        r#"
        #[api(import = "screens", generate_from)]
        pub type Screen = pumpkin_data::screen::WindowType;
    "#,
    )?;
    let gui = root.join("gui.rs");
    let mut package = Resolve::default();
    package.push_str(
        "screens.wit",
        "package test:gui; interface screens { enum screen { chest, furnace } }",
    )?;
    fs::write(
        &gui,
        r#"
        #[api(import = "screens")]
        pub type Screen = crate::event_types::Screen;
        #[api] pub fn open(screen: Screen) {}
    "#,
    )?;
    let modules = collect(root)?;
    assert_eq!(
        modules[1].imports,
        [("screens".into(), "Screen".into())].into()
    );
    let glue = operations::imported_enums(&modules[0], &package)?.to_string();
    assert_eq!(glue.matches("impl From").count(), 2);
    assert!(operations::imported_enums(&modules[1], &package)?.is_empty());

    fs::write(
        gui,
        r#"#[api(import = "screens", generate_from)] pub type Screen = external::Other;"#,
    )?;
    assert!(
        collect(root)
            .unwrap_err()
            .contains("duplicate enum mapping")
    );
    Ok(())
}

#[test]
fn wit_names_are_independent_of_from_generation() -> Result<(), Box<dyn std::error::Error>> {
    let mut package = Resolve::default();
    package.push_str(
        "common.wit",
        "package test:colors; interface common { enum named-color { red, blue } }",
    )?;
    for (rust, name) in [
        ("NamedColor", ""),
        ("NamedColor", r#", name = "named-color""#),
        ("Tint", r#", name = "named-color""#),
    ] {
        for mode in ["", ", generate_from"] {
            let api = discover(
                "text",
                &format!(
                    r#"
                #[api(import = "common"{name}{mode})] pub type {rust} = color::NamedColor;
                #[api] pub fn paint(color: {rust}) {{}}
            "#
                ),
            )?;
            assert_eq!(
                api.import_targets["color::NamedColor"],
                ("common".into(), "named-color".into())
            );
            assert_eq!(api.imports, [("common".into(), "NamedColor".into())].into());
            let glue = operations::imported_enums(&api, &package)?.to_string();
            if mode.is_empty() {
                assert!(glue.is_empty());
            } else {
                assert!(glue.contains(&format!("text :: {rust}")));
                assert!(glue.contains("common :: NamedColor"));
            }
        }
    }
    Ok(())
}

#[test]
fn conversion_only_enums_can_share_a_name_across_interfaces()
-> Result<(), Box<dyn std::error::Error>> {
    let api = discover(
        "events",
        r#"
        #[api(import = "left", name = "state", generate_from)]
        pub type LeftState = native::LeftState;
        #[api(import = "right", name = "state", generate_from)]
        pub type RightState = native::RightState;
    "#,
    )?;
    let mut package = Resolve::default();
    package.push_str(
        "states.wit",
        "package test:states;
        interface left { enum state { open } }
        interface right { enum state { connected } }",
    )?;
    let glue = operations::imported_enums(&api, &package)?.to_string();
    assert!(glue.contains("left :: State > for pumpkin_plugin_host :: events :: LeftState"));
    assert!(glue.contains("right :: State > for pumpkin_plugin_host :: events :: RightState"));
    Ok(())
}

#[test]
fn rust_only_aliases_are_not_implicitly_exported() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for (ty, provider) in [
        (
            "Packet",
            r#"
            #[api(import = "packets", mapped)] pub type Packet = Option<Bytes>;
            #[api] pub async fn receive(packet: Packet) {}
        "#,
        ),
        (
            "NbtOutput",
            r#"
            #[api(import = "common", name = "nbt-tree")] pub type NbtOutput = native::NbtTag;
            #[api] pub fn read() -> NbtOutput {}
        "#,
        ),
        (
            "Hand",
            r#"#[api(import = "common")] pub type Hand = native::Hand;"#,
        ),
        (
            "Pose",
            r#"
            #[api(owner = "common")] pub enum Pose { Standing }
            #[api] pub fn refresh() {}
        "#,
        ),
    ] {
        fs::write(
            root.join("lib.rs"),
            format!(
                r#"
            pub mod provider {{ {provider} }}
            pub mod consumer {{
                #[api] pub async fn send(value: crate::provider::{ty}) {{}}
            }}
        "#
            ),
        )?;
        assert!(
            collect(root)
                .unwrap_err()
                .contains(&format!("provider does not export API value {ty}"))
        );
    }
    Ok(())
}

#[test]
fn host_enum_conversions_cannot_be_generated_twice() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("lib.rs"),
        r#"
        pub mod common {
            #[api] pub enum Pose { Standing, Swimming }
        }
        pub mod player {
            #[api(import = "common", generate_from)] pub type Pose = crate::common::Pose;
        }
    "#,
    )
    .unwrap();
    assert!(
        collect(root)
            .unwrap_err()
            .contains("common.pose already has generated conversions")
    );
}

#[test]
fn imported_enum_cases_are_checked_against_the_resolved_wit()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(
        root.join("lib.rs"),
        "pub mod native; pub mod common; pub mod events;",
    )?;
    fs::write(root.join("native.rs"), "pub enum Hand { Left, Right }")?;
    fs::write(
        root.join("common.rs"),
        r#"
        #[api(structural)] pub type Hand = crate::native::Hand;
        #[api(mapped)] pub type Mode = native::Mode;
    "#,
    )?;
    fs::write(
        root.join("events.rs"),
        r#"
        #[api(import = "common", name = "hand", constants = external::Hands)]
        pub type Side = &'static external::Hands;
        #[api(import = "common", generate_from)] pub type Mode = external::Mode;
    "#,
    )?;
    let modules = collect(root)?;
    let mut package = Resolve::default();
    package.push_str(
        "common.wit",
        "package test:values;
        interface common { enum hand { left, right } enum mode { easy, hard } }",
    )?;
    let glue = operations::imported_enums(&modules[1], &package)?.to_string();
    assert!(glue.contains("& external :: Hands :: LEFT"));
    assert!(glue.contains("events :: Mode :: Hard"));

    fs::write(
        root.join("events.rs"),
        r#"#[api(import = "common", generate_from)] pub type Hand = crate::native::Hand;"#,
    )?;
    assert!(
        collect(root)
            .unwrap_err()
            .contains("common.hand already has generated conversions")
    );
    Ok(())
}
