//! Rust event declarations for WIT and host generation.
//! Run `cargo run --locked -p pumpkin-codegen -- event-ir` to inspect the IR as JSON.
//! Fields retain declaration order. Event names sort independently of the WIT ABI.

pub(crate) mod bindings;
mod conversion;
mod emit;
mod migration;
mod model;
mod order;
mod projection;
pub(crate) mod types;

pub use model::{Conversion, Extension, FieldDefault, ResolvedEvent, WireField};

use crate::extract_doc_comments;
use serde::Serialize;
use std::{collections::BTreeMap, fs, path::Path};
use syn::{Attribute, Fields, Item, ItemStruct, Token, punctuated::Punctuated};
use types::Names;
pub use types::Type;

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Writeback {
    Replace,
    Only(Vec<String>),
}

#[derive(Debug, Serialize)]
pub struct Event {
    pub path: String,
    pub docs: Option<String>,
    pub cancellable: bool,
    pub writeback: Writeback,
    pub fields: Vec<Field>,
}

#[derive(Debug, Serialize)]
pub struct Field {
    pub name: String,
    pub docs: Option<String>,
    pub ty: Type,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<FieldDefault>,
    pub hidden: bool,
    /// Fields added to a published event go into a separate record with its own accessors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub read_only_extension: bool,
}

/// Inputs for a development contract. Frozen packages keep their published WIT.
pub struct Contract {
    pub version: &'static str,
    pub(crate) published: &'static str,
    pub(crate) lock: &'static str,
    pub(crate) prelude: &'static str,
    pub(crate) world: &'static str,
}

impl Contract {
    pub fn package_version(&self) -> Result<String, String> {
        let line = self
            .world
            .lines()
            .map(str::trim)
            .find(|line| line.starts_with("package ") && line.ends_with(';'))
            .ok_or("missing package header in world template")?;
        let (_, version) = line
            .trim_end_matches(';')
            .split_once('@')
            .ok_or("missing package version in world template")?;
        if !version.starts_with(&format!("{}.", self.version)) {
            return Err(format!(
                "world template version {version} does not match track {}",
                self.version
            ));
        }
        Ok(version.to_owned())
    }
    pub(crate) fn read_lock(&self) -> Result<Vec<order::Entry>, String> {
        let lock = order::read_lock(Path::new(self.lock))?;
        order::verify_prefix(&lock, self.published)?;
        Ok(lock)
    }

    pub fn resolve<'a>(
        &self,
        events: &'a BTreeMap<String, Event>,
    ) -> Result<Vec<ResolvedEvent<'a>>, String> {
        order::resolve(events, &self.read_lock()?).map_err(|e| format!("v{}: {e}", self.version))
    }

    pub fn resolve_and_update<'a>(
        &self,
        events: &'a BTreeMap<String, Event>,
    ) -> Result<Vec<ResolvedEvent<'a>>, String> {
        crate::versions::ensure_development()?;
        let locked = self.read_lock()?;
        let resolved =
            order::resolve(events, &locked).map_err(|e| format!("v{}: {e}", self.version))?;
        for event in &resolved {
            conversion::generate(event)?;
        }
        order::resolve_with_lock(events, Path::new(self.lock), locked)
            .map_err(|e| format!("v{}: {e}", self.version))
    }

    pub fn render(&self, events: &BTreeMap<String, Event>) -> Result<String, String> {
        self.compile(events).map(|(_, wit)| wit)
    }

    /// Produce the declarations and bindings from one snapshot of the ABI lock.
    pub(crate) fn compile<'a>(
        &self,
        events: &'a BTreeMap<String, Event>,
    ) -> Result<(Vec<ResolvedEvent<'a>>, String), String> {
        let lock = self.read_lock()?;
        let resolved =
            order::resolve(events, &lock).map_err(|e| format!("v{}: {e}", self.version))?;
        let methods = order::method_order(&resolved, &lock)?;
        let wit = emit::render(self.prelude, &resolved, &methods)?;
        Ok((resolved, wit))
    }
}

pub(crate) const SOURCE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/pumpkin-core/src/plugin/api/events"
);

/// The dispatcher keys payloads by their unqualified Rust names.
pub fn collect() -> Result<BTreeMap<String, Event>, String> {
    let root = Path::new(SOURCE);
    let mut events = BTreeMap::new();
    read_module(root, "pumpkin_core::plugin::api::events", &mut events)?;
    Ok(events)
}

fn read_module(
    dir: &Path,
    module: &str,
    events: &mut BTreeMap<String, Event>,
) -> Result<(), String> {
    let index = dir.join("mod.rs");
    let file = if index.is_file() {
        index
    } else {
        dir.with_extension("rs")
    };
    let source = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let parsed = syn::parse_file(&source).map_err(|e| format!("{}: {e}", file.display()))?;
    visit(dir, module, &parsed.items, events)
}

fn conditional(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
}

fn visit(
    dir: &Path,
    module: &str,
    items: &[Item],
    events: &mut BTreeMap<String, Event>,
) -> Result<(), String> {
    let names = Names::new(module, items);
    for item in items {
        match item {
            Item::Mod(child) => {
                if child.attrs.iter().any(|a| {
                    a.path().is_ident("cfg")
                        && a.parse_args::<syn::Ident>().is_ok_and(|id| id == "test")
                }) {
                    continue;
                }
                let path = format!("{module}::{}", child.ident);
                if conditional(&child.attrs)
                    || child.attrs.iter().any(|a| a.path().is_ident("path"))
                {
                    return Err(format!(
                        "{path}: unsupported conditional or redirected module"
                    ));
                }
                let child_dir = dir.join(child.ident.to_string());
                if let Some((_, items)) = &child.content {
                    visit(&child_dir, &path, items, events)?;
                } else {
                    read_module(&child_dir, &path, events)?;
                }
            }
            Item::Struct(item) => {
                let name = item.ident.to_string();
                let path = format!("{module}::{name}");
                if item.attrs.iter().any(|a| a.path().is_ident("cfg_attr")) {
                    return Err(format!("{path}: conditional attributes are unsupported"));
                }
                if !derives_event(&item.attrs, &names).map_err(|e| format!("{path}: {e}"))? {
                    continue;
                }
                if let Some(previous) = events.get(&name) {
                    return Err(format!(
                        "Duplicate payload name in {} and {path}",
                        previous.path
                    ));
                }
                events.insert(name, parse_event(item, path, &names)?);
            }
            _ => {}
        }
    }
    Ok(())
}

fn derives_event(attrs: &[Attribute], names: &Names) -> syn::Result<bool> {
    for attr in attrs.iter().filter(|a| a.path().is_ident("derive")) {
        let paths = attr.parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)?;
        for path in paths {
            if names
                .macro_is(&path, "Event")
                .map_err(|e| syn::Error::new_spanned(path, e))?
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn event_attr<'a>(attrs: &'a [Attribute], path: &str) -> Result<Option<&'a Attribute>, String> {
    let mut attrs = attrs.iter().filter(|a| a.path().is_ident("event"));
    let first = attrs.next();
    if attrs.next().is_some() {
        return Err(format!("{path}: duplicate #[event] attribute"));
    }
    Ok(first)
}

fn writeback(
    item: &ItemStruct,
    path: &str,
    cancellable: bool,
    fields: &mut [Field],
) -> Result<Writeback, String> {
    let attr = event_attr(&item.attrs, path)?;
    let selective = match attr {
        None => false,
        Some(attr) => match attr
            .parse_args::<syn::Meta>()
            .map_err(|e| format!("{path}: {e}"))?
        {
            syn::Meta::Path(key) if key.is_ident("cancel_only") && cancellable => false,
            syn::Meta::NameValue(meta)
                if meta.path.is_ident("writeback")
                    && matches!(&meta.value, syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(value), .. }) if value.value() == "selective") =>
            {
                true
            }
            _ => {
                return Err(format!(
                    "{path}: expected selective writeback or cancel_only on a cancellable event"
                ));
            }
        },
    };
    let mut writable = Vec::new();
    for (field, resolved) in item.fields.iter().zip(fields) {
        let location = format!("{path}.{}", resolved.name);
        let Some(marker) = event_attr(&field.attrs, &location)? else {
            continue;
        };
        match marker
            .parse_args::<syn::Meta>()
            .map_err(|e| format!("{location}: {e}"))?
        {
            syn::Meta::Path(key) if key.is_ident("writable") && selective => {
                writable.push(resolved.name.clone())
            }
            syn::Meta::NameValue(meta)
                if meta.path.is_ident("extension")
                    || meta.path.is_ident("read_only_extension")
                    || (selective && meta.path.is_ident("writable_extension")) =>
            {
                if meta.path.is_ident("writable_extension") {
                    writable.push(resolved.name.clone());
                }
                resolved.read_only_extension = meta.path.is_ident("read_only_extension");
                let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(value),
                    ..
                }) = meta.value
                else {
                    return Err(format!("{location}: expected an extension record name"));
                };
                resolved.extension = Some(value.value());
            }
            syn::Meta::NameValue(meta)
                if meta.path.is_ident("hidden") || meta.path.is_ident("default") =>
            {
                resolved.hidden = meta.path.is_ident("hidden");
                let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(value),
                    ..
                }) = meta.value
                else {
                    return Err(format!("{location}: expected an event default string"));
                };
                resolved.default = Some(match value.value().as_str() {
                    "none" => FieldDefault::None,
                    "air" => FieldDefault::Air,
                    "fire" => FieldDefault::Fire,
                    "ice" => FieldDefault::Ice,
                    "snow" => FieldDefault::Snow,
                    "water" => FieldDefault::Water,
                    "white" => FieldDefault::White,
                    value => return Err(format!("{location}: unknown event default {value}")),
                });
            }
            _ => {
                return Err(format!(
                    "{location}: expected a default, hidden value, extension or writable field on a selective event"
                ));
            }
        }
    }
    if attr.is_none() {
        return Ok(Writeback::Replace);
    }
    if cancellable {
        writable.push("cancelled".into());
    }
    Ok(Writeback::Only(writable))
}

fn parse_event(item: &ItemStruct, path: String, names: &Names) -> Result<Event, String> {
    let Fields::Named(fields) = &item.fields else {
        return Err(format!("{path}: expected named fields"));
    };
    if conditional(&item.attrs) || fields.named.iter().any(|f| conditional(&f.attrs)) {
        return Err(format!(
            "{path}: conditional events and fields are unsupported"
        ));
    }
    if !item.generics.params.is_empty() {
        return Err(format!("{path}: generic events are unsupported"));
    }
    let mut cancellable = false;
    for attr in &item.attrs {
        cancellable |= names.macro_is(attr.path(), "cancellable")?;
    }
    let mut result = Vec::new();
    for field in &fields.named {
        let name = field.ident.as_ref().expect("named field").to_string();
        if cancellable && name == "cancelled" {
            return Err(format!("{path}: #[cancellable] already adds cancelled"));
        }
        let ty = names
            .lower(&field.ty)
            .map_err(|e| format!("{path}.{name}: {e}"))?;
        result.push(Field {
            default: None,
            hidden: false,
            extension: None,
            read_only_extension: false,
            name,
            docs: extract_doc_comments(&field.attrs),
            ty,
        });
    }
    // Mirror pumpkin_macros::cancellable, which appends this field after parsing.
    if cancellable {
        result.push(Field {
            default: None,
            hidden: false,
            extension: None,
            read_only_extension: false,
            name: "cancelled".into(),
            docs: None,
            ty: Type::named("bool"),
        });
    }
    Ok(Event {
        writeback: writeback(item, &path, cancellable, &mut result)?,
        path,
        docs: extract_doc_comments(&item.attrs),
        cancellable,
        fields: result,
    })
}

#[cfg(test)]
mod tests;
