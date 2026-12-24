use crate::assets::read_json;
use serde::Deserialize;
use std::collections::BTreeMap;
use wit_encoder::{Enum, Interface, TypeDef, TypeDefKind};

#[derive(Deserialize)]
struct PotionRaw {
    id: u8,
}

pub fn build() -> String {
    let raw_map: BTreeMap<String, PotionRaw> = read_json("potion.json");

    let mut potions: Vec<(String, PotionRaw)> = raw_map.into_iter().collect();
    potions.sort_by_key(|(_, raw)| raw.id);

    let mut interface = Interface::new("potions");
    let mut potion_enum = Enum::empty();

    for (name, _) in potions {
        potion_enum.case(name.replace('_', "-"));
    }

    interface.type_def(TypeDef::new("potion-type", TypeDefKind::Enum(potion_enum)));
    super::render_interface(interface)
}
