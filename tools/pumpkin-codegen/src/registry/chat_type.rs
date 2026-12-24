use crate::assets::read_data_dir;
use crate::registry::registry_enum::RegistryEnum;
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use serde::Deserialize;

#[derive(Deserialize)]
struct ChatTypeJson {
    chat: ChatFormatJson,
}

#[derive(Deserialize)]
struct ChatFormatJson {
    translation_key: String,
}

pub fn build() -> TokenStream {
    let chat_types: BTreeMap<String, ChatTypeJson> = read_data_dir("chat_type");
    RegistryEnum::new("ChatType", "chat type", &chat_types)
        .str_getter(
            "asset_id",
            "Returns the fully-qualified asset id of the chat type.",
            |name, _| format!("minecraft:{name}"),
        )
        .str_getter(
            "translation_key",
            "Returns the translation key for formatting chat messages of this type.",
            |_, json| json.chat.translation_key.clone(),
        )
        .build()
}
