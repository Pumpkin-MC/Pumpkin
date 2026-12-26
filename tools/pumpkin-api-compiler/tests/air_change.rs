//! Keep the compiled Wasmtime fixture tied to the compiler's assignment plan.
use pumpkin_api_compiler::compat::{assignments, merge_fields};
use quote::{ToTokens, quote};
use std::collections::BTreeMap;
use wit_parser::Resolve;

fn contract(version: &str, extra: &str) -> Result<Resolve, Box<dyn std::error::Error>> {
    let mut resolve = Resolve::default();
    let wit = format!(
        "package pumpkin:plugin@{version}; interface event {{ record entity-air-change-event {{ amount: s32, cancelled: bool, {extra} }} }}"
    );
    resolve.push_str("event.wit", &wit)?;
    Ok(resolve)
}

#[test]
fn versioned_guest_adapters_match_generated_writeback() -> Result<(), Box<dyn std::error::Error>> {
    let old = contract("0.2.0", "")?;
    let new = contract("0.3.0", "entity-id: s32,")?;
    let writable = ["amount", "cancelled", "entity-id"];
    let bindings = BTreeMap::from([
        ("amount".into(), (syn::parse_quote!(amount), quote!(amount))),
        (
            "cancelled".into(),
            (syn::parse_quote!(cancelled), quote!(cancelled)),
        ),
        (
            "entity-id".into(),
            (syn::parse_quote!(entity_id), quote!(id)),
        ),
    ]);
    let emit = |from| {
        let fields = merge_fields(
            from,
            &new,
            "pumpkin:plugin/event/type:entity-air-change-event",
            &writable,
            &writable,
            true,
        )?;
        assignments(&fields, &syn::parse_quote!(view), &bindings)
    };
    let previous = emit(&old)?;
    let current = emit(&new)?;
    let generated = quote! {
        const fn apply_previous(view: &mut View, amount: i32, cancelled: bool) { #previous }
        const fn apply_current(view: &mut View, amount: i32, cancelled: bool, id: i32) { #current }
    };
    let fixture = syn::parse_file(include_str!("fixtures/air_change.rs"))?;
    assert_eq!(
        fixture.into_token_stream().to_string(),
        generated.to_string()
    );
    Ok(())
}
