//! Conversions from vanilla resource ids to the identifiers used by the generated code.

use heck::{ToPascalCase, ToShoutySnakeCase};
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};

/// Removes the `minecraft:` namespace, if there is one.
pub fn bare(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// `minecraft:warm_ocean` -> `WarmOcean`
pub fn pascal(id: &str) -> Ident {
    format_ident!("{}", bare(id).to_pascal_case())
}

/// `minecraft:warm_ocean` -> `WARM_OCEAN`
pub fn shouty(id: &str) -> Ident {
    format_ident!("{}", bare(id).to_shouty_snake_case())
}

/// `minecraft:entity.cow.ambient` -> `EntityCowAmbient`, a variant of `Sound`
pub fn sound(id: &str) -> Ident {
    pascal(&id.replace('.', "_"))
}

/// The constant of a tag in the `crate::world::tag` module of its registry.
/// `#minecraft:is_ocean` -> `MINECRAFT_IS_OCEAN`
pub fn tag(tag: &str) -> Ident {
    let tag = tag.strip_prefix('#').unwrap_or(tag);
    format_ident!("{}", tag.replace([':', '/'], "_").to_uppercase())
}

/// `Some(value)` or `None` as tokens.
pub fn option(value: Option<impl quote::ToTokens>) -> TokenStream {
    value.map_or_else(|| quote! { None }, |value| quote! { Some(#value) })
}

/// The names as a comma separated list of enum variants.
pub fn variants(names: &[String]) -> TokenStream {
    let names = names.iter().map(|name| pascal(name));
    quote! { #(#names,)* }
}
