use std::{collections::BTreeMap, fs};

use heck::ToShoutySnakeCase;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

pub fn build() -> TokenStream {
    let blocks: BTreeMap<String, String> =
        serde_json::from_str(&fs::read_to_string("../../assets/infested_blocks.json").unwrap())
            .expect("Failed to parse infested_blocks.json");
    let block_id = |name: &String| format_ident!("{}", name.to_shouty_snake_case());
    let infested: Vec<_> = blocks.keys().map(block_id).collect();
    let hosts: Vec<_> = blocks.values().map(block_id).collect();

    quote! {
        use crate::BlockId;

        impl BlockId {
            pub const INFESTED_BLOCKS: &'static [Self] = &[#(Self::#infested),*];

            #[must_use]
            pub const fn infested_by_host(self) -> Option<Self> {
                match self {
                    #(Self::#hosts => Some(Self::#infested),)*
                    _ => None,
                }
            }

            #[must_use]
            pub const fn host_by_infested(self) -> Option<Self> {
                match self {
                    #(Self::#infested => Some(Self::#hosts),)*
                    _ => None,
                }
            }
        }
    }
}
