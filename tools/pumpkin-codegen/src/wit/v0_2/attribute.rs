use crate::assets::read_json;
use crate::names;
use serde::Deserialize;
use std::collections::BTreeMap;
use wit_encoder::{Enum, Interface, Record, TypeDef, TypeDefKind};

#[derive(Deserialize)]
struct AttributeEntry {
    id: u8,
}

pub fn build() -> String {
    let attributes: BTreeMap<String, AttributeEntry> = read_json("attributes.json");

    let mut interface = Interface::new("attributes");

    let mut sorted_attributes: Vec<(String, AttributeEntry)> = attributes.into_iter().collect();
    sorted_attributes.sort_by_key(|(_, raw)| raw.id);

    let mut attribute_enum = Enum::empty();
    for (raw_name, _) in sorted_attributes {
        let name = names::bare(&raw_name).replace('_', "-");
        attribute_enum.case(name);
    }

    interface.type_def(TypeDef::new("attribute", TypeDefKind::Enum(attribute_enum)));

    let mut modifier_op_enum = Enum::empty();
    modifier_op_enum.case("add");
    modifier_op_enum.case("multiply-base");
    modifier_op_enum.case("multiply-total");

    interface.type_def(TypeDef::new(
        "modifier-operation",
        TypeDefKind::Enum(modifier_op_enum),
    ));

    let modifier_record = Record::new([
        wit_encoder::Field::new("id", wit_encoder::Type::String),
        wit_encoder::Field::new("amount", wit_encoder::Type::F64),
        wit_encoder::Field::new(
            "operation",
            wit_encoder::Type::Named(wit_encoder::Ident::new("modifier-operation")),
        ),
    ]);

    interface.type_def(TypeDef::new(
        "attribute-modifier",
        TypeDefKind::Record(modifier_record),
    ));

    super::render_interface(interface)
}
