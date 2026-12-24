use crate::assets::read_data_dir;
use crate::names;
use crate::registry::registry_enum::{RegistryEnum, Translation};
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::quote;
use serde::Deserialize;

#[derive(Deserialize)]
struct InstrumentJson {
    description: Option<Translation>,
    range: f32,
    sound_event: String,
    use_duration: f32,
}

pub fn build() -> TokenStream {
    let instruments: BTreeMap<String, InstrumentJson> = read_data_dir("instrument");
    RegistryEnum::new("Instrument", "instrument", &instruments)
        .str_getter(
            "asset_id",
            "Returns the fully-qualified asset id of the instrument.",
            |name, _| format!("minecraft:{name}"),
        )
        .getter(
            "sound",
            "Returns the sound event played by this instrument.",
            quote! { crate::sound::Sound },
            |_, json| {
                let sound = names::sound(&json.sound_event);
                quote! { crate::sound::Sound::#sound }
            },
        )
        .getter(
            "use_duration_seconds",
            "Returns the use duration of the instrument in seconds.",
            quote! { f32 },
            |_, json| {
                let seconds = json.use_duration;
                quote! { #seconds }
            },
        )
        .getter(
            "use_duration_ticks",
            "Returns the use duration of the instrument in game ticks.",
            quote! { u32 },
            |_, json| {
                let ticks = (json.use_duration * 20.0).round() as u32;
                quote! { #ticks }
            },
        )
        .getter(
            "range",
            "Returns the audibility range of the instrument in blocks.",
            quote! { f32 },
            |_, json| {
                let range = json.range;
                quote! { #range }
            },
        )
        .str_getter(
            "translation_key",
            "Returns the translation key describing this instrument.",
            |name, json| {
                json.description
                    .as_ref()
                    .and_then(|description| description.translate.clone())
                    .unwrap_or_else(|| format!("instrument.minecraft.{name}"))
            },
        )
        .build()
}
