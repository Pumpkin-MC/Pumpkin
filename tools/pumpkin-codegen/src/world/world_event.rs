use crate::assets::read_json;
use crate::names;
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::quote;

/// Generates the `TokenStream` for the `WorldEvent` enum with `u16` discriminants.
pub fn build() -> TokenStream {
    let events: BTreeMap<String, u16> = read_json("world_event.json");
    let variants: Vec<TokenStream> = events
        .into_iter()
        .map(|(event_name, id)| {
            let name = names::pascal(&event_name);

            quote! {
                #name = #id,
            }
        })
        .collect();

    quote! {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u16)]
        pub enum WorldEvent {
            #(#variants)*
        }
    }
}
