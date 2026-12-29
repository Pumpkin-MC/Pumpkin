//! Derive SDK parameter modes and host cleanup fields from the same WIT ownership graph.
use super::ResolvedEvent;
use crate::BindingTarget;
use heck::{ToSnakeCase, ToUpperCamelCase};
use std::fmt::Write;
use wit_bindgen_core::Types;
use wit_parser::TypeDefKind;

pub(crate) fn generate(
    target: BindingTarget,
    events: &[ResolvedEvent<'_>],
    package: &wit_parser::Resolve,
) -> Result<String, String> {
    let interface = package
        .interfaces
        .iter()
        .find_map(|(_, i)| (i.name.as_deref() == Some("event")).then_some(i))
        .ok_or("missing event interface")?;
    let mut types = Types::default();
    types.analyze(package);
    let mut host = String::new();
    let mut conversions = String::new();
    let mut by_value = String::new();
    let mut by_ref = String::new();
    let mut extensions = String::new();
    for event in events {
        let id = interface
            .types
            .get(&event.record)
            .ok_or_else(|| format!("missing event record {}", event.record))?;
        let info = types.get(*id);
        if info.has_borrow_handle {
            return Err(format!(
                "{} requires a borrowed event lifetime",
                event.record
            ));
        }
        let record = event.record.to_upper_camel_case();
        let variant = event.case.to_upper_camel_case();
        let method = event.case.to_snake_case();
        if let BindingTarget::Host = target {
            // Keep declaration order even when only some fields need cleanup.
            let mut owned = |id| -> Result<String, String> {
                let TypeDefKind::Record(def) = &package.types[id].kind else {
                    return Err(format!(
                        "{} is not a record",
                        package.types[id].name.as_deref().unwrap_or_default()
                    ));
                };
                Ok(def
                    .fields
                    .iter()
                    .filter(|field| types.type_info(package, &field.ty).has_own_handle)
                    .map(|field| field.name.to_snake_case())
                    .collect::<Vec<_>>()
                    .join(", "))
            };
            let mut extensions = String::new();
            for extension in &event.extensions {
                let id = interface
                    .types
                    .get(&extension.name)
                    .ok_or_else(|| format!("missing extension record {}", extension.name))?;
                let name = extension.name.to_snake_case();
                write!(
                    extensions,
                    " + {name}, set_{name}, {} {{ {} }}",
                    extension.name.to_upper_camel_case(),
                    owned(*id)?
                )
                .unwrap();
            }
            writeln!(
                host,
                "    {variant} => {}, get_{method}, set_{method}, {record} {{ {} }}{extensions};",
                event.core.path,
                owned(*id)?
            )
            .unwrap();
            writeln!(conversions, "{}", super::conversion::generate(event)?).unwrap();
            continue;
        }
        // wit-bindgen borrows heap data unless the call transfers an owned handle.
        let group = if info.has_list && !info.has_own_handle {
            &mut by_ref
        } else {
            &mut by_value
        };
        writeln!(
            group,
            "        {record} => {variant}, get_{method}, set_{method};"
        )
        .unwrap();
        for extension in &event.extensions {
            let id = interface
                .types
                .get(&extension.name)
                .ok_or_else(|| format!("missing extension record {}", extension.name))?;
            let info = types.get(*id);
            if info.has_borrow_handle {
                return Err(format!(
                    "{}: extension records cannot contain borrowed resource handles",
                    extension.name
                ));
            }
            let name = extension.name.to_snake_case();
            writeln!(
                extensions,
                "        {record} => {name}, set_{name}, {}{};",
                extension.name.to_upper_camel_case(),
                if info.has_list && !info.has_own_handle {
                    ", &"
                } else {
                    ""
                }
            )
            .unwrap();
        }
    }
    if let BindingTarget::Host = target {
        return Ok(format!("host_events! {{\n{host}}}\n{conversions}"));
    }
    Ok(format!(
        "event_kinds! {{\n    by_value {{\n{by_value}    }}\n    by_ref {{\n{by_ref}    }}\n    extensions {{\n{extensions}    }}\n}}\n"
    ))
}
