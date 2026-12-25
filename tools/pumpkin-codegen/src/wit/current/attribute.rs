use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use wit_encoder::{Enum, Interface, TypeDef, TypeDefKind};

#[derive(Deserialize)]
struct AttributeEntry {
    id: u8,
    default_value: f64,
}

pub fn build() -> String {
    let attributes: BTreeMap<String, AttributeEntry> =
        serde_json::from_str(&fs::read_to_string("../../assets/attributes.json").unwrap())
            .expect("Failed to parse attributes.json");

    let mut interface = Interface::new("attributes");

    let mut sorted_attributes: Vec<(String, AttributeEntry)> = attributes.into_iter().collect();
    sorted_attributes.sort_by_key(|(_, raw)| raw.id);

    let mut attribute_enum = Enum::empty();
    for (raw_name, _) in sorted_attributes {
        let name = raw_name
            .strip_prefix("minecraft:")
            .unwrap_or(&raw_name)
            .replace('_', "-");
        attribute_enum.case(name);
    }

    interface.type_def(TypeDef::new("attribute", TypeDefKind::Enum(attribute_enum)));

    // The registry owns the attribute IDs. The compiler fills the value types.
    let mut output = super::render_interface(interface);
    output.truncate(output.rfind('}').unwrap());
    for name in ["modifier-operation", "attribute-modifier"] {
        output.push_str(&format!("    // Generated type {name}\n"));
    }
    output.push_str("}\n");
    output
}
