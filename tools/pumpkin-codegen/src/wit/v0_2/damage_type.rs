use crate::assets::data_ids;
use crate::names;
use wit_encoder::{Enum, Interface, TypeDef, TypeDefKind};

pub fn build() -> String {
    let names = data_ids("damage_type");

    let mut interface = Interface::new("damage-types");
    let mut damage_type_enum = Enum::empty();

    for raw_name in names {
        let name = names::bare(&raw_name).replace('_', "-");
        damage_type_enum.case(name);
    }

    interface.type_def(TypeDef::new(
        "damage-type",
        TypeDefKind::Enum(damage_type_enum),
    ));
    super::render_interface(interface)
}
