use crate::assets::read_json;
use crate::names;

use proc_macro2::TokenStream;
use quote::quote;

/// Generates the `TokenStream` for the `ChunkStatus` enum with serde rename attributes.
pub fn build() -> TokenStream {
    let chunk_status: Vec<String> = read_json("chunk_status.json");
    let variants: Vec<TokenStream> = chunk_status
        .into_iter()
        .map(|status| {
            let full_name = format!("minecraft:{status}");
            let name = names::pascal(&status);

            quote! {
                #[serde(rename = #full_name)]
                #name,
            }
        })
        .collect();
    quote! {
        use serde::{Deserialize, Serialize};

        #[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
        pub enum ChunkStatus {
            #(#variants)*
        }
    }
}
