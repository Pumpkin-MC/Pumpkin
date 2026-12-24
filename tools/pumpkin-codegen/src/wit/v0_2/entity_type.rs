use crate::assets::read_json;
use std::collections::BTreeMap;
use wit_encoder::{Enum, Interface, TypeDef, TypeDefKind};

pub fn build() -> String {
    let json: BTreeMap<String, serde_json::Value> = read_json("entities.json");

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
