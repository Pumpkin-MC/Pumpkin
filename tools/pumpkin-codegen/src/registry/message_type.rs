use crate::assets::data_ids;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};

/// Generates the `TokenStream` for message type `u8` constants from 26.4 datapack, including a synthetic `RAW` variant.
pub fn build() -> TokenStream {
    let chat_types = data_ids("chat_type");

    let mut variants = TokenStream::new();

    for (i, stem) in chat_types.iter().enumerate() {
        let i = i as u8;
        let name = format_ident!("{}", stem.to_uppercase());
        variants.extend([quote! {
            pub const #name: u8 = #i;
        }]);
    }

    let raw_id = chat_types.len() as u8;
    variants.extend([quote! {
        pub const RAW: u8 = #raw_id; // One higher than the highest vanilla id
    }]);

    quote! {
        #variants
    }
}
