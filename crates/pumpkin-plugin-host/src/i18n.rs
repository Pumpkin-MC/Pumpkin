use pumpkin_macros::api;
use pumpkin_util::translation::{add_translation_file, get_translation};

pub const API_SINCE: &str = "0.1.0";

#[api(import = "common", name = "locale", structural)]
pub type Locale = pumpkin_util::translation::Locale;

/// Looks up a key such as `shop:welcome` without regard to case. If the
/// requested locale has no translation, tries US English and then returns
/// the lowercased key.
#[api]
#[must_use]
pub fn translate(key: &str, locale: Locale) -> String {
    get_translation(key, locale)
}

/// Adds translations to the server-wide table for one locale.
///
/// For example,
/// loading `{"welcome":"Hallo"}` under `shop` sets `shop:welcome`.
/// Existing keys in that locale are replaced. Invalid JSON or values other
/// than strings leave the table unchanged.
#[api]
pub fn load_translations(namespace: String, json: String, locale: Locale) {
    add_translation_file(namespace, json, locale);
}
