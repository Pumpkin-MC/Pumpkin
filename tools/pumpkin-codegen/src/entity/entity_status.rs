use crate::assets::read_json;
use crate::names;
use std::collections::BTreeMap;

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::LitInt;

/// Generates the `TokenStream` for the `EntityStatus` enum with `u8` discriminants.
pub fn build() -> TokenStream {
    let events: BTreeMap<String, u8> = read_json("entity_statuses.json");
    let variants: Vec<TokenStream> = events
        .into_iter()
        .map(|(event_name, id)| {
            let name = names::pascal(&event_name);
            let id_lit = LitInt::new(&id.to_string(), Span::call_site());

            quote! {
                #name = #id_lit
            }
        })
        .collect();
    quote! {
        #[repr(u8)]
        pub enum EntityStatus {
            #(#variants),*
        }
    }
}
