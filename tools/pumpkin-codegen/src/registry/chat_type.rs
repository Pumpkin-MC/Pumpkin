use crate::assets::read_data_dir;
use crate::registry::registry_enum::RegistryEnum;
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use serde::Deserialize;

// `narration` is left out because no generator reads it, `registry.rs` copies the whole JSON.
// Once one does, add it as a required field like in vanilla, not as an `Option`.
#[derive(Deserialize)]
pub struct ChatTypeJson {
    chat: ChatFormatJson,
}

#[derive(Deserialize)]
struct ChatFormatJson {
    translation_key: String,
}

/// Reads the chat types, also for the ids in `message_type.rs`.
pub fn load() -> BTreeMap<String, ChatTypeJson> {
    let chat_types = read_data_dir("chat_type");
    assert!(!chat_types.is_empty(), "the chat type registry is empty");
    chat_types
}

pub fn build() -> TokenStream {
    let chat_types = load();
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
