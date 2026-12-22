use std::collections::BTreeMap;
use std::fs;
use wit_encoder::{Enum, Interface, TypeDef, TypeDefKind};

pub fn build() -> String {
    let json: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(&fs::read_to_string("../../assets/entities.json").unwrap())
            .expect("Failed to parse entities.json");

    let mut interface = Interface::new("entity-types");

    let mut entity_type_enum = Enum::empty();
    for name in json.keys() {
        entity_type_enum.case(name.replace('_', "-"));
    }

    interface.type_def(TypeDef::new(
        "entity-type",
        TypeDefKind::Enum(entity_type_enum),
    ));
    super::render_interface(interface)
}
