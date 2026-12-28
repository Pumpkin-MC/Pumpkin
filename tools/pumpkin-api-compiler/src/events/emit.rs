//! Generate the event interface without using the previous output as input.
use super::{ResolvedEvent, WireField};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use wit_encoder::{Ident, Type};

fn named_types<'a>(ty: &'a Type, out: &mut BTreeSet<&'a str>) {
    match ty {
        Type::Named(name) | Type::Borrow(name) => {
            out.insert(name.raw_name());
        }
        Type::Option(inner) | Type::List(inner) | Type::FixedLengthList(inner, _) => {
            named_types(inner, out);
        }
        Type::Tuple(tuple) => tuple.types().iter().for_each(|ty| named_types(ty, out)),
        _ => {}
    }
}

/// Merges the prelude's `use` lines with the registered host types that event fields reference.
fn imports(prelude: &str, events: &[ResolvedEvent<'_>]) -> Result<(String, String), String> {
    let mut referenced = BTreeSet::new();
    for field in events.iter().flat_map(|event| {
        event
            .fields
            .iter()
            .chain(event.extensions.iter().flat_map(|e| &e.fields))
    }) {
        named_types(&field.ty, &mut referenced);
    }
    let mut uses = BTreeMap::<String, BTreeSet<String>>::new();
    // Local name -> owner, so one name can't come from two interfaces.
    let mut locals = BTreeMap::<String, String>::new();
    let mut defined = BTreeSet::new();
    let mut rest = String::new();
    let mut add = |owner: &str, entry: String, local: &str| -> Result<(), String> {
        let owner = owner.trim_start_matches('%');
        let local = local.trim_start_matches('%');
        if let Some(other) = locals.insert(local.to_owned(), owner.to_owned())
            && other != owner
        {
            return Err(format!(
                "event imports {local} from both {other} and {owner}"
            ));
        }
        uses.entry(owner.to_owned()).or_default().insert(entry);
        Ok(())
    };
    for line in prelude.lines() {
        let trimmed = line.trim();
        if let Some(body) = trimmed
            .strip_prefix("use ")
            .and_then(|b| b.strip_suffix("};"))
            && let Some((owner, names)) = body.split_once(".{")
        {
            for entry in names.split(',').map(str::trim) {
                let local = entry.rsplit_once(" as ").map_or(entry, |(_, local)| local);
                add(owner, entry.to_owned(), local)?;
            }
            continue;
        }
        let mut words = trimmed.split_whitespace();
        if let (Some("record" | "variant" | "enum" | "flags" | "resource" | "type"), Some(name)) =
            (words.next(), words.next())
        {
            defined.insert(
                name.trim_end_matches(['{', ';'])
                    .trim_start_matches('%')
                    .to_owned(),
            );
        }
        rest.push_str(line);
        rest.push('\n');
    }
    for (path, (owner, name)) in crate::api::import_targets()? {
        if owner == "event" || !referenced.contains(name.as_str()) {
            continue;
        }
        if defined.contains(name) {
            return Err(format!(
                "{path}: {name} is also declared in the event prelude"
            ));
        }
        add(owner, Ident::new(name.clone()).to_string(), name)?;
    }
    let mut out = String::new();
    for (owner, entries) in uses {
        let entries = entries.into_iter().collect::<Vec<_>>().join(", ");
        writeln!(out, "    use {}.{{{entries}}};", Ident::new(owner)).unwrap();
    }
    Ok((out, rest))
}

fn record(out: &mut String, docs: Option<&str>, name: &str, fields: &[WireField<'_>]) {
    crate::write_docs(out, "    ", docs);
    writeln!(out, "    record {name} {{").unwrap();
    for (index, field) in fields.iter().enumerate() {
        crate::write_docs(out, "        ", field.docs);
        let name = Ident::new(field.name.clone());
        write!(out, "        {name}: {}", field.ty).unwrap();
        if index + 1 < fields.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("    }\n");
}

pub(super) fn render(
    prelude: &str,
    events: &[ResolvedEvent<'_>],
    methods: &[&ResolvedEvent<'_>],
) -> Result<String, String> {
    // Imports and non-event helper types have no Rust event declaration.
    let (prefix, suffix) = crate::template_parts(prelude)?;
    let header = "interface event {\n";
    let Some(start) = prefix.find(header).map(|index| index + header.len()) else {
        return Err("event prelude has no interface header".into());
    };
    let (uses, body) = imports(&prefix[start..], events)?;
    let mut out = prefix[..start].to_owned();
    out.push_str(&uses);
    out.push_str(&body);
    for (i, event) in events.iter().enumerate() {
        if i != 0 {
            out.push('\n');
        }
        record(
            &mut out,
            event.core.docs.as_deref(),
            &event.record,
            &event.fields,
        );
        for extension in &event.extensions {
            out.push('\n');
            record(&mut out, None, &extension.name, &extension.fields);
        }
    }
    out.push_str("\n    enum event-type {\n");
    for event in events {
        writeln!(out, "        {},", Ident::new(event.case.clone())).unwrap();
    }
    out.push_str("    }\n\n    resource event {\n");
    for (i, event) in methods.iter().enumerate() {
        if i != 0 {
            out.push('\n');
        }
        let case = &event.case;
        let ty = &event.record;
        writeln!(out, "        get-{case}: func() -> result<{ty}>;").unwrap();
        writeln!(out, "        set-{case}: func(data: {ty}) -> result;").unwrap();
        for extension in &event.extensions {
            let name = &extension.name;
            out.push_str(
                "        /// Separate from the original record so older handlers can still read and update it.\n",
            );
            writeln!(out, "        {name}: func() -> result<{name}>;").unwrap();
            writeln!(out, "        set-{name}: func(data: {name}) -> result;").unwrap();
        }
    }
    out.push_str("    }\n");
    out.push_str(suffix);
    Ok(out)
}
