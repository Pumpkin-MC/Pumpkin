use crate::assets::read_json;
use std::collections::HashMap;

use proc_macro2::TokenStream;
use quote::quote;
use serde::Deserialize;

#[derive(Deserialize, Debug)]
struct BedrockRuntimeItemState {
    name: String,
    id: i16,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreativeItemsJson {
    groups: Vec<CreativeGroupJson>,
    items: Vec<CreativeItemJson>,
}

#[derive(Deserialize)]
struct CreativeGroupJson {
    name: String,
    category: String,
    icon: CreativeIconJson,
}

#[derive(Deserialize)]
struct CreativeIconJson {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreativeItemJson {
    id: String,
    group_id: u32,
    #[serde(default)]
    damage: u32,
}

pub fn build() -> TokenStream {
    let be_runtime_item_states: Vec<BedrockRuntimeItemState> =
        read_json("bedrock/runtime_item_states.json");

    let bedrock_items_map: HashMap<String, i16> = be_runtime_item_states
        .into_iter()
        .map(|item| (item.name, item.id))
        .collect();

    let item_id = |name: &str| {
        *bedrock_items_map
            .get(name)
            .unwrap_or_else(|| panic!("creative item {name} does not exist"))
    };

    let creative: CreativeItemsJson = read_json("bedrock/creative_items.json");

    let groups = creative.groups.into_iter().map(|group| {
        let category = match group.category.as_str() {
            "construction" => 1,
            "nature" => 2,
            "equipment" => 3,
            "items" => 4,
            "itemCommandOnly" => 5,
            other => panic!("unknown creative category {other}"),
        };
        let name = group.name;
        let icon_item_id = item_id(&group.icon.id);
        quote! {
            CreativeGroup {
                category: #category,
                name: #name,
                icon_item_id: #icon_item_id,
                icon_item_aux_value: 0,
            }
        }
    });
    // TODO: `nbt_b64` is ignored, so all enchanted books are the same plain item, like the
    // fireworks and banners. It can become a `NbtInit` like in `recipe.rs`.
    let entries = creative.items.into_iter().map(|item| {
        let item_id = item_id(&item.id);
        let item_aux_value = item.damage;
        let group_index = item.group_id;
        quote! {
            CreativeEntry {
                item_id: #item_id,
                item_aux_value: #item_aux_value,
                group_index: #group_index,
            }
        }
    });
    creative_tokens(groups.collect(), entries.collect())
}

fn creative_tokens(group_tokens: Vec<TokenStream>, entry_tokens: Vec<TokenStream>) -> TokenStream {
    let groups_len = group_tokens.len();
    let entries_len = entry_tokens.len();
    quote! {
        #[derive(Clone, Copy)]
        pub struct CreativeGroup {
            pub category: i32,
            pub name: &'static str,
            pub icon_item_id: i16,
            pub icon_item_aux_value: u32,
        }

        #[derive(Clone, Copy)]
        pub struct CreativeEntry {
            pub item_id: i16,
            pub item_aux_value: u32,
            pub group_index: u32,
        }

        pub const CREATIVE_GROUPS: &[CreativeGroup; #groups_len] = &[
            #(#group_tokens),*
        ];

        pub const CREATIVE_ENTRIES: &[CreativeEntry; #entries_len] = &[
            #(#entry_tokens),*
        ];
    }
}
