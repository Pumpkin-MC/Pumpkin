//! The interfaces with the packets of a protocol.

use std::collections::HashSet;

use heck::ToKebabCase;
use syn::{Fields, Item, ItemStruct};
use wit_encoder::{Interface, Type as WitType, TypeDef, TypeDefKind, Variant, VariantCase};

use super::protocol::{Definitions, Side};
use super::types::{Translator, docs};

pub fn build(definitions: &Definitions) -> String {
    let mut interface = Interface::new(format!("{}-packets", definitions.protocol.module));
    interface.use_type("common", "inexpressible-host-type", None);
    interface.use_type("uuid", "uuid", None);
    interface.use_type("common", "nbt-tree", None);

    let mut names = HashSet::new();
    for definition in &definitions.all {
        let name = definition.wit_name().to_kebab_case();
        assert!(
            names.insert(name.clone()),
            "there are two types named {name}"
        );
    }
    let translator = Translator { defined: names };

    let mut serverbound = Variant::empty();
    let mut clientbound = Variant::empty();
    for definition in &definitions.all {
        let name = definition.wit_name().to_kebab_case();
        let (types, docs) = match &definition.item {
            Item::Struct(item) => {
                let docs = docs(&item.attrs);
                let record = record(&translator, item).map(|record| {
                    let mut record = TypeDef::new(name.clone(), record);
                    record.set_docs(docs.clone());
                    record
                });
                (record.into_iter().collect(), docs)
            }
            Item::Enum(item) => (translator.enumeration(item, &name), docs(&item.attrs)),
            _ => unreachable!("only structs and enums are collected"),
        };

        if definition.is_packet {
            let mut case = if types.is_empty() {
                VariantCase::empty(name)
            } else {
                VariantCase::value(name.clone(), WitType::named(name))
            };
            case.set_docs(docs);
            match definition.side {
                Side::Server => serverbound.case(case),
                Side::Client => clientbound.case(case),
            }
        }
        for definition in types {
            interface.type_def(definition);
        }
    }

    for (name, mut packets) in [
        ("serverbound-packet", serverbound),
        ("clientbound-packet", clientbound),
    ] {
        // For packets that have no conversion.
        packets.case(VariantCase::empty("unknown"));
        interface.type_def(TypeDef::new(name, TypeDefKind::Variant(packets)));
    }
    super::render_interface(interface)
}

fn record(translator: &Translator, item: &ItemStruct) -> Option<TypeDefKind> {
    let Fields::Named(fields) = &item.fields else {
        return None;
    };
    if item.ident != "CParticle" {
        return translator.record(&fields.named);
    }
    // WIT 0.2 exposes a single speed and no randomization mode.
    let mut fields: Vec<_> = fields.named.iter().cloned().collect();
    fields.retain(|field| {
        field
            .ident
            .as_ref()
            .is_some_and(|name| name != "randomization")
    });
    for field in &mut fields {
        if field.ident.as_ref().is_some_and(|name| name == "max_speed") {
            field.ty = syn::parse_quote!(f32);
        }
    }
    translator.record(&fields)
}
