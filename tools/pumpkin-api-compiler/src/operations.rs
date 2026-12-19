//! Render the resolved API. Both bindgen backends consume the same package.
use crate::api::{
    Definition, Execution, Field, Gate, Interface, Kind, Operation, Parameter, Value,
};
use crate::compat::{ResourceInput, Route};
use heck::{ToKebabCase, ToShoutySnakeCase, ToSnakeCase, ToUpperCamelCase};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    path::{Path, PathBuf},
};
use wit_encoder::Ident;

fn write_gate(wit: &mut String, indent: &str, gate: &Gate) {
    if let Some(version) = &gate.since {
        writeln!(wit, "{indent}@since(version = {version})").unwrap();
    }
    if let Some(version) = &gate.deprecated {
        writeln!(wit, "{indent}@deprecated(version = {version})").unwrap();
    }
}

fn wire_name(name: &str) -> String {
    Ident::new(name.trim_start_matches("r#").to_kebab_case()).to_string()
}

// Bindgen appends `_` to WIT names that are Rust keywords.
pub(crate) fn wire_field(name: &str) -> syn::Ident {
    let name = name.trim_start_matches("r#").to_snake_case();
    if syn::parse_str::<syn::Ident>(&name).is_ok() {
        format_ident!("{name}")
    } else {
        format_ident!("{name}_")
    }
}

impl Field {
    fn rust_ident(&self) -> syn::Ident {
        format_ident!("{}", self.rust_name.as_ref().unwrap_or(&self.name))
    }
}

impl Value {
    fn wire_imports(&self, local_module: &str, out: &mut BTreeSet<(String, String)>) {
        match self {
            Self::OwnedField { module, name }
            | Self::BorrowedField { module, name }
            | Self::Mapped {
                module: Some(module),
                name,
            }
            | Self::Imported { module, name } => {
                out.insert((module.clone(), name.to_kebab_case()));
            }
            Self::Named(name)
            | Self::Alias(name)
            | Self::OwnedRecord(name)
            | Self::Mapped { module: None, name }
            | Self::Resource { name, .. } => {
                out.insert((local_module.to_owned(), name.to_kebab_case()));
            }
            Self::Option(inner) | Self::List(inner) | Self::Slice(inner) => {
                inner.wire_imports(local_module, out);
            }
            Self::Result(a, b) => {
                a.wire_imports(local_module, out);
                b.wire_imports(local_module, out);
            }
            Self::Tuple(items) => {
                for item in items {
                    item.wire_imports(local_module, out);
                }
            }
            Self::Unit | Self::Scalar(_) | Self::Str => {}
        }
    }

    fn wire(&self) -> String {
        self.wire_in("", &BTreeMap::new())
    }

    fn wire_in(&self, local_module: &str, aliases: &BTreeMap<(String, String), String>) -> String {
        let resolve = |dep: &str, name: &str| {
            let kebab = name.to_kebab_case();
            aliases
                .get(&(dep.to_owned(), kebab))
                .map(|alias| wire_name(alias))
                .unwrap_or_else(|| wire_name(name))
        };
        match self {
            Self::Unit => "_".into(),
            Self::Scalar(s) => crate::primitive(s).unwrap().to_string(),
            Self::Str => "string".into(),
            Self::Tuple(items) => format!(
                "tuple<{}>",
                items
                    .iter()
                    .map(|item| item.wire_in(local_module, aliases))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::OwnedField { module, name }
            | Self::Mapped {
                module: Some(module),
                name,
            }
            | Self::Imported { module, name } => resolve(module, name),
            Self::BorrowedField { module, name } => {
                format!("borrow<{}>", resolve(module, name))
            }
            Self::OwnedRecord(name)
            | Self::Mapped { module: None, name }
            | Self::Alias(name)
            | Self::Named(name)
            | Self::Resource {
                name,
                borrowed: false,
            } => resolve(local_module, name),
            Self::Resource {
                name,
                borrowed: true,
            } => format!("borrow<{}>", resolve(local_module, name)),
            Self::List(item) | Self::Slice(item) => {
                format!("list<{}>", item.wire_in(local_module, aliases))
            }
            Self::Option(item) => format!("option<{}>", item.wire_in(local_module, aliases)),
            Self::Result(ok, err) if **err == Self::Unit && **ok == Self::Unit => "result".into(),
            Self::Result(ok, err) if **err == Self::Unit => {
                format!("result<{}>", ok.wire_in(local_module, aliases))
            }
            Self::Result(ok, err) => format!(
                "result<{}, {}>",
                ok.wire_in(local_module, aliases),
                err.wire_in(local_module, aliases)
            ),
        }
    }

    pub(crate) fn rust(&self, module: &syn::Ident) -> TokenStream {
        match self {
            Self::Unit => quote!(()),
            Self::Scalar(s) => {
                let ty = format_ident!("{s}");
                quote!(#ty)
            }
            Self::Str => quote!(String),
            Self::Mapped {
                module: Some(module),
                name,
            }
            | Self::Imported { module, name } => {
                let module = format_ident!("{}", module.to_snake_case());
                let ty = format_ident!("{}", name.to_upper_camel_case());
                quote!(crate::pumpkin::plugin::#module::#ty)
            }
            Self::Tuple(items) => {
                let items = items.iter().map(|item| item.rust(module));
                quote!((#(#items),*))
            }
            Self::BorrowedField { module, name } | Self::OwnedField { module, name } => {
                let owner = format_ident!("{}", module.to_snake_case());
                let name = format_ident!("{name}");
                quote!(Resource<crate::pumpkin::plugin::#owner::#name>)
            }
            Self::OwnedRecord(name)
            | Self::Mapped { module: None, name }
            | Self::Alias(name)
            | Self::Named(name) => {
                let ty = format_ident!("{}", name.to_upper_camel_case());
                quote!(crate::pumpkin::plugin::#module::#ty)
            }
            Self::Resource { name, .. } => {
                let ty = format_ident!("{}", name.to_upper_camel_case());
                quote!(Resource<crate::pumpkin::plugin::#module::#ty>)
            }
            Self::List(inner) | Self::Slice(inner) => {
                let t = inner.rust(module);
                quote!(Vec<#t>)
            }
            Self::Option(inner) => {
                let t = inner.rust(module);
                quote!(Option<#t>)
            }
            Self::Result(ok, err) => {
                let t = ok.rust(module);
                let e = err.rust(module);
                quote!(Result<#t,#e>)
            }
        }
    }

    fn mapper(&self) -> Option<TokenStream> {
        if matches!(self, Self::Named(_) | Self::Imported { .. }) {
            return Some(quote!(Into::into));
        }
        self.transformed(quote!(item))
            .map(|expr| quote!(|item| #expr))
    }

    fn transformed(&self, expr: TokenStream) -> Option<TokenStream> {
        match self {
            Self::Named(_) | Self::Imported { .. } => Some(quote!(#expr.into())),
            Self::Tuple(items) => {
                let names = (0..items.len())
                    .map(|index| format_ident!("item_{index}"))
                    .collect::<Vec<_>>();
                let converted = items
                    .iter()
                    .zip(&names)
                    .map(|(item, name)| item.transformed(quote!(#name)))
                    .collect::<Vec<_>>();
                if converted.iter().all(Option::is_none) {
                    return None;
                }
                let converted = converted
                    .into_iter()
                    .zip(&names)
                    .map(|(item, name)| item.unwrap_or_else(|| quote!(#name)));
                Some(quote!({let (#(#names),*)=#expr; (#(#converted),*)}))
            }
            Self::Str => Some(quote!(&#expr)),
            Self::Slice(inner) => Some(match inner.mapper() {
                Some(f) => quote!(&#expr.into_iter().map(#f).collect::<Vec<_>>()),
                None => quote!(&#expr),
            }),
            Self::Option(inner) => inner.mapper().map(|f| quote!(#expr.map(#f))),
            Self::List(inner) => inner
                .mapper()
                .map(|f| quote!(#expr.into_iter().map(#f).collect())),
            Self::Result(ok, err) => match (ok.mapper(), err.mapper()) {
                (Some(f), Some(g)) => Some(quote!(#expr.map(#f).map_err(#g))),
                (Some(f), None) => Some(quote!(#expr.map(#f))),
                (None, Some(g)) => Some(quote!(#expr.map_err(#g))),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn convert(&self, expr: TokenStream) -> TokenStream {
        self.transformed(expr.clone()).unwrap_or(expr)
    }
}

fn declaration(
    wit: &mut String,
    def: &Definition,
    layout: Option<&BTreeMap<&str, (String, Option<&str>)>>,
) {
    declaration_in(wit, def, layout, "", &BTreeMap::new());
}

fn declaration_in(
    wit: &mut String,
    def: &Definition,
    layout: Option<&BTreeMap<&str, (String, Option<&str>)>>,
    local_module: &str,
    aliases: &BTreeMap<(String, String), String>,
) {
    if layout.is_none() {
        crate::write_docs(wit, "    ", def.docs.as_deref());
    }
    let kind = if def.flags {
        "flags"
    } else if !def.variant {
        "record"
    } else if def.fields.iter().all(|field| field.ty == Value::Unit) {
        "enum"
    } else {
        "variant"
    };
    write_gate(wit, "    ", &def.gate);
    writeln!(wit, "    {kind} {} {{", wire_name(&def.name)).unwrap();
    for Field {
        name,
        ty,
        docs: field_docs,
        ..
    } in &def.fields
    {
        let name = wire_name(name);
        let inline = if let Some((doc, trailing)) =
            layout.and_then(|comments| comments.get(name.as_str()))
        {
            wit.push_str(doc);
            *trailing
        } else {
            crate::write_docs(wit, "        ", field_docs.as_deref());
            None
        };
        match (def.variant, ty) {
            _ if def.flags => write!(wit, "        {name},"),
            (true, Value::Unit) => write!(wit, "        {name},"),
            (true, _) => write!(
                wit,
                "        {name}({}),",
                ty.wire_in(local_module, aliases)
            ),
            _ => write!(
                wit,
                "        {name}: {},",
                ty.wire_in(local_module, aliases)
            ),
        }
        .unwrap();
        if let Some(comment) = inline {
            write!(wit, " {comment}").unwrap();
        }
        wit.push('\n');
    }
    wit.push_str("    }\n");
}

/// Mixed interfaces retain their published order, stability and guest-specific
/// documentation. Only explicitly mapped declarations are regenerated. An empty
/// slot in a registry generator can supply the position on its first render.
pub(super) fn structural_types(
    input: &str,
    mut types: BTreeMap<String, &Definition>,
) -> Result<String, String> {
    let mut output = String::with_capacity(input.len());
    let mut lines = input.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let header = line.trim();
        let slot = header.strip_prefix("// Generated type ");
        let name = slot.or_else(|| {
            let (kind, name) = header.strip_suffix(" {")?.split_once(' ')?;
            matches!(kind, "enum" | "record" | "variant").then_some(name)
        });
        let Some(def) = name.and_then(|name| types.remove(name.strip_prefix('%').unwrap_or(name)))
        else {
            if slot.is_some() {
                return Err(format!("unknown or duplicate type slot {header}"));
            }
            output.push_str(line);
            continue;
        };
        let mut comments = BTreeMap::new();
        if slot.is_none() {
            // Bind public docs by field name. The old payloads and their order
            // never enter the Rust model, including for nested declarations.
            let mut doc = String::new();
            let mut depth = 0u32;
            loop {
                let field = lines
                    .next()
                    .ok_or_else(|| format!("unterminated {header}"))?;
                let trimmed = field.trim();
                if trimmed == "}" && doc.is_empty() && depth == 0 {
                    break;
                }
                if trimmed.starts_with("//") || trimmed.starts_with('@') {
                    if depth == 0 {
                        doc.push_str(field);
                    }
                    continue;
                }
                let (code, trailing) = match trimmed.split_once("//") {
                    Some((before, _)) => (before.trim(), Some(&trimmed[before.len()..])),
                    None => (trimmed, None),
                };
                if code.is_empty() {
                    continue;
                }
                if code.contains(['{', '}', '@', '/']) {
                    return Err(format!("unsupported field syntax in {header}: {trimmed}"));
                }
                if depth == 0 {
                    let key = code.split([':', ',', '(']).next().unwrap().trim();
                    if comments
                        .insert(key, (std::mem::take(&mut doc), trailing))
                        .is_some()
                    {
                        return Err(format!("duplicate field {key} in {header}"));
                    }
                }
                for c in code.chars() {
                    match c {
                        '<' | '(' => depth += 1,
                        '>' | ')' => {
                            depth = depth
                                .checked_sub(1)
                                .ok_or_else(|| format!("unbalanced field in {header}"))?
                        }
                        _ => {}
                    }
                }
            }
        }
        declaration(&mut output, def, Some(&comments));
    }
    if let Some(name) = types.keys().next() {
        return Err(format!("missing generated type slot for {name}"));
    }
    Ok(output)
}

fn signature_in(
    wit: &mut String,
    op: &Operation,
    local_module: &str,
    aliases: &BTreeMap<(String, String), String>,
) {
    let indent = if op.resource.is_some() || op.resource_method.is_some() {
        "        "
    } else {
        "    "
    };
    crate::write_docs(wit, indent, op.docs.as_deref());
    write_gate(wit, indent, &op.gate);
    let params = op
        .params
        .iter()
        .filter_map(|p| match p {
            Parameter::Context { .. } => None,
            Parameter::Guest(name, ty) => Some(format!(
                "{}: {}",
                wire_name(name),
                ty.wire_in(local_module, aliases)
            )),
        })
        .skip(usize::from(op.resource_method.is_some()))
        .collect::<Vec<_>>()
        .join(", ");
    if op.kind == Kind::Constructor {
        writeln!(wit, "{indent}constructor({params});").unwrap();
        return;
    }
    let prefix = if op.kind == Kind::Static {
        "static "
    } else {
        ""
    };
    let mode = if op.execution == Execution::Sync {
        ""
    } else {
        "async "
    };
    let result = if op.result == Value::Unit {
        String::new()
    } else {
        format!(" -> {}", op.result.wire_in(local_module, aliases))
    };
    writeln!(
        wit,
        "{indent}{}: {prefix}{mode}func({params}){result};",
        wire_name(&op.name)
    )
    .unwrap();
}

#[cfg(test)]
pub fn wit(api: &Interface) -> String {
    wit_group(&[api])
}

pub(crate) fn wit_group(apis: &[&Interface]) -> String {
    let first = apis[0];
    let mut wit = String::new();
    if let Some(version) = apis.iter().find_map(|api| api.since.as_deref()) {
        writeln!(wit, "@since(version = {version})").unwrap();
    }
    writeln!(wit, "interface {} {{", wire_name(&first.name)).unwrap();
    let mut value_imports = BTreeSet::new();
    let mut handle_imports = BTreeSet::new();
    for api in apis {
        for (module, ty) in api.imports.iter().chain(&api.reexports) {
            if module != &first.name {
                value_imports.insert((module.as_str(), ty.as_str()));
            }
        }
        for (module, ty) in &api.handle_imports {
            if module != &first.name {
                handle_imports.insert((module.as_str(), ty.as_str()));
            }
        }
    }
    for (module, ty) in value_imports.iter().chain(&handle_imports) {
        writeln!(wit, "    use {}.{{{}}};", wire_name(module), wire_name(ty)).unwrap();
    }
    let aliased = apis
        .iter()
        .flat_map(|api| &api.import_aliases)
        .collect::<BTreeSet<_>>();
    for (module, ty, alias) in &aliased {
        writeln!(
            wit,
            "    use {}.{{{} as {}}};",
            wire_name(module),
            wire_name(ty),
            wire_name(alias)
        )
        .unwrap();
    }
    if !value_imports.is_empty() || !handle_imports.is_empty() || !aliased.is_empty() {
        wit.push('\n');
    }
    append_declarations_group(apis, wit)
}

fn check_dependencies<'a>(
    owner: &'a str,
    graph: &'a BTreeMap<String, BTreeSet<String>>,
    stack: &mut Vec<&'a str>,
    done: &mut BTreeSet<&'a str>,
) -> Result<(), String> {
    if let Some(start) = stack.iter().position(|node| *node == owner) {
        return Err(format!(
            "interface dependency cycle: {} -> {owner}",
            stack[start..].join(" -> ")
        ));
    }
    if done.insert(owner)
        && let Some(deps) = graph.get(owner)
    {
        stack.push(owner);
        for dep in deps {
            check_dependencies(dep, graph, stack, done)?;
        }
        stack.pop();
    }
    Ok(())
}

const GENERATED_IMPORTS_START: &str = "    // Generated resource imports\n";
const GENERATED_IMPORTS_END: &str = "    // End generated resource imports\n";
const GENERATED_TYPES_START: &str = "    // Generated resource types\n";
const GENERATED_TYPES_END: &str = "    // End generated resource types\n";
const GENERATED_METHODS_MARKER: &str = "        // Generated resource methods\n";

fn strip_marked_block(source: &str, start: &str, end: &str) -> Result<(String, bool), String> {
    let Some((before, rest)) = source.split_once(start) else {
        return Ok((source.to_owned(), false));
    };
    let (_, after) = rest
        .split_once(end)
        .ok_or_else(|| format!("unterminated {}", start.trim()))?;
    let before = before.strip_suffix('\n').unwrap_or(before);
    let mut out = String::with_capacity(before.len() + after.len() + 1);
    out.push_str(before);
    if !before.is_empty() && !before.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(after);
    Ok((out, true))
}

fn strip_generated_methods(source: &str) -> Result<(String, bool), String> {
    let mut current = source.to_owned();
    let mut stripped = false;
    while let Some(pos) = current.find(GENERATED_METHODS_MARKER) {
        let before = current[..pos].strip_suffix('\n').unwrap_or(&current[..pos]);
        let header_start = before.rfind('\n').map_or(0, |idx| idx + 1);
        let header = before[header_start..].trim();
        let name = header
            .strip_prefix("resource ")
            .and_then(|s| s.strip_suffix(" {"))
            .ok_or_else(|| {
                format!("unexpected resource header before generated methods: {header}")
            })?;
        let after_marker = pos + GENERATED_METHODS_MARKER.len();
        let end_rel = current[after_marker..]
            .find("\n    }")
            .ok_or_else(|| format!("unterminated generated resource methods on {name}"))?;
        let block_end = after_marker + end_rel + "\n    }".len();
        let replacement = format!("    resource {name};");
        current.replace_range(header_start..block_end, &replacement);
        stripped = true;
    }
    Ok((current, stripped))
}

fn strip_projected_blocks(source: &str) -> Result<(String, bool), String> {
    let (s, a) = strip_marked_block(source, GENERATED_IMPORTS_START, GENERATED_IMPORTS_END)?;
    let (s, b) = strip_marked_block(&s, GENERATED_TYPES_START, GENERATED_TYPES_END)?;
    let (s, c) = strip_generated_methods(&s)?;
    Ok((s, a || b || c))
}

fn insert_imports_block(source: &str, block: &str) -> Result<String, String> {
    let mut offset = 0usize;
    let mut iface_end = None;
    let mut last_use_end = None;
    let mut in_use = false;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim();
        offset += line.len();
        if iface_end.is_none() {
            if trimmed.starts_with("interface ") && trimmed.ends_with('{') {
                iface_end = Some(offset);
            }
            continue;
        }
        if in_use {
            if trimmed.ends_with(';') {
                last_use_end = Some(offset);
                in_use = false;
            }
        } else if trimmed.starts_with("use ") {
            if trimmed.ends_with(';') {
                last_use_end = Some(offset);
            } else {
                in_use = true;
            }
        } else if !trimmed.is_empty() && !trimmed.starts_with("//") {
            break;
        }
    }
    let insert_at = last_use_end
        .or(iface_end)
        .ok_or("expected multi-line interface declaration for generated imports")?;
    let mut out = String::with_capacity(source.len() + block.len() + 1);
    out.push_str(&source[..insert_at]);
    out.push_str(block);
    if last_use_end.is_none() && !source[insert_at..].starts_with('\n') {
        out.push('\n');
    }
    out.push_str(&source[insert_at..]);
    Ok(out)
}

fn insert_types_block(source: &str, block: &str) -> Result<String, String> {
    if let Some((before, after)) = source.split_once(crate::MARKER) {
        let mut out = String::with_capacity(source.len() + block.len() + 2);
        out.push_str(before);
        if !before.ends_with("\n\n") {
            out.push('\n');
        }
        out.push_str(block);
        out.push('\n');
        out.push_str(crate::MARKER);
        out.push_str(after);
        return Ok(out);
    }
    let close = source
        .rfind("\n}")
        .ok_or("expected closing brace for generated resource types")?;
    let mut out = String::with_capacity(source.len() + block.len() + 2);
    out.push_str(&source[..close]);
    out.push_str("\n\n");
    out.push_str(block.trim_end_matches('\n'));
    out.push_str(&source[close..]);
    Ok(out)
}

fn parse_unmodified_interfaces(
    base: &BTreeMap<PathBuf, String>,
    owned_types: &BTreeMap<String, Vec<(&Interface, &Definition)>>,
) -> Result<wit_parser::Resolve, String> {
    let mut sources = wit_parser::SourceMap::new();
    let has_package = base.values().any(|src| {
        src.lines()
            .any(|line| line.trim_start().starts_with("package "))
    });
    if !has_package {
        sources.push(Path::new("_package.wit"), "package fixture:check;\n");
    }
    for (path, contents) in base {
        let owner = path
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if let Some(defs) = owned_types.get(owner) {
            // Keep zero-dependency placeholder declarations so re-exporting interfaces
            // (such as entity.wit) still resolve while real dependencies come from Rust IR.
            let mut placeholders = String::new();
            for (_, def) in defs {
                let name = wire_name(&def.name);
                writeln!(placeholders, "    type {name} = u8;").unwrap();
            }
            let patched = insert_types_block(contents, &placeholders)?;
            sources.push(path, &patched);
        } else {
            sources.push(path, contents.as_str());
        }
    }
    let group = sources.parse().map_err(|(_, e)| e.to_string())?;
    let mut resolve = wit_parser::Resolve::default();
    resolve.push_group(group).map_err(|e| e.to_string())?;
    Ok(resolve)
}

/// A retained resource owns its methods even when several Rust modules implement them.
pub(crate) fn resource_methods(
    modules: &[Interface],
    inputs: &BTreeMap<PathBuf, String>,
    files: &mut BTreeMap<PathBuf, String>,
) -> Result<(), String> {
    let mut methods = BTreeMap::<(&str, &str), Vec<(&Interface, &Operation)>>::new();
    for api in modules {
        for op in &api.operations {
            if let Some((owner, resource)) = &op.resource_method {
                methods
                    .entry((owner.as_str(), resource.as_str()))
                    .or_default()
                    .push((api, op));
            }
        }
    }
    let mut owned_types = BTreeMap::<String, Vec<(&Interface, &Definition)>>::new();
    for api in modules {
        for (owner, def) in &api.owned_types {
            owned_types
                .entry(owner.clone())
                .or_default()
                .push((api, def));
        }
    }

    let mut base = BTreeMap::<PathBuf, String>::new();
    let mut had_generated = BTreeSet::<PathBuf>::new();
    for (path, source) in inputs
        .iter()
        .filter(|(p, _)| !files.contains_key(*p))
        .chain(files.iter())
    {
        if path == std::path::Path::new("plugin.wit") {
            continue;
        }
        let (stripped, changed) = strip_projected_blocks(source)?;
        if changed {
            had_generated.insert(path.clone());
        }
        base.insert(path.clone(), stripped);
    }

    if methods.is_empty() && owned_types.is_empty() && had_generated.is_empty() {
        return Ok(());
    }

    let resolve = parse_unmodified_interfaces(&base, &owned_types)?;
    let mut graph = BTreeMap::<String, BTreeSet<String>>::new();
    let mut existing_imports = BTreeMap::<String, BTreeMap<(String, String), String>>::new();
    let mut existing_names = BTreeMap::<String, BTreeMap<String, Option<String>>>::new();
    let mut handwritten_methods = BTreeMap::<(String, String), BTreeSet<String>>::new();
    let mut known_resources = BTreeSet::<(String, String)>::new();

    for (iface_id, iface) in resolve.interfaces.iter() {
        let Some(iface_name) = iface.name.as_deref() else {
            continue;
        };
        let deps = graph.entry(iface_name.to_owned()).or_default();
        let imports = existing_imports.entry(iface_name.to_owned()).or_default();
        let names = existing_names.entry(iface_name.to_owned()).or_default();
        for (local_name, &ty_id) in &iface.types {
            let def = &resolve.types[ty_id];
            if matches!(def.kind, wit_parser::TypeDefKind::Resource) {
                known_resources.insert((iface_name.to_owned(), local_name.clone()));
            }
            if let wit_parser::TypeDefKind::Type(wit_parser::Type::Id(target)) = def.kind {
                let target_def = &resolve.types[target];
                if let wit_parser::TypeOwner::Interface(dep_id) = target_def.owner
                    && dep_id != iface_id
                    && let Some(dep_name) = resolve.interfaces[dep_id].name.as_deref()
                {
                    deps.insert(dep_name.to_owned());
                    if let Some(orig_name) = target_def.name.as_deref() {
                        imports.insert(
                            (dep_name.to_owned(), orig_name.to_owned()),
                            local_name.clone(),
                        );
                    }
                    names.insert(local_name.clone(), Some(dep_name.to_owned()));
                    continue;
                }
            }
            names.insert(local_name.clone(), None);
        }
        for func in iface.functions.values() {
            if let Some(res_id) = func.kind.resource()
                && let Some(res_name) = resolve.types[res_id].name.as_deref()
            {
                handwritten_methods
                    .entry((iface_name.to_owned(), res_name.to_owned()))
                    .or_default()
                    .insert(func.item_name().to_owned());
            }
        }
    }

    // Validate duplicate resource method names across modules and handwritten conflicts.
    for (&(owner, resource), ops) in &methods {
        if !known_resources.contains(&(owner.to_owned(), resource.to_owned())) {
            return Err(format!("missing owner {owner}.{resource}"));
        }
        if let Some(existing) = handwritten_methods.get(&(owner.to_owned(), resource.to_owned()))
            && !existing.is_empty()
        {
            return Err(format!(
                "{owner}.{resource}: cannot attach generated resource methods to a resource with handwritten methods"
            ));
        }
        let mut seen = BTreeMap::<&str, &str>::new();
        for (_, op) in ops {
            if let Some(prev) = seen.insert(op.name.as_str(), op.path.as_str()) {
                return Err(format!(
                    "{owner}.{resource}.{}: duplicate resource method declared by {prev} and {}",
                    op.name, op.path
                ));
            }
        }
    }

    // Validate projected owned types don't collide with each other.
    for (owner, defs) in &owned_types {
        let mut seen = BTreeMap::<String, String>::new();
        for (api, def) in defs {
            let kebab = def.name.to_kebab_case();
            let path = def
                .rust
                .clone()
                .unwrap_or_else(|| format!("{}::{}", api.module, def.name));
            if let Some(prev) = seen.insert(kebab.clone(), path.clone()) {
                return Err(format!(
                    "{owner}.{kebab}: duplicate projected type declared by {prev} and {path}"
                ));
            }
        }
    }

    // Collect required imports and dependency edges for every projected type and method.
    let mut new_imports = BTreeMap::<String, BTreeMap<String, BTreeSet<String>>>::new();
    let mut new_names = BTreeMap::<String, BTreeMap<String, String>>::new();
    let mut record_req = |owner: &str, dep: &str, ty: &str| -> Result<(), String> {
        if dep == owner {
            return Ok(());
        }
        graph
            .entry(owner.to_owned())
            .or_default()
            .insert(dep.to_owned());
        if existing_imports
            .get(owner)
            .is_some_and(|m| m.contains_key(&(dep.to_owned(), ty.to_owned())))
        {
            return Ok(());
        }
        if let Some(existing) = existing_names.get(owner).and_then(|m| m.get(ty)) {
            match existing {
                Some(other) if other == dep => return Ok(()),
                Some(other) => {
                    return Err(format!(
                        "{owner}: conflicting import {ty} from {other} and {dep} (add an explicit alias in {owner}.wit)"
                    ));
                }
                None => {
                    return Err(format!(
                        "{owner}: imported type {dep}.{ty} conflicts with local type {ty} (add an explicit alias in {owner}.wit)"
                    ));
                }
            }
        }
        let owner_new = new_names.entry(owner.to_owned()).or_default();
        if let Some(other) = owner_new.get(ty)
            && other != dep
        {
            return Err(format!(
                "{owner}: conflicting import {ty} from {other} and {dep} (add an explicit alias in {owner}.wit)"
            ));
        }
        owner_new.insert(ty.to_owned(), dep.to_owned());
        new_imports
            .entry(owner.to_owned())
            .or_default()
            .entry(dep.to_owned())
            .or_default()
            .insert(ty.to_owned());
        Ok(())
    };

    for (owner, defs) in &owned_types {
        for (api, def) in defs {
            let mut req = BTreeSet::new();
            for field in &def.fields {
                field.ty.wire_imports(&api.name, &mut req);
            }
            for (dep, ty) in req {
                record_req(owner, &dep, &ty)?;
            }
        }
    }
    for (&(owner, _), ops) in &methods {
        for &(api, op) in ops {
            let mut req = BTreeSet::new();
            for ty in op
                .params
                .iter()
                .filter_map(|p| match p {
                    Parameter::Guest(_, ty) => Some(ty),
                    Parameter::Context { .. } => None,
                })
                .skip(1)
                .chain([&op.result])
            {
                ty.wire_imports(&api.name, &mut req);
            }
            for (dep, ty) in req {
                record_req(owner, &dep, &ty)?;
            }
        }
    }

    let mut done = BTreeSet::new();
    for owner in graph.keys() {
        check_dependencies(owner, &graph, &mut Vec::new(), &mut done)?;
    }

    let mut touched_owners = BTreeSet::<String>::new();
    for &(owner, _) in methods.keys() {
        touched_owners.insert(owner.to_owned());
    }
    for owner in owned_types.keys() {
        touched_owners.insert(owner.clone());
    }
    for path in &had_generated {
        if let Some(owner) = path.file_stem().and_then(|s| s.to_str()) {
            touched_owners.insert(owner.to_owned());
        }
    }

    for owner in touched_owners {
        let path = PathBuf::from(format!("{owner}.wit"));
        let mut rendered = base
            .get(&path)
            .ok_or_else(|| format!("missing owner {owner}.wit"))?
            .clone();
        let aliases = existing_imports.get(&owner).cloned().unwrap_or_default();

        if let Some(imports) = new_imports.get(&owner) {
            let mut block = String::from(GENERATED_IMPORTS_START);
            for (dep, tys) in imports {
                let items = tys
                    .iter()
                    .map(|ty| wire_name(ty))
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(block, "    use {}.{{{items}}};", wire_name(dep)).unwrap();
            }
            block.push_str(GENERATED_IMPORTS_END);
            rendered = insert_imports_block(&rendered, &block)?;
        }

        if let Some(defs) = owned_types.get(&owner) {
            let mut block = String::from(GENERATED_TYPES_START);
            for (index, (api, def)) in defs.iter().enumerate() {
                if index != 0 {
                    block.push('\n');
                }
                declaration_in(&mut block, def, None, &api.name, &aliases);
            }
            block.push_str(GENERATED_TYPES_END);
            rendered = insert_types_block(&rendered, &block)?;
        }

        for (&(op_owner, resource), ops) in &methods {
            if op_owner != owner {
                continue;
            }
            let name = wire_name(resource);
            let semicolon = format!("    resource {name};");
            let braces = format!("    resource {name} {{}}");
            let mut block = format!("    resource {name} {{\n{GENERATED_METHODS_MARKER}");
            for (api, op) in ops {
                signature_in(&mut block, op, &api.name, &aliases);
            }
            block.push_str("    }");
            let semi_count = rendered.matches(&semicolon).count();
            let brace_count = rendered.matches(&braces).count();
            if semi_count + brace_count != 1 {
                return Err(format!(
                    "{owner}.{resource}: expected one retained opaque resource"
                ));
            }
            let target = if semi_count == 1 { semicolon } else { braces };
            rendered = rendered.replacen(&target, &block, 1);
        }

        files.insert(path, rendered);
    }

    Ok(())
}

pub(crate) fn append_declarations_group(apis: &[&Interface], mut wit: String) -> String {
    let aliases = apis
        .iter()
        .flat_map(|api| &api.import_aliases)
        .map(|(owner, name, alias)| ((owner.clone(), name.clone()), alias.clone()))
        .collect();
    let has_aliases = apis.iter().any(|api| !api.aliases.is_empty());
    for api in apis {
        for alias in &api.aliases {
            crate::write_docs(&mut wit, "    ", alias.docs.as_deref());
            write_gate(&mut wit, "    ", &alias.gate);
            writeln!(
                wit,
                "    type {} = {};",
                wire_name(&alias.name),
                alias.ty.wire()
            )
            .unwrap();
        }
    }
    if has_aliases {
        wit.push('\n');
    }
    for api in apis {
        for def in &api.types {
            declaration_in(&mut wit, def, None, &api.name, &aliases);
            wit.push('\n');
        }
    }
    for api in apis {
        for name in api.resources.values() {
            writeln!(wit, "    resource {} {{", wire_name(name)).unwrap();
            for op in api
                .operations
                .iter()
                .filter(|o| o.resource.as_ref() == Some(name))
            {
                signature_in(&mut wit, op, &api.name, &aliases);
            }
            wit.push_str("    }\n\n");
        }
    }
    for api in apis {
        for op in api
            .operations
            .iter()
            .filter(|o| o.kind == Kind::Function && o.resource_method.is_none())
        {
            signature_in(&mut wit, op, &api.name, &aliases);
            wit.push('\n');
        }
    }
    if wit.ends_with("\n\n") {
        wit.pop();
    }
    wit.push_str("}\n");
    wit
}

// Guest-to-host transfer of every handle in `expr`. All handles are taken before any error
// propagates, so a failed transfer leaves nothing behind in the guest's table.
fn take_value(ty: &Value, expr: TokenStream, depth: usize) -> TokenStream {
    let item = format_ident!("item_{depth}");
    match ty {
        Value::OwnedField { .. } => quote!(state.take(#expr)),
        Value::OwnedRecord(_) => quote!(#expr.into_host(state)),
        Value::Option(inner) => {
            let take = take_value(inner, quote!(#item), depth + 1);
            quote!(#expr.map(|#item| #take).transpose())
        }
        Value::List(inner) => {
            let take = take_value(inner, quote!(#item), depth + 1);
            quote!(#expr.into_iter().map(|#item| #take).collect::<Vec<_>>().into_iter().collect::<wasmtime::Result<Vec<_>>>())
        }
        Value::Tuple(items) => {
            let names = (0..items.len())
                .map(|index| format_ident!("item_{depth}_{index}"))
                .collect::<Vec<_>>();
            let takes = items.iter().zip(&names).filter_map(|(ty, name)| {
                let value = if ty.holds_handles() {
                    take_value(ty, quote!(#name), depth + 1)
                } else {
                    ty.transformed(quote!(#name))?
                };
                Some(quote!(let #name = #value;))
            });
            let values = items.iter().zip(&names).map(|(ty, name)| {
                if ty.holds_handles() {
                    quote!(#name?)
                } else {
                    quote!(#name)
                }
            });
            quote!({ let (#(#names),*) = #expr; #(#takes)* Ok::<_, wasmtime::Error>((#(#values),*)) })
        }
        Value::Result(ok, err) => {
            let arm = |ty: &Value, wrap: TokenStream| {
                if ty.holds_handles() {
                    let take = take_value(ty, quote!(#item), depth + 1);
                    quote!(#take.map(#wrap))
                } else {
                    let value = ty.convert(quote!(#item));
                    quote!(Ok::<_, wasmtime::Error>(#wrap(#value)))
                }
            };
            let ok = arm(ok, quote!(Ok));
            let err = arm(err, quote!(Err));
            quote!(match #expr { Ok(#item) => #ok, Err(#item) => #err })
        }
        other => {
            let value = other.convert(expr);
            quote!(Ok::<_, wasmtime::Error>(#value))
        }
    }
}

// Host-to-guest transfer of every handle in `value`. On failure, handles this call already
// added are discarded before the error propagates.
fn add_value(ty: &Value, expr: TokenStream, module: &syn::Ident, depth: usize) -> TokenStream {
    let item = format_ident!("item_{depth}");
    let label = syn::Lifetime::new(
        &format!("'transfer_{depth}"),
        proc_macro2::Span::call_site(),
    );
    match ty {
        Value::OwnedField { .. } => quote!(state.add(#expr)),
        Value::OwnedRecord(_) => {
            let guest = ty.rust(module);
            quote!(#guest::from_host(state, #expr))
        }
        Value::Option(inner) => {
            let add = add_value(inner, quote!(#item), module, depth + 1);
            quote!(#expr.map(|#item| #add).transpose())
        }
        Value::List(inner) => {
            let add = add_value(inner, quote!(#item), module, depth + 1);
            let discard_all = discard_value(ty, quote!(items), depth);
            quote!(#label: {
                let mut items = Vec::new();
                for #item in #expr {
                    let #item = #add;
                    match #item {
                        Ok(#item) => items.push(#item),
                        Err(error) => {
                            #discard_all
                            break #label Err(error);
                        }
                    }
                }
                Ok::<_, wasmtime::Error>(items)
            })
        }
        Value::Tuple(items) => {
            let names = (0..items.len())
                .map(|index| format_ident!("item_{depth}_{index}"))
                .collect::<Vec<_>>();
            let mut body = TokenStream::new();
            let mut cleanup = TokenStream::new();
            for (ty, name) in items.iter().zip(&names) {
                if !ty.holds_handles() {
                    if let Some(value) = ty.transformed(quote!(#name)) {
                        body.extend(quote!(let #name = #value;));
                    }
                    continue;
                }
                let add = add_value(ty, quote!(#name), module, depth + 1);
                body.extend(quote! {
                    let #name = #add;
                    let #name = match #name {
                        Ok(value) => value,
                        Err(error) => { #cleanup break #label Err(error); }
                    };
                });
                cleanup.extend(discard_value(ty, quote!(#name), depth + 1));
            }
            quote!(#label: { let (#(#names),*) = #expr; #body Ok::<_, wasmtime::Error>((#(#names),*)) })
        }
        Value::Result(ok, err) => {
            let arm = |ty: &Value, wrap: TokenStream| {
                if ty.holds_handles() {
                    let add = add_value(ty, quote!(#item), module, depth + 1);
                    quote!(#add.map(#wrap))
                } else {
                    let value = ty.convert(quote!(#item));
                    quote!(Ok::<_, wasmtime::Error>(#wrap(#value)))
                }
            };
            let ok = arm(ok, quote!(Ok));
            let err = arm(err, quote!(Err));
            quote!(match #expr { Ok(#item) => #ok, Err(#item) => #err })
        }
        other => {
            let value = other.convert(expr);
            quote!(Ok::<_, wasmtime::Error>(#value))
        }
    }
}

fn discard_value(ty: &Value, expr: TokenStream, depth: usize) -> TokenStream {
    if !ty.holds_handles() {
        return quote!(let _ = #expr;);
    }
    let item = format_ident!("item_{depth}");
    match ty {
        Value::OwnedField { .. } => quote!(state.discard(#expr);),
        Value::OwnedRecord(_) => quote!(#expr.discard(state);),
        Value::Option(inner) => {
            let discard = discard_value(inner, quote!(#item), depth + 1);
            quote!(if let Some(#item) = #expr { #discard })
        }
        Value::List(inner) => match inner.as_ref() {
            Value::Option(element) => {
                let discard = discard_value(element, quote!(#item), depth + 1);
                quote!(for #item in #expr.into_iter().flatten() { #discard })
            }
            _ => {
                let discard = discard_value(inner, quote!(#item), depth + 1);
                quote!(for #item in #expr { #discard })
            }
        },
        Value::Tuple(items) => {
            let names = (0..items.len())
                .map(|index| format_ident!("item_{depth}_{index}"))
                .collect::<Vec<_>>();
            let discards = items
                .iter()
                .zip(&names)
                .map(|(ty, name)| discard_value(ty, quote!(#name), depth + 1));
            quote!({ let (#(#names),*) = #expr; #(#discards)* })
        }
        Value::Result(ok, err) => {
            let ok = discard_value(ok, quote!(#item), depth + 1);
            let err = discard_value(err, quote!(#item), depth + 1);
            quote!(match #expr { Ok(#item) => { #ok } Err(#item) => { #err } })
        }
        _ => quote!(let _ = #expr;),
    }
}

fn owned_conversions(
    def: &Definition,
    host: &TokenStream,
    guest: &TokenStream,
    module: &syn::Ident,
) -> TokenStream {
    let (into_host, from_host, discard) = if def.variant {
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let mut discards = Vec::new();
        for field in &def.fields {
            let id = field.rust_ident();
            let case = format_ident!(
                "{}",
                field.name.trim_start_matches("r#").to_upper_camel_case()
            );
            if field.ty == Value::Unit {
                inputs.push(quote!(Self::#case => #host::#id));
                outputs.push(quote!(#host::#id => Self::#case));
                discards.push(quote!(Self::#case => {}));
                continue;
            }
            let take = take_value(&field.ty, quote!(item), 0);
            let add = add_value(&field.ty, quote!(item), module, 0);
            let drop = discard_value(&field.ty, quote!(item), 0);
            inputs.push(quote!(Self::#case(item) => #host::#id(#take?)));
            outputs.push(quote!(#host::#id(item) => Self::#case(#add?)));
            discards.push(quote!(Self::#case(item) => { #drop }));
        }
        (
            quote!(Ok(match self {#(#inputs),*})),
            quote!(Ok(match value {#(#outputs),*})),
            quote!(match self {#(#discards),*}),
        )
    } else {
        let mut lift = TokenStream::new();
        let mut lower = TokenStream::new();
        let mut drop = TokenStream::new();
        let mut cleanup = TokenStream::new();
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        for field in &def.fields {
            let id = field.rust_ident();
            let wire = wire_field(&field.name);
            if !field.ty.holds_handles() {
                let take = field.ty.convert(quote!(self.#wire));
                let add = field.ty.convert(quote!(value.#id));
                inputs.push(quote!(#id:#take));
                outputs.push(quote!(#wire:#add));
                continue;
            }
            let local = format_ident!("field_{}", field.name.trim_start_matches("r#"));
            let take = take_value(&field.ty, quote!(self.#wire), 0);
            let add = add_value(&field.ty, quote!(value.#id), module, 0);
            lift.extend(quote!(let #local = #take;));
            lower.extend(quote! {
                let #local = #add;
                let #local = match #local {
                    Ok(value) => value,
                    Err(error) => { #cleanup return Err(error); }
                };
            });
            cleanup.extend(discard_value(&field.ty, quote!(#local), 0));
            drop.extend(discard_value(&field.ty, quote!(self.#wire), 0));
            inputs.push(quote!(#id: #local?));
            outputs.push(quote!(#wire: #local));
        }
        (
            quote!(#lift Ok(#host {#(#inputs),*})),
            quote!(#lower Ok(Self {#(#outputs),*})),
            drop,
        )
    };
    quote! {
        #[allow(dead_code)]
        impl #guest {
            fn into_host(self,state:&mut PluginHostState)->wasmtime::Result<#host>{ #into_host }
            fn from_host(state:&mut PluginHostState,value:#host)->wasmtime::Result<Self>{ #from_host }
            fn discard(self,state:&mut PluginHostState){ #discard }
        }
    }
}

fn conversions(def: &Definition, host: &TokenStream, module: &syn::Ident) -> TokenStream {
    let wire = format_ident!("{}", def.name.to_upper_camel_case());
    let guest = quote!(crate::pumpkin::plugin::#module::#wire);
    if def.fields.iter().any(|f| f.ty.holds_handles()) {
        return owned_conversions(def, host, &guest, module);
    }
    if def.flags {
        let rust = def.fields.iter().map(Field::rust_ident).collect::<Vec<_>>();
        let bits = def
            .fields
            .iter()
            .map(|field| {
                format_ident!(
                    "{}",
                    field.name.trim_start_matches("r#").to_shouty_snake_case()
                )
            })
            .collect::<Vec<_>>();
        return quote! {
            impl From<#host> for #guest {
                fn from(value:#host)->Self {
                    [#((value.#rust, Self::#bits)),*]
                        .into_iter()
                        .filter(|(set, _)| *set)
                        .fold(Self::empty(), |flags, (_, bit)| flags | bit)
                }
            }
            impl From<#guest> for #host {
                fn from(value:#guest)->Self {
                    Self {#(#rust: value.contains(#guest::#bits)),*}
                }
            }
        };
    }
    let mut output = TokenStream::new();
    for (from, to, to_guest) in [(host, &guest, true), (&guest, host, false)] {
        let body = if def.variant {
            let arms = def.fields.iter().map(|field| {
                let Field { name: case, ty, .. } = field;
                let rust_case = field.rust_ident();
                let wire_case = format_ident!("{}", case.to_upper_camel_case());
                let (source_case, target_case) = if to_guest {
                    (rust_case, wire_case)
                } else {
                    (wire_case, rust_case)
                };
                if *ty == Value::Unit {
                    quote!(#from::#source_case => Self::#target_case)
                } else {
                    let value = ty.convert(quote!(item));
                    quote!(#from::#source_case(item) => Self::#target_case(#value))
                }
            });
            let aliases = def
                .enum_aliases
                .iter()
                .filter(|_| to_guest)
                .map(|(rust, wire)| {
                    let rust = format_ident!("{rust}");
                    let wire = format_ident!("{}", wire.to_upper_camel_case());
                    quote!(#from::#rust => Self::#wire,)
                });
            quote!(match value {#(#aliases)* #(#arms),*})
        } else {
            let fields = def.fields.iter().map(|field| {
                let Field { name, ty, .. } = field;
                let rust = field.rust_ident();
                let wire = wire_field(name);
                let (source, target) = if to_guest { (rust, wire) } else { (wire, rust) };
                let value = ty.convert(quote!(value.#source));
                quote!(#target: #value)
            });
            quote!(Self {#(#fields),*})
        };
        output.extend(quote! {
            impl From<#from> for #to {
                fn from(value:#from)->Self { #body }
            }
        });
    }
    output
}

fn with_state(execution: Execution, body: TokenStream) -> TokenStream {
    if execution == Execution::Sync {
        quote!({ let state = &mut *self; #body })
    } else {
        quote!(accessor.with(|mut host| { let state = host.get(); #body }))
    }
}

pub(crate) fn operation<'a>(
    modules: &'a [Interface],
    path: &str,
) -> Result<(&'a Interface, &'a Operation), String> {
    let (_, target) = path.split_once('/').ok_or("missing operation owner")?;
    let (module, item) = target.split_once('/').ok_or("missing operation name")?;
    let is_static = item.starts_with("[static]");
    let (owner, name) = match item
        .strip_prefix("[method]")
        .or_else(|| item.strip_prefix("[static]"))
    {
        Some(method) => {
            let (owner, name) = method.split_once('.').ok_or("missing resource method")?;
            (Some(owner), name)
        }
        None => (None, item),
    };
    if !is_static && let Some(owner) = owner {
        for api in modules {
            if let Some(op) = api.operations.iter().find(|op| {
                op.name == name
                    && op
                        .resource_method
                        .as_ref()
                        .is_some_and(|(m, r)| m == module && r == owner)
            }) {
                return Ok((api, op));
            }
        }
    }
    let mut found_module = false;
    for api in modules.iter().filter(|api| api.name == module) {
        found_module = true;
        if let Some(op) = api.operations.iter().find(|op| {
            op.name == name
                && op.resource.as_deref() == owner
                && (if is_static {
                    op.kind == Kind::Static
                } else {
                    matches!(op.kind, Kind::Function | Kind::Method { .. })
                })
        }) {
            return Ok((api, op));
        }
    }
    if !found_module {
        return Err(format!("{path}: missing Rust interface"));
    }
    Err(format!("{path}: missing Rust operation"))
}

/// Project the backing value directly. A temporary table entry would survive a
/// cancelled future and would also make a read fail when the table is full.
fn projection(
    modules: &[Interface],
    path: &str,
    execution: Execution,
    id: &syn::Ident,
) -> Result<(TokenStream, TokenStream), String> {
    let (api, op) = operation(modules, path)?;
    let [Parameter::Guest(_, input @ Value::BorrowedField { .. })] = op.params.as_slice() else {
        return Err(format!("{path}: projection requires one borrowed resource"));
    };
    if op.kind != Kind::Function
        || op.execution != Execution::Sync
        || op.host_result
        || !matches!(op.result, Value::OwnedField { .. })
    {
        return Err(format!(
            "{path}: expected an infallible synchronous projection returning one owned resource"
        ));
    }
    let input = input.rust(&format_ident!("{}", api.name.to_snake_case()));
    let project = syn::parse_str::<syn::Path>(&op.path).map_err(|e| e.to_string())?;
    let value = if execution == Execution::Sync {
        quote!(#project(Self::get(self, &#id)?))
    } else {
        quote!(accessor.with(|mut store| store.get().get(&#id).map(#project))?)
    };
    Ok((input, value))
}

pub(crate) fn resource_adapter(
    modules: &[Interface],
    route: &Route,
    name: &syn::Ident,
) -> Result<TokenStream, String> {
    let (api, op) = operation(modules, &route.target)?;
    let wit_module = op
        .resource_method
        .as_ref()
        .map_or(api.name.as_str(), |(owner, _)| owner.as_str());
    let wit_ident = format_ident!("{}", wit_module.to_snake_case());
    let source_module = format_ident!("{}", api.name.to_snake_case());
    let mapped = op
        .resource
        .as_ref()
        .map(|resource| resource_wrapper(&api.mapped_resources, resource))
        .transpose()?
        .flatten();
    let body = method(
        op,
        &source_module,
        mapped.as_ref(),
        &api.mapped_resources,
        modules,
        Some((route, name)),
    )?;
    Ok(quote! {
        const _: () = {
            #[allow(unused_imports, reason = "Imports depend on execution strategy and handle ownership")]
            use crate::{Accessor, AccessorExt, HasSelf, PluginHostState, Resource, in_active_context, run_blocking, pumpkin::plugin::#wit_ident};
            #[allow(clippy::needless_pass_by_value, clippy::too_many_arguments, clippy::needless_pass_by_ref_mut, reason = "Historical import signature uses mutable host state")]
            impl PluginHostState { #body }
        };
    })
}

// An interface can itself expose `get` or `add`. Qualify state access so Rust
// cannot resolve a table operation to the generated host trait method.
fn resource_wrapper(
    mapped_resources: &BTreeMap<String, String>,
    name: &str,
) -> Result<Option<syn::Path>, String> {
    mapped_resources
        .get(name)
        .map(|path| syn::parse_str(path))
        .transpose()
        .map_err(|e| e.to_string())
}

fn owner_access(op: &Operation, module: &syn::Ident) -> (TokenStream, bool) {
    let resource = op.resource.as_deref().unwrap_or_default();
    let method = op.name.as_str();
    let identity = (module == "block_entity" && method == "get-block-entity")
        || (resource == "command-sender" && method == "get-command-sender-type");
    if identity {
        return (quote!(#[owner_identity]), true);
    }
    if matches!(
        (resource, method),
        (
            "player",
            "as-entity"
                | "get-id"
                | "get-name"
                | "get-ip"
                | "get-port"
                | "perform-command"
                | "chat"
        ) | ("entity", "is-valid" | "is-dead")
            | ("living-entity" | "mob", "as-entity")
            | ("block-entity", "get-position")
            | ("chunk", "is-loaded")
            | ("command-sender", "as-player")
    ) || (module == "display" && method == "get-entity")
        || (module == "scheduler"
            && matches!(
                method,
                "run-region-task" | "run-area-task" | "run-entity-task"
            ))
    {
        return (quote!(#[owner_unchecked]), true);
    }
    if resource != "world" {
        return (TokenStream::new(), false);
    }
    let block = quote!(pumpkin_util::math::position::BlockPos);
    let position = quote!(crate::world::position_block);
    let attr = match method {
        "get-chunk" => quote!(#[owner_chunk(receiver, arg_0, arg_1)]),
        "get-top-block-y" | "get-motion-blocking-height" => {
            quote!(#[owner_at(receiver, #block::new(arg_0, 0, arg_1))])
        }
        "get-heightmap-height" => quote!(#[owner_at(receiver, #block::new(arg_1, 0, arg_2))]),
        "get-entities-in-box" => {
            quote!(#[owner_area(receiver, #position(arg_0), #position(arg_1))])
        }
        "create-explosion" => {
            quote!(#[owner_area(receiver, crate::world::explosion_bounds(arg_0, arg_1).0, crate::world::explosion_bounds(arg_0, arg_1).1)])
        }
        "play-sound" | "play-custom-sound" | "play-sound-with-seed" | "spawn-particle-raw" => {
            quote!(#[owner_at(receiver, #position(arg_2))])
        }
        "spawn-particle" | "spawn-entity" | "spawn-entity-with-uuid" => {
            quote!(#[owner_at(receiver, #position(arg_1))])
        }
        "strike-lightning"
        | "drop-item"
        | "drop-item-naturally"
        | "spawn-experience-orb"
        | "spawn-item-with-uuid"
        | "spawn-experience-orb-with-uuid" => quote!(#[owner_at(receiver, #position(arg_0))]),
        "set-block"
        | "set-block-by-id"
        | "set-block-by-name"
        | "set-block-state"
        | "break-block"
        | "break-block-as"
        | "break-block-naturally" => {
            quote!(#[owner_block_update(receiver, #block::new(arg_0.x, arg_0.y, arg_0.z))])
        }
        "get-block-state-id"
        | "get-block-state"
        | "get-block"
        | "get-block-id"
        | "get-sky-light"
        | "set-sky-light"
        | "get-block-light"
        | "set-block-light"
        | "get-biome-raw-id"
        | "get-biome"
        | "set-biome"
        | "get-block-entity"
        | "get-block-entity-nbt"
        | "set-block-entity-nbt"
        | "remove-block-entity"
        | "get-block-drops"
        | "is-preferred-tool"
        | "drop-stack" => quote!(#[owner_at(receiver, #block::new(arg_0.x, arg_0.y, arg_0.z))]),
        _ => TokenStream::new(),
    };
    (attr, false)
}

fn method(
    op: &Operation,
    module: &syn::Ident,
    mapped: Option<&syn::Path>,
    mapped_resources: &BTreeMap<String, String>,
    modules: &[Interface],
    adapter: Option<(&Route, &syn::Ident)>,
) -> Result<TokenStream, String> {
    let (access, unchecked) = if adapter.is_none() {
        owner_access(op, module)
    } else {
        (TokenStream::new(), false)
    };
    let get = if unchecked {
        quote!(get_unchecked)
    } else {
        quote!(get)
    };
    let get_res = if unchecked {
        quote!(get_res_unchecked)
    } else {
        quote!(get_res)
    };
    let adaptation = |index| adapter.and_then(|(route, _)| route.resources.get(&index));
    let name = if let Some((_, name)) = adapter {
        name.clone()
    } else if op.kind == Kind::Constructor {
        format_ident!("new")
    } else {
        wire_field(&op.name)
    };
    let path = syn::parse_str::<syn::Path>(&op.path).map_err(|e| e.to_string())?;
    let mut params = Vec::new();
    let mut args = Vec::new();
    let mut transfers = TokenStream::new();
    let mut checked = TokenStream::new();
    let mut prepare = TokenStream::new();
    let mut borrow = TokenStream::new();
    if let Kind::Method { mutable } = op.kind {
        let res = format_ident!("{}", op.resource.as_ref().unwrap().to_upper_camel_case());
        if let Some(ResourceInput::Take) = adaptation(0) {
            params.push(quote!(receiver: Resource<#module::#res>));
            let take = with_state(op.execution, quote!(state.take(receiver)));
            transfers.extend(quote!(let receiver = #take;));
            let value = if let Some(owner) = mapped {
                quote!(#owner(receiver?))
            } else {
                quote!(receiver?)
            };
            let mutability = mutable.then(|| quote!(mut));
            checked.extend(quote!(let #mutability receiver = #value;));
            args.push(quote!(&#mutability receiver));
        } else if let Some(ResourceInput::Project(project)) = adaptation(0) {
            if mutable {
                return Err("cannot project a mutable method receiver".into());
            }
            let (input, value) =
                projection(modules, project, op.execution, &format_ident!("receiver"))?;
            params.push(quote!(receiver:#input));
            let value = if let Some(owner) = mapped {
                quote!(#owner(#value))
            } else {
                value
            };
            borrow.extend(quote!(let receiver = #value;));
            args.push(quote!(&receiver));
        } else {
            params.push(quote!(receiver:Resource<#module::#res>));
            args.push(if mapped.is_some() && op.execution == Execution::Sync {
                if mutable {
                    quote!(Self::get_mut(self, &receiver)?.into())
                } else {
                    quote!(Self::#get(self, &receiver)?.into())
                }
            } else if let Some(owner) = mapped {
                // Clone the shared provider before the future can suspend.
                borrow.extend(quote! {
                    let receiver = accessor.#get_res(&receiver)?;
                    let receiver = #owner(receiver);
                });
                quote!(&receiver)
            } else if mutable {
                quote!(Self::get_mut(self, &receiver)?)
            } else {
                quote!(Self::#get(self, &receiver)?)
            });
        }
    }
    for (index, param) in op.params.iter().enumerate() {
        match param {
            Parameter::Context { snapshot: false } => args.push(quote!(&Self::api_context(self))),
            Parameter::Context { snapshot: true } => {
                let snapshot = if op.execution == Execution::Sync {
                    quote!(Self::api_snapshot(self))
                } else {
                    quote!(accessor.with(|mut host| host.get().api_snapshot()))
                };
                prepare.extend(quote!(let context=#snapshot;));
                args.push(quote!(&context.context()));
            }
            Parameter::Guest(_, ty) => {
                let id = format_ident!("arg_{index}");
                let rust = ty.rust(module);
                if let Some(input) = adaptation(params.len()) {
                    match input {
                        ResourceInput::Project(project)
                            if matches!(ty, Value::BorrowedField { .. }) =>
                        {
                            let (input, value) = projection(modules, project, op.execution, &id)?;
                            params.push(quote!(#id:#input));
                            borrow.extend(quote!(let #id = #value;));
                            args.push(quote!(&#id));
                        }
                        ResourceInput::Take => {
                            let (take, arg) = match ty {
                                Value::BorrowedField { .. } => {
                                    (quote!(state.take(#id)), quote!(&#id))
                                }
                                Value::Option(t) if matches!(**t, Value::BorrowedField { .. }) => (
                                    quote!(#id.map(|item| state.take(item)).transpose()),
                                    quote!(#id.as_ref()),
                                ),
                                _ => {
                                    return Err(format!(
                                        "{}: expected a borrowed resource or optional borrow",
                                        op.name
                                    ));
                                }
                            };
                            params.push(quote!(#id:#rust));
                            let take = with_state(op.execution, take);
                            // Consume every historical transfer before testing any result, even on failure.
                            transfers.extend(quote!(let #id = #take;));
                            checked.extend(quote!(let #id = #id?;));
                            args.push(arg);
                        }
                        _ => return Err(format!("{}: invalid resource projection", op.name)),
                    }
                    continue;
                }
                params.push(quote!(#id:#rust));
                args.push(match ty {
                    ty if ty.holds_handles() => {
                        let take = with_state(op.execution, take_value(ty, quote!(#id), 0));
                        transfers.extend(quote!(let #id = #take;));
                        checked.extend(quote!(let #id = #id?;));
                        quote!(#id)
                    }
                    Value::Resource {
                        name,
                        borrowed: false,
                    } => {
                        let take = with_state(op.execution, quote!(state.take(#id)));
                        transfers.extend(quote!(let #id = #take;));
                        checked.extend(match resource_wrapper(mapped_resources, name)? {
                            Some(owner) => quote!(let #id = #owner(#id?);),
                            None => quote!(let #id = #id?;),
                        });
                        quote!(#id)
                    }
                    Value::Resource {
                        name,
                        borrowed: true,
                    } if mapped_resources.contains_key(name) => {
                        let owner = resource_wrapper(mapped_resources, name)?;
                        let value = if op.execution == Execution::Sync {
                            quote!(Self::get(self, &#id)?.clone())
                        } else {
                            quote!(accessor.#get_res(&#id)?)
                        };
                        borrow.extend(quote!(let #id = #owner(#value);));
                        quote!(&#id)
                    }
                    Value::List(inner) if matches!(**inner, Value::Mapped { .. }) => {
                        // Convert every element before failing so each adapter consumes its handles.
                        prepare.extend(quote!(let #id = #id.into_iter().map(|item| item.into_host(self)).collect::<Vec<_>>().into_iter().collect::<wasmtime::Result<Vec<_>>>()?;));
                        quote!(#id)
                    }
                    Value::Mapped { .. } => {
                        prepare.extend(
                            quote!(let #id=accessor.with(|mut host|#id.into_host(host.get()))?;),
                        );
                        quote!(#id)
                    }
                    Value::Option(inner) if matches!(**inner, Value::BorrowedField { .. }) => {
                        if op.execution == Execution::Sync {
                            quote!(#id.as_ref().map(|handle| Self::get(self, handle)).transpose()?)
                        } else {
                            borrow.extend(quote!(let #id = #id.as_ref().map(|handle| accessor.#get_res(handle)).transpose()?;));
                            quote!(#id.as_ref())
                        }
                    }
                    Value::BorrowedField { .. } if op.execution != Execution::Sync => {
                        // Clone the backing value after owned transfers and before suspension.
                        borrow.extend(quote!(let #id=accessor.#get_res(&#id)?;));
                        quote!(&#id)
                    }
                    Value::BorrowedField { .. } | Value::Resource { borrowed: true, .. } => {
                        quote!(Self::get(self, &#id)?)
                    }
                    _ => ty.convert(quote!(#id)),
                });
            }
        }
    }
    if let Some((route, _)) = adapter
        && route.resources.keys().any(|i| *i >= params.len())
    {
        return Err(format!("{}: resource input out of bounds", route.source));
    }
    if op.resource.as_deref() == Some("server") && op.name == "execute-command" {
        transfers = quote! {
            if accessor.with(|mut host| host.get().regional()) {
                if let crate::pumpkin::plugin::server::CommandSender::Player(player) = arg_1 {
                    accessor.with(|mut host| host.get().drop(player))?;
                }
                return Ok(());
            }
            #transfers
        };
    }
    prepare.extend(checked);
    prepare.extend(borrow);
    let call = quote!(#path(#(#args),*));
    let (ty, result) = method_result(op, module, mapped_resources, call);
    Ok(if op.execution == Execution::Sync {
        quote!(#access fn #name(&mut self, #(#params),*)->wasmtime::Result<#ty>{#transfers #prepare #result})
    } else {
        let accessor = if adapter.is_some() {
            quote!(Accessor<Self, HasSelf<Self>>)
        } else {
            quote!(Accessor<PluginHostState, Self>)
        };
        quote!(#access async fn #name(accessor:&#accessor, #(#params),*)->wasmtime::Result<#ty>{#transfers #prepare #result})
    })
}

fn method_result(
    op: &Operation,
    module: &syn::Ident,
    mapped_resources: &BTreeMap<String, String>,
    call: TokenStream,
) -> (TokenStream, TokenStream) {
    let call = match op.execution {
        Execution::Sync => call,
        Execution::Blocking => quote!(run_blocking(accessor,move || #call).await),
        Execution::Async => quote!(in_active_context(accessor,async move {#call.await}).await),
    };
    let fallible = op.host_result || op.execution != Execution::Sync;
    let call = match (op.host_result, op.execution) {
        (true, Execution::Sync) => quote!(#call.map_err(wasmtime::Error::msg)),
        (true, _) => quote!(#call?.map_err(wasmtime::Error::msg)),
        _ => call,
    };
    let ty = op.result.rust(module);
    let value = if fallible {
        quote!(#call?)
    } else {
        call.clone()
    };
    let result = match &op.result {
        _ if op.resource.as_deref() == Some("world")
            && matches!(
                op.name.as_str(),
                "spawn-entity" | "drop-item" | "drop-item-naturally"
            ) =>
        {
            quote! {
                let entity = #value;
                accessor.with(|mut host| {
                    let state = host.get();
                    let registered = state.regional() && entity.get_entity().world.load().get_entity_by_id(entity.get_entity().entity_id)
                        .is_some_and(|current| std::sync::Arc::ptr_eq(&current, &entity));
                    crate::world::add_spawned_entity(state, entity, registered)
                })
            }
        }
        _ if op.resource.as_deref() == Some("world")
            && matches!(
                op.name.as_str(),
                "spawn-entity-with-uuid"
                    | "spawn-item-with-uuid"
                    | "spawn-experience-orb-with-uuid"
            ) =>
        {
            quote! {
                let entity = #value;
                accessor.with(|mut host| entity.map(|entity| crate::world::add_spawned_entity(host.get(), entity, true)).transpose())
            }
        }
        // An error arm holding handles goes through the generic transfer below.
        Value::Result(ok, err)
            if matches!(**ok, Value::OwnedField { .. }) && !err.holds_handles() =>
        {
            let add = if op.execution == Execution::Sync {
                quote!(Self::add(self, item))
            } else {
                quote!(accessor.add_res(item))
            };
            let inserted = if op.guest_allocation_error {
                quote!(Ok(#add.map_err(|error| error.to_string())))
            } else {
                quote!(#add.map(Ok))
            };
            let error = err.convert(quote!(error));
            quote!(match #value {
                Ok(item)=>#inserted,
                Err(error)=>Ok(Err(#error)),
            })
        }
        ty if ty.holds_handles() && ty.owned_aggregate().is_none() => {
            let add = with_state(op.execution, add_value(ty, quote!(value), module, 0));
            quote!(let value=#value; #add)
        }
        Value::List(inner)
            if matches!(
                **inner,
                Value::Resource {
                    borrowed: false,
                    ..
                }
            ) =>
        {
            let name = match inner.as_ref() {
                Value::Resource { name, .. } => name.clone(),
                _ => String::new(),
            };
            let items = if mapped_resources.contains_key(&name) {
                quote!(value.into_iter().map(|item| item.0))
            } else {
                quote!(value)
            };
            // The handles are transferred like imported ones, with rollback on failure.
            let handles = Value::List(Box::new(Value::OwnedField {
                module: String::new(),
                name,
            }));
            let add = with_state(op.execution, add_value(&handles, items, module, 0));
            quote!(let value=#value; #add)
        }
        Value::Resource { name, .. }
            if mapped_resources.contains_key(name) && op.execution != Execution::Sync =>
        {
            quote!(let value=#value;accessor.add_res(value.0))
        }
        Value::Resource { name, .. } if mapped_resources.contains_key(name) => {
            quote!(let value=#value;Self::add(self, value.0))
        }
        Value::Option(inner) if matches!(inner.as_ref(), Value::Resource { name, .. } if mapped_resources.contains_key(name)) =>
        {
            quote!(let value=#value;value.map(|item|Self::add(self, item.0)).transpose())
        }
        Value::Mapped { .. } | Value::OwnedRecord(_) if op.execution == Execution::Sync => {
            quote! {let value=#value; #ty::from_host(self,value)}
        }
        Value::Mapped { .. } | Value::OwnedRecord(_) => {
            quote! {let value=#value; accessor.with(|mut host| #ty::from_host(host.get(),value))}
        }
        Value::Option(inner) if matches!(**inner, Value::Mapped { .. } | Value::OwnedRecord(_)) => {
            let ty = inner.rust(module);
            if op.execution == Execution::Sync {
                quote! {let value=#value; value.map(|item| #ty::from_host(self, item)).transpose()}
            } else {
                quote! {let value=#value; value.map(|item|accessor.with(|mut host| #ty::from_host(host.get(),item))).transpose()}
            }
        }
        Value::Resource { .. } => quote! {let value=#value; Self::add(self, value)},
        Value::Option(inner) if matches!(**inner, Value::Resource { .. }) => {
            quote! {let value=#value; value.map(|item|Self::add(self, item)).transpose()}
        }
        other => match other.transformed(value) {
            Some(output) => quote!(Ok(#output)),
            None if fallible => call,
            None if *other == Value::Unit => quote!(#call; Ok(())),
            None => quote!(Ok(#call)),
        },
    };
    (ty, result)
}

fn resource_drop(ty: TokenStream) -> TokenStream {
    quote! {
        fn drop(&mut self, rep: Resource<#ty>) -> wasmtime::Result<()> {
            Self::drop(self, rep)
        }
    }
}

fn resource_ownership(interface: &str, resource: &str) -> TokenStream {
    let mut requirements = TokenStream::new();
    let owner = match (interface, resource) {
        ("block-entity", _) => {
            return quote! {
                const INHERIT_OWNER: bool = true;
                fn requires_owner(_item: &Self::Internal) -> bool { true }
            };
        }
        ("inventory", "inventory") => {
            requirements = quote! {
                const INHERIT_OWNER: bool = true;
                fn requires_owner(item: &Self::Internal) -> bool {
                    matches!(item, pumpkin_plugin_host::inventory::InventoryProvider::Generic(_))
                }
            };
            quote! {
                use pumpkin_plugin_host::inventory::InventoryProvider;
                match item {
                    InventoryProvider::PlayerMain(player) | InventoryProvider::PlayerEnderChest(player) => {
                        Some(ResourceOwner::player(player))
                    }
                    InventoryProvider::Generic(_) | InventoryProvider::Plugin(_) => None,
                }
            }
        }
        ("player", "player" | "java-player" | "bedrock-player")
        | ("inventory", "player-inventory")
        | ("scoreboard", "bedrock-scoreboard") => quote!(Some(ResourceOwner::player(item))),
        ("scoreboard", "scoreboard") => quote! {
            use pumpkin_plugin_host::scoreboard::ScoreboardProvider;
            match item {
                ScoreboardProvider::Player(player) => Some(ResourceOwner::player(player)),
                ScoreboardProvider::World(_) => None,
            }
        },
        ("command", "command-sender") => quote! {
            use pumpkin_core::command::CommandSender;
            match item {
                CommandSender::Player(player) => Some(ResourceOwner::player(player)),
                CommandSender::CommandBlock(block, world, _) => Some(ResourceOwner::block(
                    world,
                    pumpkin_core::block::entities::BlockEntity::get_position(block.as_ref()),
                )),
                CommandSender::Console | CommandSender::Dummy => None,
            }
        },
        ("world", "chunk") => quote! {
            let chunk = item.1.upgrade()?;
            Some(ResourceOwner::chunk(
                &item.0,
                pumpkin_util::math::vector2::Vector2::new(chunk.x, chunk.z),
            ))
        },
        ("world", "entity" | "living-entity" | "mob") => quote!(Some(ResourceOwner::entity(item))),
        ("display", "item-display-entity") => quote! {
            Some(ResourceOwner::entity(&(item.clone() as std::sync::Arc<dyn pumpkin_core::entity::EntityBase>)))
        },
        (
            "display",
            "display-entity"
            | "block-display-entity"
            | "text-display-entity"
            | "interaction-entity",
        ) => {
            quote!(Some(ResourceOwner::entity(&item.get_entity())))
        }
        _ => return TokenStream::new(),
    };
    quote! {
        #requirements
        fn owner(item: &Self::Internal) -> Option<crate::ownership::ResourceOwner> {
            use crate::ownership::ResourceOwner;
            #owner
        }
    }
}

fn canonical_handle<'a>(
    apis: &'a [Interface],
    mut api: &'a Interface,
    mut alias: &'a str,
) -> Result<(String, &'a crate::events::Type), String> {
    let mut seen = BTreeSet::new();
    loop {
        if !seen.insert(alias) {
            return Err(format!("{alias}: cyclic handle alias"));
        }
        let ty = &api
            .handles
            .get(alias)
            .ok_or_else(|| format!("{alias}: missing handle definition"))?
            .ty;
        if let crate::events::Type::Named { path: target, args } = ty
            && args.is_empty()
            && let Some(next) = apis.iter().find(|a| a.handles.contains_key(target))
        {
            api = next;
            alias = target;
        } else {
            return Ok((alias.to_owned(), ty));
        }
    }
}

/// Handles declared in WIT can outlive the last method moved to a shared API.
/// Bind their destructor once at the definition, even if several services import it.
pub fn opaque_handles(
    apis: &[Interface],
    package: &wit_parser::Resolve,
) -> Result<TokenStream, String> {
    let mut code = TokenStream::new();
    let Some((_, world)) = package
        .worlds
        .iter()
        .find(|(_, world)| world.name == "plugin")
    else {
        return Ok(code);
    };
    for item in world.imports.values() {
        let wit_parser::WorldItem::Interface { id, .. } = item else {
            continue;
        };
        let interface = &package.interfaces[*id];
        if interface.package != world.package {
            continue;
        }
        let Some(owner) = &interface.name else {
            continue;
        };
        let has_local_wit = apis
            .iter()
            .any(|api| &api.name == owner && api.has_local_wit());
        let module = format_ident!("{}", owner.to_snake_case());
        if !has_local_wit
            && interface
                .functions
                .values()
                .all(|f| f.kind.resource().is_some())
        {
            code.extend(quote!(impl crate::pumpkin::plugin::#module::Host for PluginHostState {}));
        }
        for (name, id) in &interface.types {
            let methods = apis
                .iter()
                .flat_map(|api| {
                    api.operations.iter().filter_map(move |op| {
                        op.resource_method
                            .as_ref()
                            .filter(|(m, r)| m == owner && r == name)
                            .map(|_| (api, op))
                    })
                })
                .collect::<Vec<_>>();
            if !matches!(package.types[*id].kind, wit_parser::TypeDefKind::Resource)
                || apis
                    .iter()
                    .any(|api| &api.name == owner && api.resources.values().any(|r| r == name))
                || (methods.is_empty()
                    && interface
                        .functions
                        .values()
                        .any(|f| f.kind.resource() == Some(*id)))
            {
                continue;
            }
            let ty = format_ident!("{}", name.to_upper_camel_case());
            let host = format_ident!("Host{ty}");
            let wire = quote!(crate::pumpkin::plugin::#module::#ty);
            let mut backing = None;
            for api in apis {
                for (path, handle) in &api.handles {
                    if &handle.owner != owner || handle.name.to_kebab_case() != *name {
                        continue;
                    }
                    let (canonical, ty) = canonical_handle(apis, api, path)?;
                    if let Some((other, previous)) = &backing {
                        if *previous != ty {
                            return Err(format!(
                                "{owner}.{name}: incompatible backing types {other} and {path}"
                            ));
                        }
                        if other <= &canonical {
                            continue;
                        }
                    }
                    backing = Some((canonical, ty));
                }
            }
            if let Some((path, _)) = backing {
                let path = syn::parse_str::<syn::Path>(&path).map_err(|e| e.to_string())?;
                let ownership = resource_ownership(owner, name);
                code.extend(
                    quote!(impl FromResource for #wire { type Internal = #path; #ownership }),
                );
            }
            let mut direct = resource_drop(wire);
            let mut deferred = TokenStream::new();
            for (api, op) in methods {
                let source = format_ident!("{}", api.name.to_snake_case());
                let body = method(op, &source, None, &api.mapped_resources, apis, None)?;
                if op.execution == Execution::Sync {
                    direct.extend(body);
                } else {
                    deferred.extend(body);
                }
            }
            if !deferred.is_empty() {
                let concurrent = format_ident!("{host}WithStore");
                code.extend(quote!(#[pumpkin_macros::owner_access] impl crate::pumpkin::plugin::#module::#concurrent<PluginHostState> for HasSelf<PluginHostState> {#deferred}));
            }
            code.extend(quote! {
                #[pumpkin_macros::owner_access] impl crate::pumpkin::plugin::#module::#host for PluginHostState { #direct }
            });
        }
    }
    Ok(code)
}

pub(crate) fn value_conversions(api: &Interface) -> Result<TokenStream, String> {
    let mut code = TokenStream::new();
    let source = syn::parse_str::<syn::Path>(&api.module).map_err(|e| e.to_string())?;
    for (owner, def) in api
        .types
        .iter()
        .map(|d| (&api.name, d))
        .chain(api.structural.iter().map(|(owner, d)| (owner, d)))
        .chain(api.owned_types.iter().map(|(owner, d)| (owner, d)))
    {
        let ty = format_ident!("{}", def.name);
        let path = def
            .rust
            .as_deref()
            .map(syn::parse_str::<syn::Path>)
            .transpose()
            .map_err(|e| e.to_string())?;
        let rust = path.map_or_else(|| quote!(#source::#ty), |path| quote!(#path));
        let wire = format_ident!("{}", owner.to_snake_case());
        code.extend(conversions(def, &rust, &wire));
    }
    Ok(code)
}

#[cfg(test)]
pub fn host(api: &Interface) -> Result<TokenStream, String> {
    host_group(&[api])
}

pub(crate) fn host_group(apis: &[&Interface]) -> Result<TokenStream, String> {
    let mut code = TokenStream::new();
    for api in apis {
        code.extend(value_conversions(api)?);
    }
    if !apis.iter().any(|api| api.has_local_wit()) {
        return Ok(quote! {const _:()={#code};});
    }
    let module = format_ident!("{}", apis[0].name.to_snake_case());
    let mut free_direct = TokenStream::new();
    let mut free_deferred = TokenStream::new();
    for api in apis {
        for op in api
            .operations
            .iter()
            .filter(|o| o.resource_method.is_none() && o.resource.is_none())
        {
            let tokens = method(op, &module, None, &api.mapped_resources, &[], None)?;
            if op.execution == Execution::Sync {
                free_direct.extend(tokens);
            } else {
                free_deferred.extend(tokens);
            }
        }
    }
    code.extend(quote! {#[pumpkin_macros::owner_access] impl #module::Host for PluginHostState {#free_direct}});
    if !free_deferred.is_empty() {
        code.extend(quote! {#[pumpkin_macros::owner_access] impl #module::HostWithStore<PluginHostState> for HasSelf<PluginHostState>{#free_deferred}});
    }
    for api in apis {
        for (owner, name) in &api.resources {
            let label = name.to_upper_camel_case();
            let sync = format_ident!("Host{label}");
            let concurrent = format_ident!("Host{label}WithStore");
            let mapped = resource_wrapper(&api.mapped_resources, name)?;
            let mut direct = TokenStream::new();
            let mut deferred = TokenStream::new();
            for op in api
                .operations
                .iter()
                .filter(|o| o.resource_method.is_none() && o.resource.as_deref() == Some(name))
            {
                let tokens = method(
                    op,
                    &module,
                    mapped.as_ref(),
                    &api.mapped_resources,
                    &[],
                    None,
                )?;
                if op.execution == Execution::Sync {
                    direct.extend(tokens);
                } else {
                    deferred.extend(tokens);
                }
            }
            let owner = syn::parse_str::<syn::Path>(owner).map_err(|e| e.to_string())?;
            let id = format_ident!("{label}");
            // Use the concrete alias, not its generic tuple constructor, so Rust
            // resolves the same field type that backs the borrowed view.
            let internal = if mapped.is_some() {
                quote!(<#owner as ref_cast::RefCast>::From)
            } else {
                quote!(#owner)
            };
            let ownership = resource_ownership(&api.name, name);
            code.extend(
                quote!(impl FromResource for #module::#id {type Internal=#internal; #ownership}),
            );
            direct.extend(resource_drop(quote!(#module::#id)));
            code.extend(quote! {#[pumpkin_macros::owner_access] impl #module::#sync for PluginHostState {#direct}});
            if !deferred.is_empty() {
                code.extend(quote! {#[pumpkin_macros::owner_access] impl #module::#concurrent<PluginHostState> for HasSelf<PluginHostState>{#deferred}});
            }
        }
    }
    Ok(quote! {const _:()={use crate::pumpkin::plugin::#module; #code};})
}

/// Bind WIT cases to Rust variants or a declared constant namespace.
/// Exhaustive matches check each case without relying on numeric discriminants.
pub(crate) fn imported_enums(
    api: &Interface,
    package: &wit_parser::Resolve,
) -> Result<TokenStream, String> {
    let mut code = TokenStream::new();
    let source = syn::parse_str::<syn::Path>(&api.module).map_err(|e| e.to_string())?;
    for (owner, def) in &api.structural {
        check_structural(package, owner, def)?;
    }
    for (rust, import) in &api.imported_enums {
        let name = &import.name;
        let module = &import.owner;
        let iface = package
            .interfaces
            .iter()
            .find_map(|(_, i)| (i.name.as_ref() == Some(module)).then_some(i))
            .ok_or_else(|| format!("unknown interface {module}"))?;
        let id = iface
            .types
            .get(&name.to_kebab_case())
            .ok_or_else(|| format!("unknown enum {module}.{name}"))?;
        let wit_parser::TypeDefKind::Enum(def) = &package.types[*id].kind else {
            return Err(format!("{module}.{name} must be an enum"));
        };
        let cases = def
            .cases
            .iter()
            .map(|case| format_ident!("{}", case.name.to_upper_camel_case()))
            .collect::<Vec<_>>();
        let owner = format_ident!("{}", module.to_snake_case());
        let ty = format_ident!("{name}");
        let wire = quote!(crate::pumpkin::plugin::#owner::#ty);
        let rust = format_ident!("{rust}");
        let host = quote!(#source::#rust);
        if let Some((path, borrowed)) = &import.constants {
            let namespace = syn::parse_str::<syn::Path>(path).map_err(|e| e.to_string())?;
            let borrow = borrowed.then(|| quote!(&));
            let constants = def
                .cases
                .iter()
                .map(|case| format_ident!("{}", case.name.replace('-', "_").to_ascii_uppercase()));
            code.extend(quote! {
                impl From<#wire> for #host {
                    fn from(value: #wire) -> Self {
                        match value { #(#wire::#cases => #borrow #namespace::#constants,)* }
                    }
                }
            });
            continue;
        }
        code.extend(quote! {
            impl From<#wire> for #host{
                fn from(value:#wire)->Self{match value{#(#wire::#cases=>Self::#cases,)*}}
            }
            impl From<#host> for #wire{
                fn from(value:#host)->Self{match value{#(#host::#cases=>Self::#cases,)*}}
            }
        });
    }
    Ok(code)
}
// A retained interface can own a Rust value used by another interface. Validate
// its exact field order and payloads before generating either conversion.
fn check_structural(
    package: &wit_parser::Resolve,
    owner: &str,
    def: &Definition,
) -> Result<(), String> {
    use wit_parser::{Type, TypeDefKind as Kind};
    fn matches_type(resolve: &wit_parser::Resolve, value: &Value, ty: Option<Type>) -> bool {
        let Some(ty) = ty else {
            return matches!(value, Value::Unit);
        };
        let Type::Id(id) = ty else {
            return matches!(value,Value::Scalar(s) if crate::rust_primitive(ty).is_ok_and(|rust|rust.to_string()==*s));
        };
        let actual = &resolve.types[id];
        match (&actual.kind, value) {
            (Kind::List(t), Value::List(v)) | (Kind::Option(t), Value::Option(v)) => {
                matches_type(resolve, v, Some(*t))
            }
            (Kind::Result(r), Value::Result(ok, err)) => {
                matches_type(resolve, ok, r.ok) && matches_type(resolve, err, r.err)
            }
            (Kind::Tuple(t), Value::Tuple(items)) => {
                t.types.len() == items.len()
                    && items
                        .iter()
                        .zip(&t.types)
                        .all(|(item, ty)| matches_type(resolve, item, Some(*ty)))
            }
            (Kind::Type(t), _) => matches_type(resolve, value, Some(*t)),
            (_, Value::Imported { module, name }) => {
                matches!(actual.owner, wit_parser::TypeOwner::Interface(id) if resolve.interfaces[id].name.as_ref()==Some(module))
                    && actual.name.as_ref() == Some(&name.to_kebab_case())
            }
            (_, Value::Named(name)) => actual.name.as_ref() == Some(&name.to_kebab_case()),
            _ => false,
        }
    }
    let name = def.name.to_kebab_case();
    let mismatch =
        || format!("{owner}.{name}: Rust declaration differs from the retained WIT layout");
    let interface = package
        .interfaces
        .iter()
        .find_map(|(_, i)| (i.name.as_deref() == Some(owner)).then_some(i))
        .ok_or_else(mismatch)?;
    let id = *interface.types.get(&name).ok_or_else(mismatch)?;
    let fields = &def.fields;
    let ok = match &package.types[id].kind {
        Kind::Enum(e) if def.variant => {
            e.cases.len() == fields.len()
                && e.cases
                    .iter()
                    .zip(fields)
                    .all(|(c, f)| c.name == f.name.to_kebab_case() && f.ty == Value::Unit)
        }
        Kind::Flags(f) if def.flags => {
            f.flags.len() == fields.len()
                && f.flags
                    .iter()
                    .zip(fields)
                    .all(|(c, f)| c.name == f.name.to_kebab_case())
        }
        Kind::Record(r) if !def.variant && !def.flags => {
            r.fields.len() == fields.len()
                && r.fields.iter().zip(fields).all(|(c, f)| {
                    c.name == f.name.to_kebab_case() && matches_type(package, &f.ty, Some(c.ty))
                })
        }
        Kind::Variant(v) if def.variant => {
            v.cases.len() == fields.len()
                && v.cases.iter().zip(fields).all(|(c, f)| {
                    c.name == f.name.to_kebab_case() && matches_type(package, &f.ty, c.ty)
                })
        }
        _ => false,
    };
    if !ok {
        return Err(mismatch());
    }
    Ok(())
}
