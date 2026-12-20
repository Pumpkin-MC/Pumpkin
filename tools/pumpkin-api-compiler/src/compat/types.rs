//! Directional migrations between two resolved WIT signatures.
use super::{Rules, RustBindings, schema::Schema};
use heck::{ToShoutySnakeCase, ToSnakeCase, ToUpperCamelCase};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use wit_parser::{Resolve, TypeDefKind};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TypeAdapter {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_current: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_legacy: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, FieldRule>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FieldRule {
    pub rename: Option<String>,
    pub remove: bool,
    pub to_current: Option<String>,
    pub to_legacy: Option<String>,
}

pub(super) enum Shape {
    Enum(String),
    Record(String),
    Variant(String, Vec<(String, String)>),
    Alias(String, String),
    List(Option<String>, String),
    Option(Option<String>, String),
    Result(String, String),
    Tuple(Vec<String>),
}

// Unchanged predecessors share the Rust representation of the last contract
// before a layout change. A missing entry uses current bindgen.
pub(super) type Layout = Arc<BTreeMap<String, Historical>>;

#[derive(Clone, Debug)]
pub(super) enum Historical {
    Version(String),
    Marker(String),
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct Named {
    path: String,
    version: Option<String>,
}

impl Named {
    fn new(path: &str, layout: &Layout) -> Self {
        Self {
            path: path.into(),
            version: match layout.get(path) {
                Some(Historical::Version(version)) => Some(version.clone()),
                _ => None,
            },
        }
    }

    fn rust(&self) -> Result<TokenStream, String> {
        let (owner, name) = self.path.split_once("/type:").ok_or("invalid type path")?;
        let module = owner
            .rsplit('/')
            .next()
            .ok_or("missing module")?
            .to_snake_case();
        let ident = format_ident!("{}", name.to_upper_camel_case());
        Ok(if let Some(version) = &self.version {
            let module = format_ident!("v{}_{}", version.replace('.', "_"), module);
            quote!(crate::runtime::#module::#ident)
        } else {
            let module = format_ident!("{module}");
            quote!(crate::pumpkin::plugin::#module::#ident)
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub(super) enum Conversion {
    Identity,
    Custom(String),
    Default(Value, Option<Named>),
    Record(Named, Vec<(String, Option<String>, Conversion)>),
    Variant(Named, Named, Vec<(String, Option<Conversion>)>),
    List(Box<Conversion>),
    Option(Box<Conversion>),
    Tuple(Vec<Conversion>),
    Result(Box<Conversion>, Box<Conversion>),
    Chain(Box<Conversion>, Box<Conversion>),
}

pub(super) struct Planner<'a> {
    pub old: &'a Schema,
    pub new: &'a Schema,
    pub layouts: [&'a Layout; 2],
    pub rules: &'a Rules,
    pub used: BTreeSet<String>,
    pub used_type_renames: BTreeSet<String>,
    pub defaults: BTreeSet<String>,
    pub adapters: BTreeSet<(String, bool)>,
}

impl Planner<'_> {
    fn match_named(&mut self, old_path: &str, new_path: &str) -> bool {
        if old_path == new_path {
            true
        } else if self
            .rules
            .type_renames
            .get(old_path)
            .is_some_and(|target| target == new_path)
        {
            self.used_type_renames.insert(old_path.into());
            true
        } else {
            false
        }
    }
    fn custom(&mut self, key: &str, name: &str, input: bool) -> Result<Conversion, String> {
        syn::parse_str::<syn::Ident>(name).map_err(|_| format!("{key}: invalid adapter {name}"))?;
        self.adapters.insert((key.into(), input));
        Ok(Conversion::Custom(name.into()))
    }

    pub fn unused(&self, issues: &mut BTreeSet<String>) {
        for (path, rule) in &self.rules.type_adapters {
            if rule.fields.is_empty() && rule.to_current.is_none() && rule.to_legacy.is_none() {
                issues.insert(format!("{path}: empty type adapter"));
            }
            let mut check = |key: &str, a: &Option<String>, b: &Option<String>| {
                for (input, name) in [(true, a), (false, b)] {
                    if let Some(name) = name
                        && !self.adapters.contains(&(key.into(), input))
                    {
                        issues.insert(format!("{key}: unused type adapter {name}"));
                    }
                }
            };
            check(path, &rule.to_current, &rule.to_legacy);
            for (name, f) in &rule.fields {
                check(&format!("{path}/{name}"), &f.to_current, &f.to_legacy);
            }
            for name in rule.fields.keys() {
                let key = format!("{path}/{name}");
                if !self.used.contains(&key) {
                    issues.insert(format!("unused field migration {key}"));
                }
            }
        }
        for key in &self.rules.creates {
            if !self.used.contains(key) {
                issues.insert(format!("unused create declaration {key}"));
            }
        }
        for path in self.rules.type_renames.keys() {
            if !self.used_type_renames.contains(path) {
                issues.insert(format!("unused type rename {path}"));
            }
        }
    }

    // A type-only converter cannot read host state. Even an explicit Rust
    // field converter cannot safely initialize fields hidden from an updater.
    fn added_field(
        &self,
        old: Option<&str>,
        new: &str,
        seen: &mut BTreeSet<(Option<String>, String)>,
    ) -> Option<String> {
        if !seen.insert((old.map(str::to_owned), new.to_owned())) {
            return None;
        }
        let old_shape = old.and_then(|o| self.old.shapes.get(o));
        if let Some(Shape::Alias(_, o)) = old_shape {
            return self.added_field(Some(o), new, seen);
        }
        match (old_shape, self.new.shapes.get(new)?) {
            (_, Shape::Alias(_, t)) => self.added_field(old, t, seen),
            (old_shape, Shape::Record(path)) => {
                let old_path = match old_shape {
                    Some(Shape::Record(p)) => Some(p.as_str()),
                    _ => None,
                };
                let old_fields = old_path
                    .and_then(|p| self.old.records.get(p))
                    .map_or(&[][..], Vec::as_slice);
                let fields = old_path.and_then(|p| self.rules.type_adapters.get(p));
                for (name, child) in &self.new.records[path] {
                    let matched = old_fields.iter().find(|(n, _)| {
                        let rule = fields.and_then(|r| r.fields.get(n));
                        !rule.is_some_and(|r| r.remove)
                            && rule.and_then(|r| r.rename.as_ref()).unwrap_or(n) == name
                    });
                    let Some((_, old_child)) = matched else {
                        return Some(format!("{path}/{name}"));
                    };
                    if let Some(key) = self.added_field(Some(old_child), child, seen) {
                        return Some(key);
                    }
                }
                None
            }
            (Some(Shape::Variant(_, old_cases)), Shape::Variant(_, new_cases)) => {
                new_cases.iter().find_map(|(name, ty)| {
                    let old_ty = old_cases
                        .iter()
                        .find(|(n, _)| n == name)
                        .map(|(_, t)| t.as_str());
                    self.added_field(old_ty, ty, seen)
                })
            }
            (_, Shape::Variant(_, cases)) => cases
                .iter()
                .find_map(|(_, ty)| self.added_field(None, ty, seen)),
            (Some(Shape::List(_, o)), Shape::List(_, t))
            | (Some(Shape::Option(_, o)), Shape::Option(_, t)) => {
                self.added_field(Some(o), t, seen)
            }
            (_, Shape::List(_, t) | Shape::Option(_, t)) => self.added_field(None, t, seen),
            (Some(Shape::Result(oa, ob)), Shape::Result(a, b)) => self
                .added_field(Some(oa), a, seen)
                .or_else(|| self.added_field(Some(ob), b, seen)),
            (_, Shape::Result(a, b)) => self
                .added_field(None, a, seen)
                .or_else(|| self.added_field(None, b, seen)),
            (Some(Shape::Tuple(oitems)), Shape::Tuple(items)) if oitems.len() == items.len() => {
                oitems
                    .iter()
                    .zip(items)
                    .find_map(|(o, t)| self.added_field(Some(o), t, seen))
            }
            (_, Shape::Tuple(items)) => items.iter().find_map(|t| self.added_field(None, t, seen)),
            (_, Shape::Enum(_)) => None,
        }
    }

    pub fn input(&mut self, old: &str, new: &str, op: &str) -> Result<Conversion, String> {
        let conversion = self.convert(old, new, true);
        if let Some(field) = self.added_field(Some(old), new, &mut BTreeSet::new()) {
            if !self.rules.creates.contains(op) {
                let reason = format!(
                    "{field}: declare creates for {op} or supply an update adapter preserving existing fields"
                );
                return Err(match conversion {
                    Err(err) => format!("{reason} ({err})"),
                    Ok(_) => reason,
                });
            }
            self.used.insert(op.into());
        }
        conversion
    }

    pub fn convert(&mut self, old: &str, new: &str, input: bool) -> Result<Conversion, String> {
        if old == new {
            return Ok(Conversion::Identity);
        }
        if self.old.handles.contains(old) || self.new.handles.contains(new) {
            return Err("resource ownership requires an operation adapter".into());
        }
        let a = self.old.shapes.get(old);
        let b = self.new.shapes.get(new);
        let from = usize::from(!input);
        let to = 1 - from;
        let direction = if input { "to_current" } else { "to_legacy" };
        let custom = match (a, b) {
            (
                Some(Shape::Record(x) | Shape::Variant(x, _) | Shape::Enum(x)),
                Some(Shape::Record(y) | Shape::Variant(y, _) | Shape::Enum(y)),
            ) if self.match_named(x, y) => self
                .rules
                .type_adapters
                .get(x)
                .and_then(|r| {
                    if input {
                        r.to_current.as_ref()
                    } else {
                        r.to_legacy.as_ref()
                    }
                })
                .map(|name| (x, name)),
            _ => None,
        };
        if let Some((path, name)) = custom {
            return self.custom(path, name, input);
        }
        match (a, b) {
            (Some(Shape::Enum(x)), Some(Shape::Enum(y))) if self.match_named(x, y) => {
                let (src_cases, dst_cases, src_path, dst_path) = if input {
                    (&self.old.enums[old], &self.new.enums[new], x, y)
                } else {
                    (&self.new.enums[new], &self.old.enums[old], y, x)
                };
                if src_cases.iter().all(|c| dst_cases.contains(c)) {
                    Ok(Conversion::Variant(
                        Named::new(src_path, self.layouts[from]),
                        Named::new(dst_path, self.layouts[to]),
                        src_cases.iter().map(|c| (c.clone(), None)).collect(),
                    ))
                } else {
                    Err(format!("{x} requires an explicit {direction} adapter"))
                }
            }
            (Some(Shape::Record(x)), Some(Shape::Record(y))) if self.match_named(x, y) => {
                self.record(x, y, input, to)
            }
            (Some(Shape::Variant(x, old_cases)), Some(Shape::Variant(y, new_cases)))
                if self.match_named(x, y) =>
            {
                if old_cases.len() != new_cases.len() {
                    return Err(format!(
                        "{x}: explicit {direction} variant adapter required"
                    ));
                }
                let mut cases = Vec::new();
                for (name, ty) in old_cases {
                    let (_, next) = new_cases.iter().find(|(n, _)| n == name).ok_or_else(|| {
                        format!("{x}/{name}: explicit {direction} variant adapter required")
                    })?;
                    let payload = if ty.is_empty() && next.is_empty() {
                        None
                    } else {
                        Some(self.convert(ty, next, input)?)
                    };
                    cases.push((name.clone(), payload));
                }
                let (src_path, dst_path) = if input { (x, y) } else { (y, x) };
                Ok(Conversion::Variant(
                    Named::new(src_path, self.layouts[from]),
                    Named::new(dst_path, self.layouts[to]),
                    cases,
                ))
            }
            (Some(Shape::Alias(a, x)), Some(Shape::Alias(b, y))) if a == b => {
                self.convert(x, y, input)
            }
            (Some(Shape::List(a, x)), Some(Shape::List(b, y))) if a == b => {
                Ok(Conversion::List(Box::new(self.convert(x, y, input)?)))
            }
            (Some(Shape::Option(a, x)), Some(Shape::Option(b, y))) if a == b => {
                Ok(Conversion::Option(Box::new(self.convert(x, y, input)?)))
            }
            (Some(Shape::Tuple(x)), Some(Shape::Tuple(y))) if x.len() == y.len() => {
                Ok(Conversion::Tuple(
                    x.iter()
                        .zip(y)
                        .map(|(a, b)| self.convert(a, b, input))
                        .collect::<Result<_, _>>()?,
                ))
            }
            (Some(Shape::Result(a, b)), Some(Shape::Result(c, d))) => Ok(Conversion::Result(
                Box::new(self.convert(a, c, input)?),
                Box::new(self.convert(b, d, input)?),
            )),
            _ => Err("incompatible types require an operation adapter".into()),
        }
    }

    fn record(
        &mut self,
        old_path: &str,
        new_path: &str,
        input: bool,
        to: usize,
    ) -> Result<Conversion, String> {
        let left = &self.old.records[old_path];
        let right = &self.new.records[new_path];
        let rule = self.rules.type_adapters.get(old_path);
        let mut mapped = BTreeSet::new();
        let mut fields = Vec::new();
        for (name, ty) in left {
            let key = format!("{old_path}/{name}");
            let f = rule.and_then(|r| r.fields.get(name));
            if let Some(f) = f {
                if f.remove
                    && (f.rename.is_some() || f.to_current.is_some() || f.to_legacy.is_some())
                    || f.rename.as_ref() == Some(name)
                    || (!f.remove
                        && f.rename.is_none()
                        && f.to_current.is_none()
                        && f.to_legacy.is_none())
                {
                    return Err(format!("{key}: conflicting or empty field migration"));
                }
                self.used.insert(key.clone());
            }
            let target = f.and_then(|f| f.rename.as_ref()).unwrap_or(name);
            let other = right.iter().find(|(n, _)| n == target);
            if f.is_some_and(|f| f.remove) {
                if other.is_some() {
                    return Err(format!("{key}: field still exists"));
                }
                if !input {
                    fields.push((name.clone(), None, self.default(&key, ty, 0)?));
                }
                continue;
            }
            let (_, next) = other.ok_or_else(|| format!("{key}: declare rename or remove"))?;
            if !mapped.insert(target) {
                return Err(format!("{key}: duplicate destination {target}"));
            }
            let conv = if let Some(adapter) = f.and_then(|f| {
                if input {
                    f.to_current.as_ref()
                } else {
                    f.to_legacy.as_ref()
                }
            }) {
                self.custom(&key, adapter, input)?
            } else {
                self.convert(ty, next, input)
                    .map_err(|e| format!("{key}: {e}"))?
            };
            let (source, dest) = if input {
                (name, target)
            } else {
                (target, name)
            };
            fields.push((dest.clone(), Some(source.clone()), conv));
        }
        if input {
            for (name, ty) in right {
                if !mapped.contains(name) {
                    let key = format!("{old_path}/{name}");
                    fields.push((name.clone(), None, self.default(&key, ty, to)?));
                }
            }
        }
        let target = if input { new_path } else { old_path };
        Ok(Conversion::Record(
            Named::new(target, self.layouts[to]),
            fields,
        ))
    }

    fn default(&mut self, key: &str, ty: &str, index: usize) -> Result<Conversion, String> {
        let schema = if index == 0 { self.old } else { self.new };
        let value = self
            .rules
            .defaults
            .get(key)
            .filter(|v| super::valid_default(schema, ty, v))
            .ok_or_else(|| format!("{key} needs a valid explicit default"))?;
        self.defaults.insert(key.into());
        let named = match schema.shapes.get(ty) {
            Some(Shape::Enum(path)) => Some(Named::new(path, self.layouts[index])),
            _ => None,
        };
        Ok(Conversion::Default(value.clone(), named))
    }
}

fn field(name: &str) -> Result<syn::Ident, String> {
    syn::parse_str(&name.to_snake_case()).map_err(|_| format!("unsupported Rust field {name}"))
}

impl Conversion {
    // Compose container elements before collecting so each list is traversed once.
    pub fn then(self, next: Self) -> Self {
        match (self, next) {
            (Self::Identity, c) | (c, Self::Identity) => c,
            (Self::Variant(src, _, a), Self::Variant(_, dst, b))
                if a.iter().all(|(_, p)| p.is_none())
                    && b.iter().all(|(_, p)| p.is_none())
                    && a.iter().all(|(name, _)| b.iter().any(|(n, _)| n == name)) =>
            {
                Self::Variant(src, dst, a)
            }
            (Self::List(a), Self::List(b)) => Self::List(Box::new(a.then(*b))),
            (Self::Option(a), Self::Option(b)) => Self::Option(Box::new(a.then(*b))),
            (a, b) => Self::Chain(Box::new(a), Box::new(b)),
        }
    }

    pub fn validate(&self, bindings: &RustBindings) -> Result<(), String> {
        self.emit(quote!(value), bindings).map(drop)
    }
    pub fn emit(&self, value: TokenStream, bindings: &RustBindings) -> Result<TokenStream, String> {
        Ok(match self {
            Self::Identity => value,
            Self::Custom(adapter) => {
                let function = bindings.check_adapter("type conversion", adapter, 1, false)?;
                quote!(#function(#value))
            }
            Self::Default(value, named) => {
                if let (Some(named), Value::String(case)) = (named, value) {
                    let ty = named.rust()?;
                    let ident = format_ident!("{}", case.to_upper_camel_case());
                    quote!(#ty::#ident)
                } else {
                    super::emit::literal(value)?
                }
            }
            Self::Record(target, fields) => {
                let target = target.rust()?;
                let mut init = Vec::new();
                for (dest, source, c) in fields {
                    let dest = field(dest)?;
                    let input = if let Some(source) = source {
                        let name = field(source)?;
                        quote!(record.#name)
                    } else {
                        TokenStream::new()
                    };
                    let expr = c.emit(input, bindings)?;
                    init.push(quote!(#dest:#expr));
                }
                quote!({let record=#value; #target{#(#init,)*}})
            }
            Self::Variant(source, target, cases) => {
                let source = source.rust()?;
                let target = target.rust()?;
                let mut arms = Vec::new();
                for (name, payload) in cases {
                    let ident = format_ident!("{}", name.to_upper_camel_case());
                    arms.push(if let Some(c) = payload {
                        let expr = c.emit(quote!(payload), bindings)?;
                        quote!(#source::#ident(payload)=>#target::#ident(#expr))
                    } else {
                        quote!(#source::#ident=>#target::#ident)
                    });
                }
                quote!(match #value {#(#arms,)*})
            }
            Self::List(c) | Self::Option(c) => {
                let expr = c.emit(quote!(item), bindings)?;
                if matches!(self, Self::List(_)) {
                    quote!((#value).into_iter().map(|item|#expr).collect::<Vec<_>>())
                } else {
                    quote!((#value).map(|item|#expr))
                }
            }
            Self::Tuple(items) => {
                let mut parts = Vec::new();
                for (index, c) in items.iter().enumerate() {
                    let i = syn::Index::from(index);
                    parts.push(c.emit(quote!(tuple.#i), bindings)?);
                }
                quote!({let tuple=#value; (#(#parts,)*)})
            }
            Self::Result(ok, err) => {
                let ok = ok.emit(quote!(item), bindings)?;
                let err = err.emit(quote!(item), bindings)?;
                quote!(match #value {Ok(item)=>Ok(#ok),Err(item)=>Err(#err)})
            }
            Self::Chain(first, second) => {
                let expr = first.emit(value, bindings)?;
                second.emit(expr, bindings)?
            }
        })
    }
}
pub(crate) type Definitions = BTreeMap<String, BTreeMap<String, TokenStream>>;
pub(crate) fn declarations(defs: Definitions) -> TokenStream {
    let mut output = TokenStream::new();
    for (name, types) in defs {
        let module = format_ident!("{name}");
        let types = types.into_values();
        output.extend(quote!(mod #module {#(#types)*}));
    }
    output
}

// Generate the historical representation from the complete declaration,
// independently of which fields an adapter reads or writes.
pub(super) fn wire(
    resolve: &Resolve,
    ty: wit_parser::Type,
    layout: &Layout,
    defs: &mut Definitions,
) -> Result<TokenStream, String> {
    use super::{legacy::wire_type, services::canonical};
    use wit_parser::{Type, TypeOwner};
    let Type::Id(id) = ty else {
        return wire_type(resolve, ty);
    };
    let id = canonical(resolve, id);
    let def = &resolve.types[id];
    let mut inner = |ty| wire(resolve, ty, layout, defs);
    match &def.kind {
        TypeDefKind::Type(t) => return inner(*t),
        TypeDefKind::Handle(wit_parser::Handle::Own(id) | wit_parser::Handle::Borrow(id)) => {
            let marker = inner(Type::Id(*id))?;
            return Ok(quote!(wasmtime::component::Resource<#marker>));
        }
        TypeDefKind::Future(None) => return Ok(quote!(wasmtime::component::FutureReader<()>)),
        TypeDefKind::Option(t) => {
            let t = inner(*t)?;
            return Ok(quote!(Option<#t>));
        }
        TypeDefKind::List(t) => {
            let t = inner(*t)?;
            return Ok(quote!(Vec<#t>));
        }
        TypeDefKind::Tuple(t) => {
            let items = t
                .types
                .iter()
                .copied()
                .map(inner)
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(quote!((#(#items,)*)));
        }
        TypeDefKind::Result(r) => {
            let ok =
                r.ok.map(&mut inner)
                    .transpose()?
                    .unwrap_or_else(|| quote!(()));
            let err = r.err.map(inner).transpose()?.unwrap_or_else(|| quote!(()));
            return Ok(quote!(Result<#ok,#err>));
        }
        _ => {}
    }
    let (TypeOwner::Interface(owner), Some(name)) = (def.owner, &def.name) else {
        return wire_type(resolve, ty);
    };
    let iface = &resolve.interfaces[owner];
    let package = &resolve.packages[iface.package.ok_or("unbound interface")?].name;
    let module = iface.name.as_ref().ok_or("missing interface name")?;
    let path = format!(
        "{}:{}/{module}/type:{name}",
        package.namespace, package.name
    );
    let version = match layout.get(&path) {
        None => return wire_type(resolve, ty),
        Some(Historical::Marker(marker)) => {
            let marker = super::services::marker_path(marker)?;
            return Ok(quote!(#marker));
        }
        Some(Historical::Version(version)) => version,
    };
    let module = format!("v{}_{}", version.replace('.', "_"), module.to_snake_case());
    let historical = Named::new(&path, layout).rust()?;
    if defs.get(&module).is_some_and(|d| d.contains_key(&path)) {
        return Ok(historical);
    }
    let ident = format_ident!("{}", name.to_upper_camel_case());
    let derives = quote!(#[derive(wasmtime::component::ComponentType,wasmtime::component::Lift,wasmtime::component::Lower)]);
    let definition = match &def.kind {
        TypeDefKind::Resource => quote!(pub(super) struct #ident;),
        TypeDefKind::Flags(flags) => {
            let items = flags.flags.iter().map(|flag| {
                let name = &flag.name;
                let key = format_ident!("{}", name.to_shouty_snake_case());
                quote!(#[component(name=#name)] const #key;)
            });
            quote!(wasmtime::component::flags!(#ident { #(#items)* });)
        }
        TypeDefKind::Enum(e) => {
            let cases = e.cases.iter().map(|c| {
                let name = &c.name;
                let case = format_ident!("{}", name.to_upper_camel_case());
                quote!(#[component(name=#name)] #case)
            });
            let repr = match e.tag() {
                wit_parser::Int::U8 => quote!(u8),
                wit_parser::Int::U16 => quote!(u16),
                wit_parser::Int::U32 => quote!(u32),
                wit_parser::Int::U64 => quote!(u64),
            };
            quote!(#derives #[allow(dead_code, reason = "Historical cases may only be constructed by Wasmtime when lifting guest inputs")] #[derive(Clone,Copy)] #[component(enum)] #[repr(#repr)] pub(super) enum #ident {#(#cases,)*})
        }
        TypeDefKind::Record(r) => {
            let mut members = Vec::new();
            for f in &r.fields {
                let name = &f.name;
                let member = field(name)?;
                let ty = wire(resolve, f.ty, layout, defs)?;
                members.push(quote!(#[component(name=#name)] pub(super) #member:#ty));
            }
            quote!(#derives #[component(record)] pub(super) struct #ident{#(#members,)*})
        }
        TypeDefKind::Variant(v) => {
            let mut cases = Vec::new();
            for c in &v.cases {
                let name = &c.name;
                let case = format_ident!("{}", name.to_upper_camel_case());
                let payload = if let Some(ty) = c.ty {
                    let ty = wire(resolve, ty, layout, defs)?;
                    quote!((#ty))
                } else {
                    TokenStream::new()
                };
                cases.push(quote!(#[component(name=#name)] #case #payload));
            }
            quote!(#derives #[component(variant)] pub(super) enum #ident {#(#cases,)*})
        }
        _ => return Err(format!("unsupported historical type {path}")),
    };
    defs.entry(module).or_default().insert(path, definition);
    Ok(historical)
}
