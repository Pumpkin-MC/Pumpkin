use std::fs;

use heck::ToPascalCase;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

use crate::array_to_tokenstream;

/// Generates the `TokenStream` for the `WindowType` enum.
pub fn build() -> TokenStream {
    let screens: Vec<String> =
        serde_json::from_str(&fs::read_to_string("../../assets/screens.json").unwrap())
            .expect("Failed to parse screens.json");
    let variants = array_to_tokenstream(&screens);
    let idents: Vec<_> = screens
        .iter()
        .map(|screen| format_ident!("{}", screen.to_pascal_case()))
        .collect();
    let ids = 0..u32::try_from(screens.len()).unwrap();

    quote! {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum WindowType {
            #variants
        }

        impl WindowType {
            /// The window type with `minecraft:menu` registry id `id`.
            #[must_use]
            pub const fn from_id(id: u32) -> Option<Self> {
                match id {
                    #(#ids => Some(Self::#idents),)*
                    _ => None,
                }
            }

            /// The registry key without its `minecraft:` namespace.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    #(Self::#idents => #screens,)*
                }
            }

            #[must_use]
            pub fn from_name(name: &str) -> Option<Self> {
                match name.strip_prefix("minecraft:").unwrap_or(name) {
                    #(#screens => Some(Self::#idents),)*
                    _ => None,
                }
            }
        }
    }
}
