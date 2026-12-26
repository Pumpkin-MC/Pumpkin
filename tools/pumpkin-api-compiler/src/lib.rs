//! Shared Rust frontend and plugin contract generation for Cargo and the codegen CLI.
pub mod api;
pub mod compat;
pub mod coverage;
pub mod events;
mod operations;
mod output;
mod sdk;
pub mod versions;
use output::BindingTarget;
pub use output::prepare_bindings;

// Activation is explicit. Staging a successor must not change the running host.
macro_rules! active_contract {
    ($major:literal, $minor:literal) => {
        macro_rules! contract_file {
            ($file:literal) => {
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/contracts/v",
                    stringify!($major),
                    "_",
                    stringify!($minor),
                    "/",
                    $file
                )
            };
        }
        pub const CURRENT: events::Contract = events::Contract {
            version: concat!(stringify!($major), ".", stringify!($minor)),
            lock: contract_file!("abi.lock"),
            published: include_str!(contract_file!("abi.prefix")),
            prelude: include_str!(contract_file!("prelude.wit.in")),
            world: include_str!(contract_file!("plugin.wit.in")),
        };
    };
}
active_contract!(0, 2);

pub(crate) fn plugin_package_version(resolve: &wit_parser::Resolve) -> Result<String, String> {
    resolve
        .packages
        .iter()
        .find(|(_, p)| p.name.namespace == "pumpkin" && p.name.name == "plugin")
        .and_then(|(_, p)| p.name.version.as_ref())
        .map(ToString::to_string)
        .ok_or_else(|| "missing pumpkin:plugin package version".into())
}

/// Writes WIT `///` doc lines with the given indentation.
pub(crate) fn write_docs(out: &mut String, indent: &str, text: Option<&str>) {
    use std::fmt::Write;
    if let Some(text) = text {
        for line in text.lines() {
            write!(out, "{indent}///").unwrap();
            if !line.is_empty() {
                out.push(' ');
                out.push_str(line);
            }
            out.push('\n');
        }
    }
}

/// Extracts doc comment lines from a slice of syn attributes, if any.
pub fn extract_doc_comments(attrs: &[syn::Attribute]) -> Option<String> {
    let mut lines = Vec::new();
    for attr in attrs {
        if attr.path().is_ident("doc")
            && let syn::Meta::NameValue(meta) = &attr.meta
            && let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(lit),
                ..
            }) = &meta.value
        {
            let text = lit.value();
            lines.push(text.strip_prefix(' ').unwrap_or(&text).to_owned());
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

fn named(ty: &events::Type, expected: &str) -> bool {
    matches!(ty, events::Type::Named { path, args } if path == expected && args.is_empty())
}

fn primitive(path: &str) -> Option<wit_encoder::Type> {
    use wit_encoder::Type as Wit;
    Some(match path {
        "bool" => Wit::Bool,
        "char" => Wit::Char,
        "String" => Wit::String,
        "u8" => Wit::U8,
        "u16" => Wit::U16,
        "u32" => Wit::U32,
        "u64" => Wit::U64,
        "i8" => Wit::S8,
        "i16" => Wit::S16,
        "i32" => Wit::S32,
        "i64" => Wit::S64,
        "f32" => Wit::F32,
        "f64" => Wit::F64,
        _ => return None,
    })
}

/// Scalar types have the same Rust representation in guest and host signatures.
fn rust_primitive(ty: wit_parser::Type) -> Result<proc_macro2::TokenStream, String> {
    use quote::{format_ident, quote};
    use wit_parser::Type;

    let rust = match ty {
        Type::String => "String",
        Type::Bool => "bool",
        Type::Char => "char",
        Type::U8 => "u8",
        Type::U16 => "u16",
        Type::U32 => "u32",
        Type::U64 => "u64",
        Type::S8 => "i8",
        Type::S16 => "i16",
        Type::S32 => "i32",
        Type::S64 => "i64",
        Type::F32 => "f32",
        Type::F64 => "f64",
        _ => return Err(format!("unsupported WIT primitive {ty:?}")),
    };
    let ident = format_ident!("{rust}");
    Ok(quote!(#ident))
}

const MARKER: &str = "    // Generated declarations\n";

fn template_parts(template: &str) -> Result<(&str, &str), String> {
    template
        .split_once(MARKER)
        .filter(|(_, rest)| !rest.contains(MARKER))
        .ok_or_else(|| "expected exactly one generated declarations marker in WIT template".into())
}
