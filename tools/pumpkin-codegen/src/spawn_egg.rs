use std::{collections::BTreeMap, fs};

use heck::ToShoutySnakeCase;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use serde::Deserialize;

#[derive(Deserialize)]
struct ItemEntry {
    id: u16,
    components: ItemComponents,
}

#[derive(Deserialize)]
struct ItemComponents {
    #[serde(rename = "minecraft:entity_data")]
    entity_data: Option<EntityDataComponent>,
    /// Present on spawn eggs with the value `minecraft:spawn_egg`, which separates them from
    /// vehicles that also carry `minecraft:entity_data`.
    #[serde(rename = "minecraft:dispense_behavior")]
    dispense_behavior: Option<String>,
}

#[derive(Deserialize)]
struct EntityDataComponent {
    id: String,
}

/// Generates the `TokenStream` for `entity_from_egg` and `spawn_egg_ids` helper functions.
pub fn build() -> TokenStream {
    let items: BTreeMap<String, ItemEntry> =
        serde_json::from_str(&fs::read_to_string("../../assets/items.json").unwrap())
            .expect("Failed to parse items.json");

    let mut eggs: BTreeMap<u16, String> = BTreeMap::new();
    let mut eggs: BTreeMap<u16, String> = BTreeMap::new();
    let mut spawn_eggs: BTreeMap<u16, String> = BTreeMap::new();
    for (_, item) in items {
        if let Some(entity_data) = item.components.entity_data {
            let entity = entity_data
                .id
                .strip_prefix("minecraft:")
                .unwrap_or(&entity_data.id)
                .to_string();
            if item.components.dispense_behavior.as_deref() == Some("minecraft:spawn_egg") {
                spawn_eggs.insert(item.id, entity.clone());
            }
            eggs.insert(item.id, entity);
        }
    }

    let mut names = TokenStream::new();
    let mut ids = TokenStream::new();
    let mut reverse = TokenStream::new();

    for (egg, entity) in &eggs {
        let entity = entity.to_shouty_snake_case();
        let entity = format_ident!("{}", entity);
        ids.extend(quote! { #egg, });
        names.extend(quote! { #egg => Some(&EntityType::#entity), });
    }

    for (egg, entity) in &spawn_eggs {
        let entity = entity.to_shouty_snake_case();
        let entity = format_ident!("{}", entity);
        reverse.extend(quote! { id if id == EntityType::#entity.id => Some(#egg), });
    }
    quote! {
        use crate::entity_type::EntityType;

        #[must_use]
        pub fn entity_from_egg(id: u16) -> Option<&'static EntityType> {
            match id {
                #names
                _ => None
            }
        }
        #[must_use]
        pub fn spawn_egg_ids() -> Box<[u16]> {
            [#ids].into()
        }
        /// The spawn egg item ID for an entity type, or `None` when it has no spawn egg.
        #[must_use]
        pub fn egg_from_entity(entity: &EntityType) -> Option<u16> {
            let id = entity.id;
            match id {
                #reverse
                _ => None,
            }
        }
        #[cfg(test)]
        mod tests {
            use super::*;
            #[test]
            fn egg_from_entity_maps_zombie() {
                assert_eq!(
                    egg_from_entity(&EntityType::ZOMBIE),
                    Some(crate::item::Item::ZOMBIE_SPAWN_EGG.id)
                );
            }
            #[test]
            fn egg_from_entity_ignores_vehicles() {
                // Boats and minecarts carry `minecraft:entity_data` but have no spawn egg.
                assert_eq!(egg_from_entity(&EntityType::MINECART), None);
                assert_eq!(egg_from_entity(&EntityType::OAK_BOAT), None);
            }
        }
    }
}
