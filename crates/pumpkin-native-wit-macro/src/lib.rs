//! Proc-macro entry point for generating Pumpkin native WIT host bindings.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitStr, Result, Token, braced};

mod abi_gen;
mod codegen;
mod rust;
mod symbol_name;
mod types;

use codegen::{ImportMode, Opts};

#[proc_macro]
pub fn bindgen(input: TokenStream) -> TokenStream {
    match bindgen_impl(input.into()) {
        Ok(ts) => ts.into(),
        Err(err) => err.to_compile_error().into(),
    }
}

fn bindgen_impl(input: TokenStream2) -> Result<TokenStream2> {
    let config: BindgenConfig = syn::parse2(input)?;

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let wit_path = PathBuf::from(&manifest_dir).join(&config.path);

    let mut resolve = wit_parser::Resolve::new();
    let (pkg, sources) = resolve.push_path(&wit_path).map_err(|err| {
        syn::Error::new(
            proc_macro2::Span::call_site(),
            format!("failed to load WIT from `{}`: {err}", wit_path.display()),
        )
    })?;
    let wit_files: Vec<PathBuf> = sources.paths().map(Path::to_path_buf).collect();

    let world_id = resolve
        .select_world(&[pkg], Some(&config.world))
        .map_err(|err| {
            syn::Error::new(
                proc_macro2::Span::call_site(),
                format!("failed to select WIT world `{}`: {err}", config.world),
            )
        })?;

    let opts = Opts {
        store_data: config.store_data,
        default_import: config.default_import,
        imports: config.imports,
        overrides: config.overrides,
        types: config.types,
    };

    let mut code = opts
        .generate(&mut resolve, world_id)
        .map_err(|err| syn::Error::new(proc_macro2::Span::call_site(), format!("{err}")))?;

    for file in &wit_files {
        let _ = writeln!(
            code,
            "const _: &[u8] = include_bytes!(r#\"{}\"#);",
            file.display()
        );
    }

    code.parse::<TokenStream2>().map_err(|err| {
        syn::Error::new(
            proc_macro2::Span::call_site(),
            format!("pumpkin-native-wit-macro generated invalid Rust tokens: {err}"),
        )
    })
}

struct BindgenConfig {
    path: String,
    world: String,
    store_data: String,
    default_import: ImportMode,
    imports: HashMap<String, ImportMode>,
    overrides: HashMap<String, String>,
    types: HashMap<String, String>,
}

impl Parse for BindgenConfig {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let content;
        braced!(content in input);

        let mut path = None::<String>;
        let mut world = None::<String>;
        let mut store_data = None::<String>;
        let mut default_import = ImportMode::default();
        let mut imports = HashMap::new();
        let mut overrides = HashMap::new();
        let mut types = HashMap::new();

        while !content.is_empty() {
            let key: Ident = content.parse()?;
            content.parse::<Token![:]>()?;

            match key.to_string().as_str() {
                "path" => {
                    path = Some(content.parse::<LitStr>()?.value());
                }
                "world" => {
                    world = Some(content.parse::<LitStr>()?.value());
                }
                "store_data" => {
                    let ty: syn::Path = content.parse()?;
                    store_data = Some(quote_path(&ty));
                }
                "imports" => {
                    let inner;
                    braced!(inner in content);
                    while !inner.is_empty() {
                        if inner.peek(LitStr) {
                            let name: LitStr = inner.parse()?;
                            inner.parse::<Token![:]>()?;
                            let mode = parse_import_mode(&inner)?;
                            // Lets a world of another version take the same modes.
                            if let Some(unversioned) = strip_version(&name.value()) {
                                imports.entry(unversioned).or_insert(mode);
                            }
                            imports.insert(name.value(), mode);
                        } else {
                            let kw: Ident = inner.parse()?;
                            if kw != "default" {
                                return Err(syn::Error::new(
                                    kw.span(),
                                    format!("expected string literal or `default`, found `{kw}`"),
                                ));
                            }
                            inner.parse::<Token![:]>()?;
                            default_import = parse_import_mode(&inner)?;
                        }
                        if inner.peek(Token![,]) {
                            inner.parse::<Token![,]>()?;
                        }
                    }
                }
                "overrides" | "types" => {
                    let inner;
                    braced!(inner in content);
                    let map = if key == "overrides" {
                        &mut overrides
                    } else {
                        &mut types
                    };
                    parse_path_map(&inner, None, map)?;
                }
                other => {
                    return Err(syn::Error::new(
                        key.span(),
                        format!("unknown bindgen option `{other}`"),
                    ));
                }
            }

            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }

        Ok(Self {
            path: path.ok_or_else(|| {
                syn::Error::new(proc_macro2::Span::call_site(), "missing `path` field")
            })?,
            world: world.ok_or_else(|| {
                syn::Error::new(proc_macro2::Span::call_site(), "missing `world` field")
            })?,
            store_data: store_data.ok_or_else(|| {
                syn::Error::new(proc_macro2::Span::call_site(), "missing `store_data` field")
            })?,
            default_import,
            imports,
            overrides,
            types,
        })
    }
}

/// Entries `"key": path`, or `"prefix": { "key": path, ... }` for `prefix.key` in overrides.
fn parse_path_map(
    input: ParseStream<'_>,
    prefix: Option<&str>,
    map: &mut HashMap<String, String>,
) -> Result<()> {
    while !input.is_empty() {
        let name: LitStr = input.parse()?;
        let name = prefix.map_or_else(
            || name.value(),
            |prefix| format!("{prefix}.{}", name.value()),
        );
        input.parse::<Token![:]>()?;
        if input.peek(syn::token::Brace) {
            let group;
            braced!(group in input);
            parse_path_map(&group, Some(&name), map)?;
        } else {
            let path: syn::Path = input.parse()?;
            map.insert(name, quote_path(&path));
        }
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }
    }
    Ok(())
}

/// `key` without the package version after its `@`, if it has one.
fn strip_version(key: &str) -> Option<String> {
    let (head, tail) = key.split_once('@')?;
    let version_len = tail
        .split('.')
        .take_while(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        .map(|part| part.len() + 1)
        .sum::<usize>();
    let rest = tail.get(version_len.min(tail.len())..)?;
    Some(if rest.is_empty() {
        head.to_string()
    } else {
        format!("{head}.{rest}")
    })
}

fn parse_import_mode(input: ParseStream<'_>) -> Result<ImportMode> {
    let mut mode = ImportMode::default();
    loop {
        if input.peek(Token![async]) {
            input.parse::<Token![async]>()?;
            mode.is_async = true;
        } else {
            let ident: Ident = input.parse()?;
            match ident.to_string().as_str() {
                "store" => mode.with_store = true,
                "trappable" => mode.trappable = true,
                other => {
                    return Err(syn::Error::new(
                        ident.span(),
                        format!("unknown import mode flag `{other}`"),
                    ));
                }
            }
        }
        if input.peek(Token![|]) {
            input.parse::<Token![|]>()?;
        } else {
            break;
        }
    }
    Ok(mode)
}

fn quote_path(path: &syn::Path) -> String {
    let mut out = String::new();
    if path.leading_colon.is_some() {
        out.push_str("::");
    }
    for (i, seg) in path.segments.iter().enumerate() {
        if i > 0 {
            out.push_str("::");
        }
        let _ = write!(out, "{}", seg.ident);
    }
    out
}
