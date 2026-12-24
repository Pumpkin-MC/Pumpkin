use crate::assets::read_json;
use crate::item::data_component::DataComponentValue;
use crate::names;
use std::collections::BTreeMap;
use wit_encoder::{Enum, Interface, TypeDef, TypeDefKind};

pub fn build() -> String {
    let data_components: BTreeMap<String, DataComponentValue> = read_json("data_component.json");

    let mut interface = Interface::new("data-components");

    let mut component_enum = Enum::empty();
    let mut data_component_vec = data_components.iter().collect::<Vec<_>>();
    data_component_vec.sort_by_key(|(_, val)| val.id());

    for (raw_name, _) in data_component_vec {
        let name = names::bare(raw_name).replace(['_', '/'], "-");
        component_enum.case(name);
    }

    interface.type_def(TypeDef::new(
        "data-component",
        TypeDefKind::Enum(component_enum),
    ));
    super::render_interface(interface)
}
