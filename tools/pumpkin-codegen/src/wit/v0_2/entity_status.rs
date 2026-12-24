use crate::assets::read_json;
use heck::ToKebabCase;
use std::collections::BTreeMap;
use wit_encoder::{Enum, Interface, TypeDef, TypeDefKind};

pub fn build() -> String {
    let events: BTreeMap<String, u8> = read_json("entity_statuses.json");

    let mut interface = Interface::new("entity-statuses");

    let mut status_enum = Enum::empty();
    for (event_name, _) in events {
        status_enum.case(event_name.to_kebab_case());
    }

    interface.type_def(TypeDef::new(
        "entity-status",
        TypeDefKind::Enum(status_enum),
    ));
    super::render_interface(interface)
}
