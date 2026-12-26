//! Opt-in Rust operations. Rust execution and the exposed WIT call kind are separate.
mod sources;
use crate::{
    events::{Type, types::Names},
    extract_doc_comments,
};
use heck::{ToKebabCase, ToSnakeCase, ToUpperCamelCase};
use serde::Serialize;
use sources::Sources;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::{fs, path::Path};
use syn::{Attribute, FnArg, ImplItem, Item, Pat, ReturnType, Signature, Visibility};

fn valid_version(version: &str) -> bool {
    version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| part.parse::<u64>().is_ok_and(|n| n.to_string() == part))
}

fn valid_identifier(name: &str) -> bool {
    // A Rust keyword such as `r#type` maps to the escaped WIT name `%type`.
    if let Some(keyword) = name.strip_prefix("r#") {
        return syn::parse_str::<syn::Ident>(keyword).is_err()
            && keyword.bytes().all(|b| b.is_ascii_lowercase())
            && wit_parser::validate_id(keyword).is_ok();
    }
    wit_parser::validate_id(&name.to_kebab_case()).is_ok()
        && syn::parse_str::<syn::Ident>(&name.to_snake_case()).is_ok()
        && name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
}

#[derive(Default)]
struct Attr {
    structural: bool,
    generate_from: bool,
    constants: Option<String>,
    renames: BTreeMap<String, String>,
    mapped: bool,
    import: Option<String>,
    owner: Option<String>,
    resource: bool,
    name: Option<String>,
    skip: bool,
    blocking: bool,
    constructor: bool,
    static_method: bool,
    resource_method: bool,
    method: Option<Option<String>>,
    guest_allocation_error: bool,
    mirror: bool,
    flags: bool,
    alias: Option<String>,
    gate: Gate,
}

impl Attr {
    fn operation_only(&self) -> bool {
        self.method.is_some()
            || self.resource_method
            || self.guest_allocation_error
            || self.blocking
            || self.constructor
            || self.static_method
    }
}

fn resolve_attr(
    attrs: &[Attribute],
    names: &Names,
    sources: Option<&RefCell<Sources>>,
) -> Result<Option<Attr>, String> {
    if attrs.iter().any(|a| a.path().is_ident("cfg_attr")) {
        return Err("conditional API metadata is unsupported".into());
    }
    let mut found = None;
    for attr in attrs {
        let mut path = names.path(attr.path())?;
        if let Some(sources) = sources
            && path.starts_with("pumpkin_plugin_host::")
        {
            path = sources.borrow_mut().resolve_macro(path)?;
        }
        if matches!(path.as_str(), "api" | "pumpkin_macros::api") {
            if found.replace(attr).is_some() {
                return Err("duplicate #[api]".into());
            }
        } else if names.glob
            && let Some(ident) = attr.path().get_ident()
            && *ident == path
            && !matches!(
                path.as_str(),
                "allow"
                    | "warn"
                    | "deny"
                    | "forbid"
                    | "expect"
                    | "doc"
                    | "cfg"
                    | "cfg_attr"
                    | "derive"
                    | "deprecated"
                    | "must_use"
                    | "inline"
                    | "cold"
                    | "repr"
                    | "test"
                    | "ignore"
                    | "should_panic"
                    | "serde"
            )
            && attr
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .is_ok_and(|args| {
                    !args.is_empty()
                        && args.iter().all(|arg| {
                            arg.path().get_ident().is_some_and(|id| {
                                matches!(
                                    id.to_string().as_str(),
                                    "skip"
                                        | "blocking"
                                        | "constructor"
                                        | "static_method"
                                        | "resource_method"
                                        | "method"
                                        | "name"
                                        | "resource"
                                        | "owner"
                                        | "import"
                                        | "mapped"
                                        | "structural"
                                        | "generate_from"
                                        | "constants"
                                        | "guest_allocation_error"
                                        | "mirror"
                                        | "since"
                                        | "deprecated"
                                        | "flags"
                                        | "alias"
                                )
                            })
                        })
                        && args.iter().any(|arg| arg.path().is_ident("skip"))
                })
        {
            return Err(format!(
                "{path}: import the API macro explicitly instead of using a glob"
            ));
        }
    }
    let Some(attr) = found else { return Ok(None) };
    let mut opts = Attr::default();
    if !matches!(attr.meta, syn::Meta::Path(_)) {
        let mut seen = BTreeSet::new();
        attr.parse_nested_meta(|meta| {
            let key = meta.path.require_ident()?.to_string();
            if !seen.insert(key.clone()) {
                return Err(meta.error("duplicate API option"));
            }
            match key.as_str() {
                "resource" => {
                    if meta.input.peek(syn::Token![=]) {
                        return Err(meta.error("use import = ... for a foreign type, or resource with optional name = ... for a local impl"));
                    }
                    opts.resource = true;
                }
                "name" | "import" | "owner" | "alias" => {
                    let value = meta.value()?.parse::<syn::LitStr>()?.value();
                    if !valid_identifier(&value) || value.to_kebab_case() != value {
                        return Err(meta.error("expected a kebab-case identifier"));
                    }
                    match key.as_str() {
                        "import" => opts.import = Some(value),
                        "owner" => opts.owner = Some(value),
                        "name" => opts.name = Some(value),
                        _ => opts.alias = Some(value),
                    }
                }
                "constants" => {
                    opts.constants = Some(
                        names
                            .path(&meta.value()?.parse::<syn::Path>()?)
                            .map_err(|e| meta.error(e))?,
                    )
                }
                "structural" => {
                    opts.structural = true;
                    if meta.input.peek(syn::token::Paren) {
                        meta.parse_nested_meta(|field| {
                            let rust = field.path.require_ident()?.to_string();
                            let wire = field.value()?.parse::<syn::LitStr>()?.value();
                            if !valid_identifier(&wire) || wire.to_kebab_case() != wire {
                                return Err(field.error("expected a kebab-case identifier"));
                            }
                            if opts.renames.insert(rust, wire).is_some() {
                                return Err(field.error("duplicate structural member"));
                            }
                            Ok(())
                        })?;
                    }
                }
                "resource_method" => opts.resource_method = true,
                "method" => {
                    opts.method = Some(if meta.input.peek(syn::Token![=]) {
                        let name = meta.value()?.parse::<syn::LitStr>()?.value();
                        if name != name.to_snake_case()
                            || syn::parse_str::<syn::Ident>(&name).is_err()
                        {
                            return Err(meta.error("expected a Rust method name in snake_case"));
                        }
                        Some(name)
                    } else {
                        None
                    });
                }
                "since" | "deprecated" => {
                    let version = meta.value()?.parse::<syn::LitStr>()?.value();
                    if !valid_version(&version) {
                        return Err(meta.error("expected a MAJOR.MINOR.PATCH version"));
                    }
                    if key == "since" {
                        opts.gate.since = Some(version);
                    } else {
                        opts.gate.deprecated = Some(version);
                    }
                }
                "generate_from" => opts.generate_from = true,
                "mapped" => opts.mapped = true,
                "flags" => opts.flags = true,
                "mirror" => {
                    let input = meta.value()?;
                    syn::Path::parse_mod_style(input).map_err(|_| {
                        meta.error("mirror expects a Rust path, such as mirror = module::Enum")
                    })?;
                    if input.peek(syn::Token![<]) {
                        return Err(meta.error("mirror expects a Rust path without generic arguments"));
                    }
                    opts.mirror = true;
                }
                "skip" => opts.skip = true,
                "guest_allocation_error" => opts.guest_allocation_error = true,
                "blocking" => opts.blocking = true,
                "constructor" => opts.constructor = true,
                "static_method" => opts.static_method = true,
                _ => return Err(meta.error("unknown API option")),
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        if opts.resource {
            if seen
                .iter()
                .any(|k| !matches!(k.as_str(), "resource" | "name" | "mapped"))
            {
                return Err(
                    "resource declares a local resource and only accepts name and mapped".into(),
                );
            }
            return Ok(Some(opts));
        }
        if opts.mirror && seen.len() != 1 {
            return Err("mirror cannot be combined with other API options".into());
        }
        if opts.owner.is_some() && seen.len() != 1 {
            return Err("owner cannot be combined with other API options".into());
        }
        if opts.resource_method
            && seen.iter().any(|option| {
                !matches!(
                    option.as_str(),
                    "resource_method" | "name" | "blocking" | "guest_allocation_error"
                )
            })
        {
            return Err("conflicting resource method options".into());
        }
        if opts.import.is_some() {
            // The source name is independent of the import's conversion mode.
            seen.remove("import");
            seen.remove("name");
            if opts.alias.is_some() {
                seen.remove("alias");
                if seen.iter().any(|key| key != "mapped") {
                    return Err("alias only supports import, name and mapped".into());
                }
            } else if seen.len() > 1
                || seen.iter().any(|key| {
                    !matches!(
                        key.as_str(),
                        "structural" | "constants" | "generate_from" | "mapped"
                    )
                })
            {
                return Err("conflicting API import options".into());
            }
            return Ok(Some(opts));
        }
        if opts.generate_from || opts.constants.is_some() || opts.alias.is_some() {
            return Err("generate_from, constants and alias require an import".into());
        }
        if ((opts.skip || opts.mapped || opts.structural) && seen.len() != 1)
            || (opts.constructor && (opts.static_method || opts.name.is_some()))
        {
            return Err("conflicting API options".into());
        }
    }
    Ok(Some(opts))
}

#[derive(Debug, Serialize, PartialEq, Eq, Clone, Copy)]
pub enum Kind {
    Function,
    Method { mutable: bool },
    Static,
    Constructor,
}

#[derive(Debug, Serialize, PartialEq, Eq, Clone, Copy)]
pub enum Execution {
    Sync,
    Blocking,
    Async,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub enum Value {
    Unit,
    Scalar(String),
    Str,
    Named(String),
    Alias(String),
    Tuple(Vec<Value>),
    OwnedField {
        module: String,
        name: String,
    },
    BorrowedField {
        module: String,
        name: String,
    },
    Mapped {
        module: Option<String>,
        name: String,
    },
    OwnedRecord(String),
    Imported {
        module: String,
        name: String,
    },
    Resource {
        name: String,
        borrowed: bool,
    },
    List(Box<Value>),
    Slice(Box<Value>),
    Option(Box<Value>),
    Result(Box<Value>, Box<Value>),
}

#[derive(Debug, Serialize)]
pub enum Parameter {
    Context { snapshot: bool },
    Guest(String, Value),
}

#[derive(Debug, Serialize)]
pub struct Operation {
    /// Explicit Rust SDK convenience method. Does not change the wire signature.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sdk_method: Option<String>,
    pub resource_method: Option<(String, String)>,
    pub path: String,
    pub name: String,
    pub resource: Option<String>,
    pub kind: Kind,
    pub docs: Option<String>,
    pub execution: Execution,
    pub params: Vec<Parameter>,
    pub result: Value,
    pub host_result: bool,
    pub guest_allocation_error: bool,
    #[serde(skip_serializing_if = "Gate::is_empty")]
    pub gate: Gate,
}

/// Item-level WIT version gates, for items added or deprecated after their interface.
#[derive(Debug, Default, Serialize, PartialEq, Eq, Clone)]
pub struct Gate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<String>,
}

impl Gate {
    pub fn is_empty(&self) -> bool {
        self.since.is_none() && self.deprecated.is_none()
    }
}

#[derive(Debug, Serialize)]
pub struct Field {
    pub rust_name: Option<String>,
    pub name: String,
    pub docs: Option<String>,
    pub ty: Value,
    #[serde(skip_serializing_if = "Gate::is_empty")]
    pub gate: Gate,
}

#[derive(Debug, Serialize)]
pub struct Definition {
    pub rust: Option<String>,
    pub name: String,
    pub docs: Option<String>,
    pub variant: bool,
    /// A record of `bool` fields declared as WIT `flags`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub flags: bool,
    pub fields: Vec<Field>,
    /// Extra Rust unit variants that encode as an existing WIT case.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub enum_aliases: Vec<(String, String)>,
    #[serde(skip_serializing_if = "Gate::is_empty")]
    pub gate: Gate,
}

#[derive(Debug, Serialize)]
pub struct EnumImport {
    pub name: String,
    pub owner: String,
    /// A constant namespace only defines guest-to-host conversion. Values need not be unique.
    pub constants: Option<(String, bool)>,
}

#[derive(Debug, Serialize)]
pub struct Handle {
    pub owner: String,
    pub name: String,
    pub ty: Type,
}

#[derive(PartialEq, Eq)]
enum Declaration {
    Resource,
    Converted {
        rust: String,
        target: Option<String>,
    },
    Value,
}

type Declarations = BTreeMap<(String, String), Declaration>;

// Resolve imports against all modules of an interface, regardless of source order.
fn index_declarations(
    declarations: &mut Declarations,
    interface: &str,
    items: &[Item],
    names: &Names,
    sources: Option<&RefCell<Sources>>,
) -> Result<(), String> {
    for item in items {
        let attrs = match item {
            Item::Impl(i) => &i.attrs,
            Item::Type(t) => &t.attrs,
            Item::Struct(s) => &s.attrs,
            Item::Enum(e) => &e.attrs,
            _ => continue,
        };
        let Some(opts) = resolve_attr(attrs, names, sources)? else {
            continue;
        };
        if opts.import.is_some() {
            if opts.import.as_deref() == Some(interface) {
                return Err(format!("{interface}: import must name another interface"));
            }
            continue;
        }
        let (name, kind) = match item {
            Item::Impl(i) if opts.resource => (resource_name(i, &opts)?, Declaration::Resource),
            Item::Type(t) if opts.resource && !opts.mapped && opts.name.is_none() => {
                (t.ident.to_string().to_kebab_case(), Declaration::Resource)
            }
            _ if opts.resource => {
                return Err(
                    "use #[api(resource)] on a retained handle alias or resource impl".into(),
                );
            }
            Item::Type(t) if opts.structural => {
                let Type::Named { path, .. } = names.lower(&t.ty)? else {
                    return Err(format!("{}: expected a concrete Rust type", t.ident));
                };
                (
                    t.ident.to_string().to_kebab_case(),
                    Declaration::Converted {
                        rust: names.path(&syn::Path::from(t.ident.clone()))?,
                        target: Some(path),
                    },
                )
            }
            Item::Type(t) => (t.ident.to_string().to_kebab_case(), Declaration::Value),
            Item::Struct(s) => (s.ident.to_string().to_kebab_case(), Declaration::Value),
            Item::Enum(e) => {
                let kind = if e.variants.iter().all(|v| v.fields.is_empty()) {
                    Declaration::Converted {
                        rust: names.path(&syn::Path::from(e.ident.clone()))?,
                        target: None,
                    }
                } else {
                    Declaration::Value
                };
                (e.ident.to_string().to_kebab_case(), kind)
            }
            _ => continue,
        };
        let owner = opts.owner.as_deref().unwrap_or(interface);
        let resource = kind == Declaration::Resource;
        if let Some(previous) = declarations.insert((owner.into(), name.clone()), kind)
            && (previous == Declaration::Resource || resource)
        {
            return Err(format!(
                "{owner}.{name}: duplicate resource or conflicting value declaration"
            ));
        }
    }
    Ok(())
}

fn resource_name(item: &syn::ItemImpl, opts: &Attr) -> Result<String, String> {
    let syn::Type::Path(ty) = item.self_ty.as_ref() else {
        return Err("expected resource type".into());
    };
    let ident = &ty
        .path
        .segments
        .last()
        .ok_or("missing resource type")?
        .ident;
    Ok(opts
        .name
        .clone()
        .unwrap_or_else(|| ident.to_string().to_kebab_case()))
}

#[derive(Debug, Serialize)]
struct ValueImport {
    owner: String,
    name: String,
    mapped: bool,
}

#[derive(Debug, Serialize)]
pub struct Interface {
    pub structural: Vec<(String, Definition)>,
    pub owned_types: Vec<(String, Definition)>,
    pub external_wit: bool,
    pub aliases: Vec<Field>,
    /// Rust alias path to its source interface, WIT type and conversion mode.
    value_imports: BTreeMap<String, ValueImport>,
    /// WIT resource name to Rust wrapper constructor, resolved through type aliases.
    pub mapped_resources: BTreeMap<String, String>,
    pub imported_enums: BTreeMap<String, EnumImport>,
    /// Rust types outside the host crate that convert to a WIT type through `From`.
    pub import_targets: BTreeMap<String, (String, String)>,
    pub handles: BTreeMap<String, Handle>,
    pub handle_imports: BTreeSet<(String, String)>,
    pub since: Option<String>,
    pub module: String,
    pub name: String,
    pub types: Vec<Definition>,
    pub imports: BTreeSet<(String, String)>,
    /// Published `use` items kept in the interface even when nothing in it refers to them.
    pub reexports: BTreeSet<(String, String)>,
    /// `use source.{name as alias}` imports, as (source, name, alias).
    pub import_aliases: BTreeSet<(String, String, String)>,
    #[serde(skip)]
    pub sibling_refs: BTreeSet<String>,
    pub resources: BTreeMap<String, String>,
    pub operations: Vec<Operation>,
}

impl Interface {
    /// Returns whether this Rust module emits declarations in its own WIT interface.
    pub fn has_local_wit(&self) -> bool {
        self.external_wit
            || !self.types.is_empty()
            || !self.aliases.is_empty()
            || !self.resources.is_empty()
            || !self.reexports.is_empty()
            || self
                .operations
                .iter()
                .any(|op| op.resource_method.is_none())
    }
}

fn external_target(ty: &Type) -> Option<String> {
    match ty {
        Type::Named { path, args }
            if args.is_empty()
                && path.contains("::")
                && !path.starts_with("pumpkin_plugin_host::") =>
        {
            Some(path.clone())
        }
        _ => None,
    }
}

/// WIT owner interface and type name, keyed by Rust path.
type ImportTargets = BTreeMap<String, (String, String)>;

static IMPORT_TARGETS: std::sync::OnceLock<Result<ImportTargets, String>> =
    std::sync::OnceLock::new();

fn insert_import_target(
    targets: &mut ImportTargets,
    path: String,
    target: (String, String),
) -> Result<(), String> {
    if let Some(other) = targets.get(&path)
        && *other != target
    {
        return Err(format!(
            "{path}: conflicting WIT types {}.{} and {}.{}",
            other.0, other.1, target.0, target.1
        ));
    }
    targets.insert(path, target);
    Ok(())
}

fn merge_import_targets(interfaces: &[Interface]) -> Result<ImportTargets, String> {
    let mut targets = BTreeMap::new();
    for interface in interfaces {
        for (path, target) in &interface.import_targets {
            insert_import_target(&mut targets, path.clone(), target.clone())?;
        }
    }
    Ok(targets)
}

/// Rust types the host converts to WIT through `From`, keyed by Rust path.
/// Reuses the host crate already parsed by [`collect`] when it ran first.
pub(crate) fn import_targets() -> Result<&'static ImportTargets, String> {
    IMPORT_TARGETS
        .get_or_init(|| merge_import_targets(&collect_modules(Path::new(SOURCE))?))
        .as_ref()
        .map_err(Clone::clone)
}

fn unconditional(attrs: &[Attribute]) -> Result<(), String> {
    if attrs
        .iter()
        .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
    {
        return Err("conditional API declaration".into());
    }
    Ok(())
}

pub const SOURCE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/pumpkin-plugin-host/src"
);

/// Only reachable, public modules with explicit exports contribute interfaces.
pub fn collect(root: &Path) -> Result<Vec<Interface>, String> {
    let interfaces = collect_modules(root)?;
    let merged = merge_import_targets(&interfaces)?;
    if root == Path::new(SOURCE) {
        let _ = IMPORT_TARGETS.set(Ok(merged));
    }
    Ok(interfaces)
}

fn collect_modules(root: &Path) -> Result<Vec<Interface>, String> {
    let read =
        |path: &Path| fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()));
    let file = syn::parse_file(&read(&root.join("lib.rs"))?).map_err(|e| e.to_string())?;
    let sources = RefCell::new(Sources::new(root)?);
    let mut interfaces = Vec::new();
    let names = Names::new("pumpkin_plugin_host", &file.items);
    let mut parsed = Vec::new();
    let mut module_interfaces = BTreeMap::new();
    let mut declarations = Declarations::default();
    for item in file.items {
        reject_unsupported(&item, &names, Some(&sources), true)?;
        let Item::Mod(module) = item else { continue };
        if !matches!(module.vis, Visibility::Public(_)) {
            continue;
        }
        let name = module.ident.to_string();
        unconditional(&module.attrs).map_err(|e| format!("{name}: {e}"))?;
        if module.attrs.iter().any(|a| a.path().is_ident("path")) {
            return Err(format!("{name}: unsupported module path override"));
        }
        let path = root.join(format!("{name}.rs"));
        let items = if let Some((_, items)) = module.content {
            items
        } else {
            let dir = root.join(&name).join("mod.rs");
            let path = if path.is_file() { path } else { dir };
            syn::parse_file(&read(&path)?)
                .map_err(|e| e.to_string())?
                .items
        };
        let iface = parse_api_interface(&items)
            .map_err(|e| format!("{name}: {e}"))?
            .unwrap_or_else(|| name.to_kebab_case());
        let mut local = Names::new(&format!("pumpkin_plugin_host::{name}"), &items);
        local.expand_parent(&names);
        index_declarations(&mut declarations, &iface, &items, &local, Some(&sources))
            .map_err(|e| format!("{name}: {e}"))?;
        module_interfaces.insert(name.clone(), iface);
        parsed.push((name, items, local));
    }
    let mut enum_bindings = BTreeSet::new();
    for (name, items, local) in parsed {
        let interface = analyze(
            &name,
            &items,
            Some(&sources),
            local,
            Some(&module_interfaces),
            &declarations,
            &mut enum_bindings,
        )
        .map_err(|e| format!("{name}: {e}"))?;
        if !interface.has_local_wit()
            && interface.value_imports.is_empty()
            && interface.handles.is_empty()
            && interface.operations.is_empty()
            && interface.owned_types.is_empty()
            && interface.structural.is_empty()
        {
            continue;
        }
        interfaces.push(interface);
    }
    // A type used only through another interface still needs a WIT re-export.
    let requested = interfaces
        .iter()
        .flat_map(|api| api.imports.iter().cloned())
        .collect::<BTreeSet<_>>();
    let mut reexported = BTreeSet::new();
    for (provider, ty) in requested {
        // Several Rust modules may contribute to one emitted interface.
        if !interfaces
            .iter()
            .any(|api| api.name == provider && api.has_local_wit())
        {
            continue;
        }
        for api in interfaces.iter_mut().filter(|api| api.name == provider) {
            let Some(import) = api.value_imports.get(&format!("{}::{ty}", api.module)) else {
                continue;
            };
            // A Rust-only alias must not rename a provider's existing WIT signatures.
            if !import.mapped
                && import.name == ty
                && !api.owned_types.iter().any(|(_, def)| def.name == ty)
            {
                api.imports.insert((import.owner.clone(), ty.clone()));
                reexported.insert((provider.clone(), ty.clone()));
            }
        }
    }
    // Validate cross-module collisions when multiple Rust modules share an API_INTERFACE.
    let mut group_since = BTreeMap::<&str, Option<&str>>::new();
    let mut group_types = BTreeMap::<(&str, String), &str>::new();
    let mut group_ops = BTreeMap::<(&str, Option<&str>, String), &str>::new();
    for interface in &interfaces {
        if let Some(prev) = group_since.get(interface.name.as_str()) {
            if prev.is_some() && interface.since.is_some() && *prev != interface.since.as_deref() {
                return Err(format!(
                    "{}: conflicting API_SINCE values across modules",
                    interface.name
                ));
            }
            if prev.is_none() && interface.since.is_some() {
                group_since.insert(&interface.name, interface.since.as_deref());
            }
        } else {
            group_since.insert(&interface.name, interface.since.as_deref());
        }
        for name in interface
            .types
            .iter()
            .map(|d| d.name.to_kebab_case())
            .chain(interface.aliases.iter().map(|a| a.name.to_kebab_case()))
            .chain(interface.resources.values().cloned())
        {
            if let Some(prev) =
                group_types.insert((&interface.name, name.clone()), &interface.module)
            {
                return Err(format!(
                    "{}.{name}: duplicate declaration across {prev} and {}",
                    interface.name, interface.module
                ));
            }
        }
        for op in interface
            .operations
            .iter()
            .filter(|o| o.resource_method.is_none())
        {
            let binding = if op.kind == Kind::Constructor {
                "new".to_owned()
            } else {
                op.name.clone()
            };
            if let Some(prev) = group_ops.insert(
                (&interface.name, op.resource.as_deref(), binding.clone()),
                &op.path,
            ) {
                return Err(format!(
                    "{}.{binding}: duplicate operation declared by {prev} and {}",
                    interface.name, op.path
                ));
            }
        }
    }
    for interface in &interfaces {
        for target @ (source, ty) in &interface.imports {
            if reexported.contains(target) {
                continue;
            }
            let exported = interfaces.iter().any(|other| {
                other
                    .owned_types
                    .iter()
                    .any(|(owner, d)| owner == source && d.name == *ty)
                    || (other.name == *source
                        && (other.aliases.iter().any(|a| a.name == *ty)
                            || other.structural.iter().any(|(owner, d)| {
                                d.name == *ty
                                    && other.imports.contains(&(owner.clone(), ty.clone()))
                            })
                            || other.types.iter().any(|d| {
                                d.name == *ty
                                    && !d
                                        .fields
                                        .iter()
                                        .any(|f| matches!(f.ty, Value::OwnedField { .. }))
                            })))
            });
            if !exported
                && !interface
                    .value_imports
                    .values()
                    .any(|import| &import.owner == source && &import.name == ty)
            {
                return Err(format!(
                    "{}: {source} does not export API value {ty}",
                    interface.name
                ));
            }
        }
        for ty in &interface.sibling_refs {
            let exported = interfaces.iter().any(|other| {
                other.name == interface.name
                    && other.module != interface.module
                    && (other.aliases.iter().any(|a| a.name == *ty)
                        || other.types.iter().any(|d| {
                            d.name == *ty
                                && !d
                                    .fields
                                    .iter()
                                    .any(|f| matches!(f.ty, Value::OwnedField { .. }))
                        }))
            });
            if !exported {
                return Err(format!(
                    "{}: sibling modules do not export API value {ty}",
                    interface.name
                ));
            }
        }
    }
    if std::env::var_os("OUT_DIR").is_some() {
        for path in sources.into_inner().files {
            println!("cargo::rerun-if-changed={}", path.display());
        }
    }
    Ok(interfaces)
}

pub fn discover(name: &str, src: &str) -> Result<Interface, String> {
    discover_with_resources(&[], name, src)
}

pub(crate) fn discover_with_resources(
    resources: &[(&str, &str)],
    name: &str,
    src: &str,
) -> Result<Interface, String> {
    let file = syn::parse_file(src).map_err(|e| e.to_string())?;
    let mut declarations = Declarations::default();
    declarations.extend(
        resources
            .iter()
            .map(|&(owner, name)| ((owner.to_owned(), name.to_owned()), Declaration::Resource)),
    );
    let interface = parse_api_interface(&file.items)?.unwrap_or_else(|| name.to_kebab_case());
    let names = Names::new(&format!("pumpkin_plugin_host::{name}"), &file.items);
    index_declarations(&mut declarations, &interface, &file.items, &names, None)?;
    analyze(
        name,
        &file.items,
        None,
        names,
        None,
        &declarations,
        &mut BTreeSet::new(),
    )
}

struct Resolver<'a> {
    sources: Option<&'a RefCell<Sources>>,
    reached: RefCell<BTreeMap<String, Definition>>,
    structural_names: BTreeMap<String, String>,
    visiting: RefCell<BTreeSet<String>>,
    names: Names,
    module: &'a str,
    interface_name: String,
    module_interfaces: Option<&'a BTreeMap<String, String>>,
    sibling_refs: RefCell<BTreeSet<String>>,
    values: BTreeMap<String, String>,
    handles: BTreeMap<String, Handle>,
    mapped: BTreeSet<String>,
    aliases: Vec<Field>,
    mapped_resources: BTreeMap<String, String>,
    value_imports: BTreeMap<String, ValueImport>,
    concrete_imports: Vec<(Type, String, String)>,
    owned_records: BTreeSet<String>,
    resources: BTreeMap<String, String>,
}

impl Value {
    pub(crate) fn owned_aggregate(&self) -> Option<&str> {
        match self {
            Self::OwnedRecord(name) => Some(name),
            Self::Option(inner) if matches!(**inner, Self::OwnedRecord(_)) => {
                inner.owned_aggregate()
            }
            _ => None,
        }
    }

    /// Whether converting this value transfers owned resource handles.
    pub(crate) fn holds_handles(&self) -> bool {
        match self {
            Self::OwnedField { .. } | Self::OwnedRecord(_) => true,
            Self::Option(inner) | Self::List(inner) => inner.holds_handles(),
            Self::Tuple(items) => items.iter().any(Self::holds_handles),
            Self::Result(ok, err) => ok.holds_handles() || err.holds_handles(),
            _ => false,
        }
    }

    fn borrowed_field(&self, out: &mut BTreeSet<(String, String)>) {
        if let Self::BorrowedField { module, name } = self {
            out.insert((module.clone(), name.clone()));
        }
    }

    fn owned_fields(&self, out: &mut BTreeSet<(String, String)>) {
        match self {
            Self::OwnedField { module, name } => {
                out.insert((module.clone(), name.clone()));
            }
            Self::Option(inner) | Self::List(inner) => inner.owned_fields(out),
            Self::Tuple(items) => items.iter().for_each(|item| item.owned_fields(out)),
            Self::Result(ok, err) => {
                ok.owned_fields(out);
                err.owned_fields(out);
            }
            _ => {}
        }
    }

    fn imports(&self, result: &mut BTreeSet<(String, String)>) {
        match self {
            Self::Mapped {
                module: Some(module),
                name,
            }
            | Self::Imported { module, name } => {
                result.insert((module.clone(), name.clone()));
            }
            Self::List(t) | Self::Slice(t) | Self::Option(t) => t.imports(result),
            Self::Tuple(items) => items.iter().for_each(|item| item.imports(result)),
            Self::Result(ok, err) => {
                ok.imports(result);
                err.imports(result);
            }
            _ => {}
        }
    }

    // Container elements cannot borrow a temporary value or transfer a handle
    // without a cleanup plan for failures partway through the container.
    fn data(&self) -> Result<(), String> {
        match self {
            Self::Tuple(items) => items.iter().try_for_each(Self::data),
            // Generated transfers take or roll back every handle in a container.
            Self::OwnedRecord(_) | Self::OwnedField { .. } => Ok(()),
            Self::Mapped { .. } => Err("nested mapped values require a cleanup adapter".into()),
            Self::Unit => Err("unit is only valid as a return or result arm".into()),
            Self::BorrowedField { .. } | Self::Resource { .. } => {
                Err("nested resource ownership requires an adapter".into())
            }
            Self::Slice(_) => Err("borrowed slices are only valid as input parameters".into()),
            Self::Str => Err("borrowed strings are supported only as input parameters".into()),
            Self::Option(inner) | Self::List(inner) => inner.data(),
            Self::Result(ok, err) => {
                for arm in [ok, err] {
                    if **arm != Self::Unit {
                        arm.data()?;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn check_output(&self, execution: Execution) -> Result<(), String> {
        match self {
            Self::OwnedRecord(_) => Ok(()),
            Self::Result(ok, err) if matches!(**ok, Self::OwnedField { .. }) => {
                if **err != Self::Unit {
                    err.data()?;
                }
                Ok(())
            }
            Self::Mapped { .. } if execution != Execution::Blocking => Ok(()),
            Self::Option(t) if matches!(**t, Self::Mapped { .. } | Self::OwnedRecord(_)) => {
                t.check_output(execution)
            }
            Self::Unit => Ok(()),
            Self::Resource { borrowed: true, .. } => {
                Err("borrowed resource return is unsupported".into())
            }
            Self::Resource {
                borrowed: false, ..
            } if execution == Execution::Sync => Ok(()),
            Self::Option(t) if matches!(**t, Self::Resource { .. }) => t.check_output(execution),
            Self::List(t)
                if matches!(
                    **t,
                    Self::Resource {
                        borrowed: false,
                        ..
                    }
                ) =>
            {
                Ok(())
            }
            _ => self.data(),
        }
    }
}

impl Resolver<'_> {
    fn gate(&self, attrs: &[Attribute], names: &Names) -> Result<Gate, String> {
        Ok(resolve_attr(attrs, names, self.sources)?
            .map(|opts| opts.gate)
            .unwrap_or_default())
    }

    fn definition(&self, item: &Item, names: &Names) -> Result<Definition, String> {
        match item {
            Item::Struct(s) => {
                let opts = resolve_attr(&s.attrs, names, self.sources)?.unwrap_or_default();
                let flags = opts.flags;
                let mut fields = Vec::new();
                for field in &s.fields {
                    unconditional(&field.attrs)?;
                    let Some(id) = &field.ident else {
                        return Err("expected a named field".into());
                    };
                    if !valid_identifier(&id.to_string()) {
                        return Err(format!("{}.{id}: unsupported API field name", s.ident));
                    }
                    if !matches!(field.vis, Visibility::Public(_)) {
                        return Err(format!("{}.{id}: private API field", s.ident));
                    }
                    fields.push(Field {
                        rust_name: None,
                        name: id.to_string(),
                        docs: extract_doc_comments(&field.attrs),
                        ty: self.value(&names.lower(&field.ty)?, None)?,
                        gate: Gate::default(),
                    });
                    if flags
                        && fields
                            .last()
                            .is_some_and(|f| f.ty != Value::Scalar("bool".into()))
                    {
                        return Err(format!("{}.{id}: flags require bool fields", s.ident));
                    }
                }
                Ok(Definition {
                    rust: None,
                    name: s.ident.to_string(),
                    docs: extract_doc_comments(&s.attrs),
                    variant: false,
                    flags,
                    fields,
                    enum_aliases: Vec::new(),
                    gate: opts.gate,
                })
            }
            Item::Enum(e) => {
                let mut fields = Vec::new();
                for case in &e.variants {
                    unconditional(&case.attrs)?;
                    let payload = match &case.fields {
                        syn::Fields::Unit => Value::Unit,
                        syn::Fields::Unnamed(f) if f.unnamed.len() == 1 => {
                            let field = &f.unnamed[0];
                            unconditional(&field.attrs)?;
                            let value = self.value(&names.lower(&field.ty)?, None)?;
                            if value == Value::Unit {
                                return Err(format!(
                                    "{}: use a unit variant without a payload",
                                    case.ident
                                ));
                            }
                            value
                        }
                        _ => {
                            return Err(format!(
                                "{}: expected unit or single-value variant",
                                case.ident
                            ));
                        }
                    };
                    fields.push(Field {
                        rust_name: None,
                        name: case.ident.to_string(),
                        docs: extract_doc_comments(&case.attrs),
                        ty: payload,
                        gate: Gate::default(),
                    });
                }
                Ok(Definition {
                    rust: None,
                    name: e.ident.to_string(),
                    docs: extract_doc_comments(&e.attrs),
                    variant: true,
                    flags: false,
                    fields,
                    enum_aliases: Vec::new(),
                    gate: self.gate(&e.attrs, names)?,
                })
            }
            _ => Err("expected a record, enum or variant".into()),
        }
    }

    fn reachable(&self, path: &str) -> Result<Value, String> {
        let sources = self.sources.ok_or("type discovery requires a workspace")?;
        let (canonical, module, item) = sources.borrow_mut().lookup(path)?;
        if let Some(name) = self.structural_names.get(&canonical) {
            return Ok(Value::Named(name.clone()));
        }
        if let Some(def) = self.reached.borrow().get(&canonical) {
            return Ok(Value::Named(def.name.clone()));
        }
        if !self.visiting.borrow_mut().insert(canonical.clone()) {
            return Err(format!("{path}: recursive WIT value"));
        }
        let result = if let Item::Type(alias) = item {
            self.value(&module.names.lower(&alias.ty)?, None)?
        } else {
            let mut def = self.definition(&item, &module.names)?;
            def.rust = Some(path.into());
            let value = Value::Named(def.name.clone());
            self.reached.borrow_mut().insert(canonical.clone(), def);
            value
        };
        self.visiting.borrow_mut().remove(&canonical);
        Ok(result)
    }

    fn value(&self, ty: &Type, owner: Option<&str>) -> Result<Value, String> {
        let lower = |inner: &Type| self.value(inner, owner).map(Box::new);
        match ty {
            Type::Tuple(items) if items.is_empty() => return Ok(Value::Unit),
            Type::Tuple(items) if items.len() >= 2 => {
                return items
                    .iter()
                    .map(|item| self.value(item, owner))
                    .collect::<Result<_, _>>()
                    .map(Value::Tuple);
            }
            Type::Reference {
                lifetime: None,
                mutable: false,
                target,
            } if crate::named(target, "str") => return Ok(Value::Str),
            Type::Reference {
                lifetime: None,
                mutable: false,
                target,
            } => {
                if let Type::Slice(item) = target.as_ref() {
                    let value = lower(item)?;
                    if !matches!(
                        *value,
                        Value::Scalar(_) | Value::Imported { .. } | Value::Named(_)
                    ) {
                        return Err("borrowed slices require scalar or plain value elements".into());
                    }
                    return Ok(Value::Slice(value));
                }
                match self.value(target, owner)? {
                    Value::OwnedField { module, name } => {
                        return Ok(Value::BorrowedField { module, name });
                    }
                    Value::Resource {
                        name,
                        borrowed: false,
                    } => {
                        return Ok(Value::Resource {
                            name,
                            borrowed: true,
                        });
                    }
                    Value::Imported { module, name } => {
                        return Err(format!(
                            "{module}.{name}: borrowed handle requires a resource declaration in the source interface"
                        ));
                    }
                    _ => {}
                }
            }
            Type::Named { path, args } => {
                let path = if path == "Self" {
                    owner.ok_or("Self outside a resource impl")?
                } else {
                    path
                };
                // Imports such as `use core::f32` name both the numeric module and the primitive.
                let path = path
                    .strip_prefix("core::")
                    .or_else(|| path.strip_prefix("std::"))
                    .filter(|name| crate::primitive(name).is_some())
                    .unwrap_or(path);
                match (path, args.as_slice()) {
                    ("Vec" | "std::vec::Vec", [inner]) => return Ok(Value::List(lower(inner)?)),
                    ("Option" | "std::option::Option" | "core::option::Option", [inner]) => {
                        return Ok(Value::Option(lower(inner)?));
                    }
                    ("Result" | "std::result::Result" | "core::result::Result", [ok, err]) => {
                        return Ok(Value::Result(lower(ok)?, lower(err)?));
                    }
                    ("std::string::String", []) => return Ok(Value::Scalar("String".into())),
                    (_, []) if crate::primitive(path).is_some() => {
                        return Ok(Value::Scalar(path.into()));
                    }
                    (_, []) => {
                        if let Some(import) = self.value_imports.get(path) {
                            if import.mapped {
                                return Ok(Value::Mapped {
                                    module: Some(import.owner.clone()),
                                    name: import.name.clone(),
                                });
                            }
                            return Ok(Value::Imported {
                                module: import.owner.clone(),
                                name: import.name.clone(),
                            });
                        }
                        if let Some(handle) = self.handles.get(path) {
                            return Ok(Value::OwnedField {
                                module: handle.owner.clone(),
                                name: handle.name.clone(),
                            });
                        }
                        if let Some(name) = self.values.get(path) {
                            if self.aliases.iter().any(|a| a.name == *name) {
                                return Ok(Value::Alias(name.clone()));
                            }
                            if self.owned_records.contains(name) {
                                return Ok(Value::OwnedRecord(name.clone()));
                            }
                            if self.mapped.contains(path) {
                                return Ok(Value::Mapped {
                                    module: None,
                                    name: name.clone(),
                                });
                            }
                            return Ok(Value::Named(name.clone()));
                        }
                        if let Some((module, name)) = path.rsplit_once("::")
                            && module != self.module
                            && let Some(module) = module.strip_prefix("pumpkin_plugin_host::")
                            && !module.contains("::")
                        {
                            let target = self
                                .module_interfaces
                                .and_then(|map| map.get(module))
                                .cloned()
                                .unwrap_or_else(|| module.to_kebab_case());
                            if target == self.interface_name {
                                self.sibling_refs.borrow_mut().insert(name.into());
                                return Ok(Value::Named(name.into()));
                            }
                            return Ok(Value::Imported {
                                module: target,
                                name: name.into(),
                            });
                        }
                        if let Some(name) = self.resources.get(path) {
                            return Ok(Value::Resource {
                                name: name.clone(),
                                borrowed: false,
                            });
                        }
                        if self.sources.is_some() && path.contains("::") {
                            return self.reachable(path);
                        }
                    }
                    _ => {
                        // External records use the underlying type, not our local
                        // alias. Only reuse an exact, unambiguous instantiation.
                        let mut imports = self
                            .concrete_imports
                            .iter()
                            .filter(|(target, _, _)| target == ty);
                        if let Some((_, module, name)) = imports.next() {
                            if imports.any(|(_, other, wire)| (other, wire) != (module, name)) {
                                return Err(format!("ambiguous API imports for {ty:?}"));
                            }
                            return Ok(Value::Imported {
                                module: module.clone(),
                                name: name.clone(),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
        Err(format!("unsupported API type {ty:?}"))
    }

    fn operation(
        &self,
        sig: &Signature,
        attrs: &[Attribute],
        vis: &Visibility,
        opts: Attr,
        owner: Option<&str>,
    ) -> Result<Operation, String> {
        unconditional(attrs)?;
        if !matches!(vis, Visibility::Public(_))
            || matches!(sig.safety, syn::Safety::Unsafe(_))
            || sig.abi.is_some()
            || sig.variadic.is_some()
            || !sig.generics.params.is_empty()
            || sig.generics.where_clause.is_some()
        {
            return Err("expected public safe non-generic Rust function".into());
        }
        let execution = match (opts.blocking, sig.asyncness.is_some()) {
            (true, true) => return Err("async functions cannot be blocking".into()),
            (true, false) => Execution::Blocking,
            (false, true) => Execution::Async,
            _ => Execution::Sync,
        };
        let resource = owner.and_then(|o| self.resources.get(o)).cloned();
        if opts.owner.is_some() {
            return Err("owner requires a struct or enum".into());
        }
        if opts.structural {
            return Err("structural requires a type alias".into());
        }
        if opts.import.is_some() {
            return Err("import requires a type alias".into());
        }
        if opts.mapped {
            return Err("mapped requires a type alias".into());
        }
        if opts.resource {
            return Err("resource must be declared on the enclosing impl".into());
        }
        let mapped = resource
            .as_ref()
            .is_some_and(|r| self.mapped_resources.contains_key(r));
        let mut params = Vec::new();
        let mut receiver = None;
        let mut has_context = false;
        for arg in &sig.inputs {
            match arg {
                FnArg::Receiver(r) => {
                    unconditional(&r.attrs)?;
                    let syn::ReceiverKind::Reference(_, None, mutable) = &r.kind else {
                        return Err("consuming or explicitly typed self is unsupported, use &self or &mut self".into());
                    };
                    receiver = Some(mutable.is_some());
                }
                FnArg::Typed(p) => {
                    unconditional(&p.attrs)?;
                    let Pat::Ident(id) = p.pat.as_ref() else {
                        return Err("expected a named argument".into());
                    };
                    if let syn::Type::Reference(r) = p.ty.as_ref()
                        && let syn::Type::Path(target) = r.elem.as_ref()
                        && self.names.path(&target.path)? == "pumpkin_plugin_host::HostContext"
                    {
                        let args = &target
                            .path
                            .segments
                            .last()
                            .ok_or("invalid context path")?
                            .arguments;
                        let inferred = match args {
                            syn::PathArguments::None => true,
                            syn::PathArguments::AngleBracketed(a) => {
                                a.args.len() == 1
                                    && matches!(a.args.first(),Some(syn::GenericArgument::Lifetime(l)) if l.ident=="_")
                            }
                            _ => false,
                        };
                        if !inferred
                            || has_context
                            || r.mutability.is_some()
                            || r.lifetime.is_some()
                        {
                            return Err("expected one borrowed HostContext".into());
                        }
                        has_context = true;
                        params.push(Parameter::Context {
                            snapshot: execution != Execution::Sync || receiver == Some(true),
                        });
                        continue;
                    }
                    let ty = self
                        .names
                        .lower(&p.ty)
                        .and_then(|ty| self.value(&ty, owner))
                        .map_err(|e| format!("{}: {e}", id.ident))?;
                    let name = id.ident.to_string();
                    let wire = name.trim_start_matches("r#").to_kebab_case();
                    if !valid_identifier(&name)
                        || wit_parser::validate_id(&wire).is_err()
                        || params
                            .iter()
                            .any(|p| matches!(p,Parameter::Guest(other,_) if *other==wire))
                    {
                        return Err(format!("invalid or duplicate argument {name}"));
                    }
                    params.push(Parameter::Guest(wire, ty));
                }
            }
        }
        let kind = match (&resource, receiver) {
            (None, None) if owner.is_none() && !opts.constructor && !opts.static_method => {
                Kind::Function
            }
            (None, _) => return Err("missing resource declaration".into()),
            (Some(_), Some(_)) if opts.static_method || opts.constructor => {
                return Err("static operations and constructors cannot borrow self".into());
            }
            (Some(_), Some(mutable)) => Kind::Method { mutable },
            (Some(_), None) if opts.constructor => Kind::Constructor,
            (Some(_), None) => Kind::Static,
        };
        let ty = match &sig.output {
            ReturnType::Default => Type::Tuple(Vec::new()),
            ReturnType::Type(_, ty) => self.names.lower(ty)?,
        };
        let (host_result, ty) = match &ty {
            Type::Named { path, args } if path == "pumpkin_plugin_host::HostResult" => {
                match args.as_slice() {
                    [inner] => (true, inner),
                    [inner, error] if crate::named(error, "String") => (true, inner),
                    _ => {
                        return Err(
                            "HostResult requires one return type and an optional String error"
                                .into(),
                        );
                    }
                }
            }
            _ => (false, &ty),
        };
        let result = self.value(ty, owner)?;
        if opts.guest_allocation_error
            && !matches!(&result,
                Value::Result(ok, error) if matches!(**ok, Value::OwnedField { .. })
                    && matches!(error.as_ref(), Value::Scalar(s) if s == "String")
            )
        {
            return Err("guest_allocation_error requires Result<owned handle, String>".into());
        }
        let own_resource =
            |ty: &Value| matches!(ty,Value::Resource{name,..} if Some(name)==resource.as_ref());
        let shared = execution != Execution::Sync && mapped;
        let shared_output = shared
            && own_resource(&result)
            && matches!(
                result,
                Value::Resource {
                    borrowed: false,
                    ..
                }
            );
        // Handles transfer with rollback; every other member must still be valid data.
        if !shared_output && result.holds_handles() && result.owned_aggregate().is_none() {
            result.data()?;
        } else if !shared_output {
            result.check_output(execution)?;
        }
        if shared && receiver == Some(true) {
            return Err("mapped resources require an async or blocking shared receiver".into());
        }
        // Every owned handle is taken before any conversion can fail, so a method may take
        // several of them.
        for param in &params {
            if let Parameter::Guest(name, ty) = param {
                if ty.holds_handles() {
                    ty.data().map_err(|e| format!("{name}: {e}"))?;
                    continue;
                }
                match ty {
                    Value::List(inner) if matches!(**inner, Value::Mapped { .. }) => {
                        if execution != Execution::Sync {
                            return Err(format!("{name}: mapped lists require a sync function"));
                        }
                    }
                    Value::Mapped { .. } if execution == Execution::Sync => {
                        return Err(format!(
                            "{name}: mapped conversion requires an async or blocking function"
                        ));
                    }
                    Value::Mapped { .. } => {}
                    Value::Option(inner)
                        if matches!(**inner, Value::BorrowedField { .. })
                            && receiver != Some(true) => {}
                    Value::BorrowedField { .. } if receiver != Some(true) => {}
                    Value::BorrowedField { .. } => {
                        return Err(format!(
                            "{name}: borrowed imports cannot alias a mutable receiver"
                        ));
                    }
                    Value::Resource { borrowed: true, .. } if receiver == Some(true) => {
                        return Err(format!(
                            "{name}: mutable receiver cannot alias another borrowed resource"
                        ));
                    }
                    Value::Resource { .. } | Value::Str | Value::Slice(_) => {}
                    _ => ty.data().map_err(|e| format!("{name}: {e}"))?,
                }
            }
        }
        if kind == Kind::Constructor
            && (execution != Execution::Sync
                || !matches!(&result,Value::Resource{name,borrowed:false} if Some(name)==resource.as_ref()))
        {
            return Err("a constructor must synchronously return its own resource".into());
        }
        if shared
            && params
                .iter()
                .any(|p| matches!(p,Parameter::Guest(_,v@Value::Resource{..}) if !own_resource(v)))
        {
            return Err("unmapped resource across an async boundary".into());
        }
        if execution != Execution::Sync
            && !shared
            && (receiver.is_some()
                || params
                    .iter()
                    .any(|p| matches!(p, Parameter::Guest(_, Value::Resource { .. }))))
        {
            return Err(
                "resource access across an execution boundary requires an owned adapter".into(),
            );
        }
        let name = if opts.constructor {
            "constructor".into()
        } else {
            opts.name.unwrap_or_else(|| {
                sig.ident
                    .to_string()
                    .trim_start_matches("r#")
                    .to_kebab_case()
            })
        };
        // A keyword such as `r#move` keeps its raw spelling for validation.
        let checked = if sig.ident.to_string().starts_with("r#") && !opts.constructor {
            sig.ident.to_string()
        } else {
            name.clone()
        };
        if !valid_identifier(&checked) {
            return Err(format!("invalid operation name {name}"));
        }
        let sdk_method = if let Some(custom) = opts.method {
            if !matches!(kind, Kind::Function | Kind::Static) {
                return Err("method requires a free or static function".into());
            }
            let Some(Parameter::Guest(
                _,
                Value::OwnedField { .. } | Value::BorrowedField { .. } | Value::Resource { .. },
            )) = params.iter().find(|p| matches!(p, Parameter::Guest(..)))
            else {
                return Err("method requires a resource as its first guest parameter".into());
            };
            Some(custom.unwrap_or_else(|| crate::operations::wire_field(&name).to_string()))
        } else {
            None
        };
        let resource_method = if opts.resource_method {
            let Some(Parameter::Guest(_, Value::BorrowedField { module, name })) =
                params.iter().find(|p| matches!(p, Parameter::Guest(..)))
            else {
                return Err(
                    "resource_method requires a borrowed resource as the first guest parameter"
                        .into(),
                );
            };
            if kind != Kind::Function {
                return Err("resource_method requires a free Rust function".into());
            }
            Some((module.clone(), name.to_kebab_case()))
        } else {
            None
        };
        Ok(Operation {
            resource_method,
            sdk_method,
            path: format!("{}::{}", owner.unwrap_or(self.module), sig.ident),
            name,
            resource,
            kind,
            docs: extract_doc_comments(attrs),
            execution,
            params,
            result,
            host_result,
            guest_allocation_error: opts.guest_allocation_error,
            gate: opts.gate.clone(),
        })
    }
}

fn reject_unsupported(
    item: &Item,
    names: &Names,
    sources: Option<&RefCell<Sources>>,
    root: bool,
) -> Result<(), String> {
    let attrs = match item {
        Item::Fn(i) if root => &i.attrs,
        Item::Enum(i) if root => &i.attrs,
        Item::Struct(i) if root => &i.attrs,
        Item::Impl(i) if root => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Type(i) if root => &i.attrs,
        Item::Const(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Union(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        _ => return Ok(()),
    };
    if resolve_attr(attrs, names, sources)?.is_some() {
        return Err("expected #[api] on a function, record, enum or resource impl in a public interface module".into());
    }
    Ok(())
}

fn parse_api_interface(items: &[Item]) -> Result<Option<String>, String> {
    let mut explicit = None;
    for item in items {
        let Item::Const(c) = item else { continue };
        if c.ident != "API_INTERFACE" {
            continue;
        }
        unconditional(&c.attrs)?;
        let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(iface),
            ..
        }) = c.expr.as_ref()
        else {
            return Err("API_INTERFACE requires a kebab-case string literal".into());
        };
        let iface = iface.value();
        if iface.is_empty()
            || iface != iface.to_kebab_case()
            || !valid_identifier(&iface.to_snake_case())
            || matches!(iface.as_str(), "plugin" | "event")
        {
            return Err(format!("invalid API_INTERFACE {iface}"));
        }
        if explicit.replace(iface).is_some() {
            return Err("duplicate API_INTERFACE declaration".into());
        }
    }
    Ok(explicit)
}

fn analyze(
    name: &str,
    items: &[Item],
    sources: Option<&RefCell<Sources>>,
    names: Names,
    module_interfaces: Option<&BTreeMap<String, String>>,
    declarations: &Declarations,
    enum_bindings: &mut BTreeSet<(String, String)>,
) -> Result<Interface, String> {
    if !valid_identifier(name) {
        return Err(format!("invalid interface name {name}"));
    }
    let interface_name = parse_api_interface(items)?.unwrap_or_else(|| name.to_kebab_case());
    let module = format!("pumpkin_plugin_host::{name}");
    let mut external_wit = false;
    let mut structural = Vec::new();
    let mut owned_types = Vec::new();
    let mut owned_type_owners = BTreeMap::new();
    let mut local_types = BTreeMap::new();
    let mut resolver = Resolver {
        sources,
        reached: RefCell::default(),
        structural_names: BTreeMap::new(),
        visiting: RefCell::default(),
        names,
        module: &module,
        interface_name,
        module_interfaces,
        sibling_refs: RefCell::default(),
        values: BTreeMap::new(),
        handles: BTreeMap::new(),
        mapped: BTreeSet::new(),
        aliases: Vec::new(),
        value_imports: BTreeMap::new(),
        concrete_imports: Vec::new(),
        mapped_resources: BTreeMap::new(),
        owned_records: BTreeSet::new(),
        resources: BTreeMap::new(),
    };
    let mut since = None;
    let mut reexports = BTreeSet::new();
    let mut import_aliases = BTreeSet::new();
    let mut import_targets = BTreeMap::new();
    let mut imported_enums = BTreeMap::new();
    let mut types = Vec::new();
    let mut operations = Vec::new();
    let mut seen = BTreeSet::new();
    for item in items {
        reject_unsupported(item, &resolver.names, sources, false)?;
        let (attrs, ident, vis, generics) = match item {
            Item::Const(c) if c.ident == "API_INTERFACE" => continue,
            Item::Const(c) if c.ident == "API_REEXPORTS" => {
                unconditional(&c.attrs)?;
                let syn::Expr::Reference(syn::ExprReference { expr, .. }) = c.expr.as_ref() else {
                    return Err(
                        "API_REEXPORTS requires a slice of \"interface.type\" literals".into(),
                    );
                };
                let syn::Expr::Array(array) = expr.as_ref() else {
                    return Err(
                        "API_REEXPORTS requires a slice of \"interface.type\" literals".into(),
                    );
                };
                for element in &array.elems {
                    let syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(entry),
                        ..
                    }) = element
                    else {
                        return Err("API_REEXPORTS requires string literals".into());
                    };
                    let entry = entry.value();
                    let Some((owner, ty)) = entry.split_once('.').filter(|(owner, ty)| {
                        [owner, ty]
                            .iter()
                            .all(|part| valid_identifier(part) && part.to_kebab_case() == **part)
                    }) else {
                        return Err(format!(
                            "API_REEXPORTS: expected interface.type, got {entry}"
                        ));
                    };
                    if !reexports.insert((owner.to_owned(), ty.to_upper_camel_case())) {
                        return Err(format!("API_REEXPORTS: duplicate {entry}"));
                    }
                }
                continue;
            }
            Item::Const(c) if c.ident == "API_SINCE" => {
                unconditional(&c.attrs)?;
                let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(version),
                    ..
                }) = c.expr.as_ref()
                else {
                    return Err("API_SINCE requires a version string literal".into());
                };
                let version = version.value();
                if !valid_version(&version) {
                    return Err("API_SINCE requires MAJOR.MINOR.PATCH".into());
                }
                if since.replace(version).is_some() {
                    return Err("duplicate API_SINCE declaration".into());
                }
                continue;
            }
            Item::Type(alias) => {
                let id = alias.ident.to_string();
                let local = (resolver.interface_name.clone(), id.to_kebab_case());
                let opts = resolve_attr(&alias.attrs, &resolver.names, sources)?;
                let local_handle = declarations.get(&local) == Some(&Declaration::Resource);
                if opts.is_none() && !local_handle {
                    continue;
                }
                let opts = opts.unwrap_or_default();
                if local_handle && opts.import.is_some() {
                    return Err(format!("{id}: import conflicts with a local resource"));
                }
                if opts.operation_only() || opts.owner.is_some() || opts.mirror {
                    return Err("operation and owner options are invalid on a type alias".into());
                }
                unconditional(&alias.attrs)?;
                if !matches!(alias.vis, Visibility::Public(_)) || !alias.generics.params.is_empty()
                {
                    return Err("expected public non-generic API type alias".into());
                }
                let owner = opts.import.as_ref().unwrap_or(&local.0);
                let wire = opts.name.as_ref().unwrap_or(&local.1);
                let target = (owner.clone(), wire.clone());
                let declaration = declarations.get(&target);
                if declaration == Some(&Declaration::Resource) {
                    if opts.mapped
                        || opts.structural
                        || opts.generate_from
                        || opts.constants.is_some()
                        || opts.skip
                    {
                        return Err(format!("{id}: resource handles cannot use value mappings"));
                    }
                    if let Some(alias) = opts.alias {
                        if !seen.insert(alias.clone()) {
                            return Err(format!("duplicate type {alias}"));
                        }
                        import_aliases.insert((owner.clone(), wire.clone(), alias));
                    }
                    resolver.handles.insert(
                        format!("{module}::{id}"),
                        Handle {
                            owner: owner.clone(),
                            name: wire.to_upper_camel_case(),
                            ty: resolver.names.lower(&alias.ty)?,
                        },
                    );
                    continue;
                }
                if let (Some(local), Some(source)) = (&opts.alias, &opts.import) {
                    if !seen.insert(local.clone()) {
                        return Err(format!("duplicate type {local}"));
                    }
                    let path = format!("{module}::{id}");
                    resolver
                        .values
                        .insert(path.clone(), local.to_upper_camel_case());
                    if opts.mapped {
                        resolver.mapped.insert(path);
                    }
                    import_aliases.insert((source.clone(), wire.clone(), local.clone()));
                    continue;
                }
                if opts.structural {
                    let Type::Named { path, args } = resolver.names.lower(&alias.ty)? else {
                        return Err(format!("{id}: expected a concrete Rust type"));
                    };
                    if !args.is_empty() {
                        return Err(format!("{id}: generic structural import"));
                    }
                    let Some(source) = &opts.import else {
                        if !seen.insert(id.to_kebab_case()) {
                            return Err(format!("duplicate type {id}"));
                        }
                        resolver
                            .values
                            .insert(format!("{module}::{id}"), id.clone());
                        let (canonical, _, _) = sources
                            .ok_or("structural alias requires a workspace")?
                            .borrow_mut()
                            .lookup(&path)?;
                        if let Some(other) = resolver.structural_names.insert(canonical, id.clone())
                        {
                            return Err(format!(
                                "{path}: conflicting structural aliases {other} and {id}"
                            ));
                        }
                        local_types.insert(id, (path, opts.renames));
                        continue;
                    };
                    structural.push((
                        source.clone(),
                        wire.to_upper_camel_case(),
                        opts.renames,
                        path,
                        format!("{module}::{id}"),
                    ));
                }
                if let Some(source) = &opts.import {
                    let path = format!("{module}::{id}");
                    let name = wire.to_upper_camel_case();
                    resolver.value_imports.insert(
                        path,
                        ValueImport {
                            owner: source.clone(),
                            name: name.clone(),
                            mapped: opts.mapped,
                        },
                    );
                    if opts.mapped {
                        continue;
                    }
                    let concrete = resolver.names.lower(&alias.ty)?;
                    if opts.constants.is_none()
                        && let Some(path) = external_target(&concrete)
                    {
                        insert_import_target(&mut import_targets, path, target.clone())?;
                    }
                    if opts.generate_from || opts.constants.is_some() {
                        // The resolved WIT determines whether a structural or mapped alias is an enum.
                        if let Some(Declaration::Converted { rust, target }) = declaration
                            && let Type::Named { path, .. } = &concrete
                            && (path == rust || target.as_ref() == Some(path))
                        {
                            return Err(format!(
                                "{source}.{wire} already has generated conversions for {path}"
                            ));
                        }
                        let constants = opts
                            .constants
                            .map(|path| (path, matches!(&*alias.ty, syn::Type::Reference(_))));
                        if !enum_bindings.insert(target) {
                            return Err(format!(
                                "duplicate enum mapping for {source}.{wire}, declare generate_from or constants only once"
                            ));
                        }
                        imported_enums.insert(
                            id,
                            EnumImport {
                                name,
                                owner: source.clone(),
                                constants,
                            },
                        );
                    } else if !opts.structural
                        && matches!(&concrete, Type::Named { path, args } if path.contains("::") && !args.is_empty())
                    {
                        resolver
                            .concrete_imports
                            .push((concrete, source.clone(), name));
                    }
                } else if opts.mapped {
                    resolver
                        .values
                        .insert(format!("{module}::{id}"), id.clone());
                    external_wit = true;
                    resolver.mapped.insert(format!("{module}::{id}"));
                } else if !opts.blocking
                    && !opts.skip
                    && opts.name.is_none()
                    && !opts.constructor
                    && !opts.static_method
                {
                    let value = resolver.value(&resolver.names.lower(&alias.ty)?, None)?;
                    let scalar = |value: &Value| matches!(value, Value::Scalar(_));
                    if !(scalar(&value)
                        || matches!(&value, Value::List(t) if scalar(t))
                        || matches!(&value, Value::Tuple(items) if items.iter().all(scalar)))
                    {
                        return Err(format!(
                            "{id}: API aliases require a scalar, a list of scalars or a tuple of scalars"
                        ));
                    }
                    if !seen.insert(id.to_kebab_case()) {
                        return Err(format!("duplicate type {id}"));
                    }
                    resolver
                        .values
                        .insert(format!("{module}::{id}"), id.clone());
                    resolver.aliases.push(Field {
                        rust_name: None,
                        name: id,
                        docs: extract_doc_comments(&alias.attrs),
                        ty: value,
                        gate: opts.gate.clone(),
                    });
                } else {
                    return Err("invalid API type alias options".into());
                }
                continue;
            }
            Item::Struct(v) => {
                if resolve_attr(&v.attrs, &resolver.names, sources)?.is_some_and(|o| o.mirror) {
                    return Err(format!("{}: mirror requires an enum", v.ident));
                }
                (&v.attrs, &v.ident, &v.vis, &v.generics)
            }
            Item::Enum(v) => (&v.attrs, &v.ident, &v.vis, &v.generics),
            Item::Impl(i) => {
                let Some(opts) = resolve_attr(&i.attrs, &resolver.names, sources)? else {
                    continue;
                };
                if !opts.resource {
                    return Err("impl requires #[api(resource)]".into());
                }
                let resource = resource_name(i, &opts)?;
                unconditional(&i.attrs)?;
                let Type::Named { path, args } = resolver.names.lower(&i.self_ty)? else {
                    return Err("expected resource type".into());
                };
                if opts.mapped {
                    resolver
                        .mapped_resources
                        .insert(resource.clone(), path.clone());
                }
                if !path.starts_with(&format!("{module}::")) {
                    return Err(format!("{path}: missing local resource type"));
                }
                if !args.is_empty()
                    || !seen.insert(resource.clone())
                    || resolver.resources.insert(path, resource).is_some()
                {
                    return Err("expected a unique local resource type".into());
                }
                continue;
            }
            Item::Mod(m)
                if !m.attrs.iter().any(|a| {
                    a.path().is_ident("cfg")
                        && a.parse_args::<syn::Ident>().is_ok_and(|id| id == "test")
                }) =>
            {
                return Err(format!("{}: nested API modules are unsupported", m.ident));
            }
            _ => continue,
        };
        let Some(opts) = resolve_attr(attrs, &resolver.names, sources)? else {
            continue;
        };
        unconditional(attrs)?;
        if !matches!(vis, Visibility::Public(_))
            || !generics.params.is_empty()
            || opts.mapped
            || opts.structural
            || opts.import.is_some()
            || opts.resource
            || opts.skip
            || opts.operation_only()
            || opts.name.is_some()
        {
            return Err(format!("{ident}: expected a public, non-generic API value"));
        }
        let value = ident.to_string();
        if let Some(owner) = opts.owner {
            if owner == resolver.interface_name {
                return Err(format!(
                    "{ident}: omit owner when declaring a type in its own interface"
                ));
            }
            resolver.value_imports.insert(
                format!("{module}::{ident}"),
                ValueImport {
                    owner: owner.clone(),
                    name: value.clone(),
                    mapped: false,
                },
            );
            owned_type_owners.insert(value, owner);
            continue;
        }
        if !seen.insert(value.to_kebab_case()) {
            return Err(format!("duplicate type {value}"));
        }
        resolver.values.insert(format!("{module}::{ident}"), value);
    }
    for (owner, resource) in &resolver.resources {
        // An impl on a tuple alias must still construct its view for Self and parameters.
        resolver.handles.remove(owner);
        let Some((attrs, vis, generics, alias)) = items.iter().find_map(|item| match item {
            Item::Struct(s) if format!("{module}::{}", s.ident) == *owner => {
                Some((&s.attrs, &s.vis, &s.generics, None))
            }
            Item::Type(t)
                if resolver.mapped_resources.contains_key(resource)
                    && format!("{module}::{}", t.ident) == *owner =>
            {
                Some((&t.attrs, &t.vis, &t.generics, Some(&t.ty)))
            }
            _ => None,
        }) else {
            return Err(format!("{owner}: missing resource struct"));
        };
        unconditional(attrs)?;
        if !matches!(vis, Visibility::Public(_))
            || !generics.params.is_empty()
            || resolver.values.contains_key(owner)
        {
            return Err(format!(
                "{owner}: expected a public non-generic resource distinct from an API value"
            ));
        }
        if let Some(alias) = alias {
            // Rust type aliases can call inherent methods, but cannot construct tuple structs.
            let Type::Named { path, .. } = resolver.names.lower(alias)? else {
                return Err(format!("{owner}: expected a mapped tuple struct"));
            };
            let Some(wrapper) = items.iter().find_map(|item| match item {
                Item::Struct(s) if format!("{module}::{}", s.ident) == path => Some(s),
                _ => None,
            }) else {
                return Err(format!("{owner}: mapped alias must name a local wrapper"));
            };
            unconditional(&wrapper.attrs)?;
            if !matches!(wrapper.vis, Visibility::Public(_))
                || !matches!(&wrapper.fields, syn::Fields::Unnamed(fields) if fields.unnamed.len()==1 && matches!(fields.unnamed[0].vis, Visibility::Public(_)))
            {
                return Err(format!(
                    "{owner}: expected a public single-field tuple wrapper"
                ));
            }
            resolver.mapped_resources.insert(resource.clone(), path);
        }
    }
    // Mark aggregates that transfer resource handles before resolving signatures, including
    // handles nested in containers and in other owned aggregates.
    fn mentions(ty: &Type, owned: &dyn Fn(&str) -> bool) -> bool {
        match ty {
            Type::Named { path, args } => owned(path) || args.iter().any(|a| mentions(a, owned)),
            Type::Tuple(items) => items.iter().any(|t| mentions(t, owned)),
            Type::Slice(t) | Type::Array { element: t, .. } => mentions(t, owned),
            Type::Reference { target, .. } => mentions(target, owned),
            Type::Dyn(_) => false,
        }
    }
    let mut aggregates = Vec::new();
    for item in items {
        let (ident, fields): (_, Vec<_>) = match item {
            Item::Struct(s) => (&s.ident, s.fields.iter().collect()),
            Item::Enum(e) => (
                &e.ident,
                e.variants.iter().flat_map(|v| &v.fields).collect(),
            ),
            _ => continue,
        };
        if !resolver.values.contains_key(&format!("{module}::{ident}")) {
            continue;
        }
        let fields = fields
            .into_iter()
            .map(|field| resolver.names.lower(&field.ty))
            .collect::<Result<Vec<_>, _>>()?;
        aggregates.push((ident.to_string(), fields));
    }
    loop {
        let owned = |path: &str| {
            resolver.handles.contains_key(path)
                || path
                    .rsplit("::")
                    .next()
                    .is_some_and(|name| resolver.owned_records.contains(name))
        };
        let found = aggregates
            .iter()
            .filter(|(ident, fields)| {
                !resolver.owned_records.contains(ident)
                    && fields.iter().any(|ty| mentions(ty, &owned))
            })
            .map(|(ident, _)| ident.clone())
            .collect::<Vec<_>>();
        if found.is_empty() {
            break;
        }
        resolver.owned_records.extend(found);
    }
    let resolve_definition = |path: &str, mut renames: BTreeMap<String, String>| {
        let (_, owner, item) = sources
            .ok_or("structural alias requires a workspace")?
            .borrow_mut()
            .lookup(path)?;
        let mut def = resolver.definition(&item, &owner.names)?;
        // Only an unrenamed unit case can be the canonical value on the way back.
        if def.variant
            && !renames.is_empty()
            && def.fields.iter().all(|field| field.ty == Value::Unit)
        {
            let canonical = def
                .fields
                .iter()
                .filter(|field| !renames.contains_key(&field.name))
                .map(|field| field.name.to_kebab_case())
                .collect::<BTreeSet<_>>();
            def.fields.retain(|field| {
                if let Some(wire) = renames.get(&field.name)
                    && canonical.contains(wire)
                {
                    def.enum_aliases.push((field.name.clone(), wire.clone()));
                    renames.remove(&field.name);
                    return false;
                }
                true
            });
        }
        let mut names = BTreeSet::new();
        for field in &mut def.fields {
            if let Some(wire) = renames.remove(&field.name) {
                field.rust_name = Some(std::mem::replace(&mut field.name, wire));
            }
            if !names.insert(field.name.to_kebab_case()) {
                return Err(format!(
                    "{path}: duplicate structural member {}",
                    field.name
                ));
            }
        }
        if let Some(name) = renames.keys().next() {
            return Err(format!("{path}: unknown structural member {name}"));
        }
        Ok(def)
    };
    let mut ids = BTreeSet::new();
    let mut add = |sig: &Signature,
                   attrs: &[Attribute],
                   vis: &Visibility,
                   opts: Attr,
                   owner: Option<&str>|
     -> Result<(), String> {
        if opts.mirror {
            return Err(format!("{}: mirror requires an enum", sig.ident));
        }
        if opts.skip {
            return Ok(());
        }
        let op = resolver
            .operation(sig, attrs, vis, opts, owner)
            .map_err(|e| format!("{}: {e}", sig.ident))?;
        let binding = if op.kind == Kind::Constructor {
            "new"
        } else {
            &op.name
        };
        if (op.resource.is_some() || op.resource_method.is_some())
            && matches!(binding, "drop" | "handle" | "take-handle" | "from-handle")
        {
            return Err(format!("{binding} is reserved for resource cleanup"));
        }
        if !ids.insert((
            op.resource.clone(),
            op.resource_method.clone(),
            binding.to_owned(),
        )) {
            return Err(format!("duplicate operation {}", op.name));
        }
        operations.push(op);
        Ok(())
    };
    for item in items {
        match item {
            Item::Fn(f) => {
                if let Some(opts) = resolve_attr(&f.attrs, &resolver.names, sources)? {
                    add(&f.sig, &f.attrs, &f.vis, opts, None)?
                }
            }
            Item::Impl(i) => {
                let parent = resolve_attr(&i.attrs, &resolver.names, sources)?.is_some();
                for entry in &i.items {
                    let ImplItem::Fn(f) = entry else { continue };
                    let opts = resolve_attr(&f.attrs, &resolver.names, sources)?;
                    if opts.is_none() && (!parent || !matches!(f.vis, Visibility::Public(_))) {
                        continue;
                    }
                    unconditional(&i.attrs)?;
                    if i.trait_.is_some() || !i.generics.params.is_empty() {
                        return Err(format!(
                            "{}: expected non-generic inherent impl",
                            f.sig.ident
                        ));
                    }
                    let Type::Named { path, .. } = resolver.names.lower(&i.self_ty)? else {
                        return Err("expected resource type".into());
                    };
                    add(
                        &f.sig,
                        &f.attrs,
                        &f.vis,
                        opts.unwrap_or_default(),
                        Some(&path),
                    )?;
                }
            }
            Item::Type(alias) => {
                let name = alias.ident.to_string();
                if let Some((path, renames)) = local_types.remove(&name) {
                    let mut def = resolve_definition(&path, renames)?;
                    def.name = name;
                    def.docs = extract_doc_comments(&alias.attrs);
                    types.push(def);
                }
            }
            Item::Struct(s) if owned_type_owners.contains_key(&s.ident.to_string()) => {
                let owner = owned_type_owners[&s.ident.to_string()].clone();
                let mut def = resolver.definition(item, &resolver.names)?;
                def.rust = Some(format!("{module}::{}", s.ident));
                owned_types.push((owner, def));
            }
            Item::Enum(e) if owned_type_owners.contains_key(&e.ident.to_string()) => {
                let owner = owned_type_owners[&e.ident.to_string()].clone();
                let mut def = resolver.definition(item, &resolver.names)?;
                def.rust = Some(format!("{module}::{}", e.ident));
                owned_types.push((owner, def));
            }
            Item::Struct(s)
                if resolver
                    .values
                    .contains_key(&format!("{module}::{}", s.ident)) =>
            {
                types.push(resolver.definition(item, &resolver.names)?)
            }
            Item::Enum(e)
                if resolver
                    .values
                    .contains_key(&format!("{module}::{}", e.ident)) =>
            {
                types.push(resolver.definition(item, &resolver.names)?)
            }
            _ => {}
        }
    }
    for (_, def) in resolver.reached.take() {
        if !seen.insert(def.name.to_kebab_case()) {
            return Err(format!("ambiguous reachable type {}", def.name));
        }
        types.push(def);
    }
    let mut imported = Vec::new();
    let mut projections = BTreeSet::new();
    for (source, wire, renames, path, alias) in structural {
        let mut def = resolve_definition(&path, renames)?;
        def.name = wire;
        def.rust = Some(alias);
        for nested in resolver.reached.take().into_values().chain([def]) {
            if projections.insert((source.clone(), nested.name.clone(), nested.rust.clone())) {
                imported.push((source.clone(), nested));
            }
        }
    }
    // Conversion-only enum aliases and projected resource methods should not add
    // guest-visible WIT imports to the implementing module.
    let mut imports = BTreeSet::new();
    for operation in operations.iter().filter(|op| op.resource_method.is_none()) {
        operation.result.imports(&mut imports);
        for p in &operation.params {
            if let Parameter::Guest(_, value) = p {
                value.imports(&mut imports);
            }
        }
    }
    let mut handles = BTreeSet::new();
    for def in &types {
        for Field { name, ty, .. } in &def.fields {
            if def.variant && *ty == Value::Unit {
                continue;
            }
            ty.owned_fields(&mut handles);
            if matches!(ty, Value::OwnedField { .. }) {
                continue;
            }
            ty.imports(&mut imports);
            ty.data().map_err(|e| format!("{}.{name}: {e}", def.name))?;
        }
    }
    for (_, def) in &owned_types {
        for Field { name, ty, .. } in &def.fields {
            if def.variant && *ty == Value::Unit {
                continue;
            }
            if ty.holds_handles() {
                return Err(format!(
                    "{}.{name}: projected owned types cannot contain owned resource handles",
                    def.name
                ));
            }
            ty.data().map_err(|e| format!("{}.{name}: {e}", def.name))?;
        }
    }
    for op in operations.iter().filter(|op| op.resource_method.is_none()) {
        for ty in op
            .params
            .iter()
            .filter_map(|p| {
                if let Parameter::Guest(_, ty) = p {
                    Some(ty)
                } else {
                    None
                }
            })
            .chain([&op.result])
        {
            let mut imported = BTreeSet::new();
            match ty {
                Value::BorrowedField { module, name } => {
                    imported.insert((module.clone(), name.clone()));
                }
                Value::Option(inner) if matches!(**inner, Value::BorrowedField { .. }) => {
                    inner.borrowed_field(&mut imported);
                }
                _ => ty.owned_fields(&mut imported),
            }
            handles.extend(imported);
        }
    }
    // Resources of this interface, including those of sibling modules sharing it, are in scope.
    for (owner, wire, _) in &import_aliases {
        handles.remove(&(owner.clone(), wire.to_upper_camel_case()));
    }
    handles.retain(|(owner, _)| *owner != resolver.interface_name);
    let interface = resolver.interface_name;
    for (_, name) in imports.iter().chain(&handles) {
        if !seen.insert(name.to_kebab_case()) {
            return Err(format!("ambiguous imported value {name}"));
        }
    }

    Ok(Interface {
        structural: imported,
        owned_types,
        external_wit,
        aliases: resolver.aliases,
        mapped_resources: resolver.mapped_resources,
        value_imports: resolver.value_imports,
        imported_enums,
        import_targets,
        handles: resolver.handles,
        handle_imports: handles,
        imports,
        reexports,
        import_aliases,
        sibling_refs: resolver.sibling_refs.into_inner(),
        since,
        module: module.clone(),
        name: interface,
        types,
        resources: resolver.resources,
        operations,
    })
}

#[cfg(test)]
mod tests;
