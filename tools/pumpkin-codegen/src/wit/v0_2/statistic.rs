use crate::assets::read_json;
use crate::names;
use indexmap::IndexMap;
use serde::Deserialize;
use wit_encoder::{Enum, Interface, TypeDef, TypeDefKind};

#[derive(Deserialize)]
struct CustomStatisticEntry {
    id: i32,
}

#[derive(Deserialize)]
struct StatisticData {
    id: i32,
    entries: IndexMap<String, CustomStatisticEntry>,
}

pub fn build() -> String {
    let stats_data: IndexMap<String, StatisticData> = read_json("stats.json");

    let mut interface = Interface::new("statistics");

    // Category enum
    let mut category_enum = Enum::empty();
    let mut category_entries: Vec<(&String, &StatisticData)> = stats_data.iter().collect();
    category_entries.sort_by_key(|(_, data)| data.id);

    for (raw_name, _) in category_entries {
        let name = names::bare(raw_name).replace('_', "-");
        category_enum.case(name);
    }

    interface.type_def(TypeDef::new(
        "statistic-category",
        TypeDefKind::Enum(category_enum),
    ));

    // Custom statistics enum
    if let Some(custom_data) = stats_data.get("minecraft:custom") {
        let mut custom_enum = Enum::empty();
        let mut entries: Vec<(&String, &CustomStatisticEntry)> =
            custom_data.entries.iter().collect();
        entries.sort_by_key(|(_, entry)| entry.id);

        for (raw_name, _) in entries {
            let name = names::bare(raw_name).replace('_', "-");
            custom_enum.case(name);
        }

        interface.type_def(TypeDef::new(
            "custom-statistic",
            TypeDefKind::Enum(custom_enum),
        ));
    }

    super::render_interface(interface)
}
