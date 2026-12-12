use std::fs;

use proc_macro2::TokenStream;
use quote::quote;
use serde::Deserialize;

#[derive(Deserialize)]
struct GameVersion {
    id: String,
    name: String,
    world_version: i32,
    series: String,
    protocol_version: i32,
    stable: bool,
    data_pack_major: i32,
    data_pack_minor: i32,
    resource_pack_major: i32,
    resource_pack_minor: i32,
}

pub fn build() -> TokenStream {
    let version: GameVersion =
        serde_json::from_str(&fs::read_to_string("../../assets/game_version.json").unwrap())
            .expect("Failed to parse game_version.json");
    let GameVersion {
        id,
        name,
        world_version,
        series,
        protocol_version,
        stable,
        data_pack_major,
        data_pack_minor,
        resource_pack_major,
        resource_pack_minor,
    } = version;

    quote! {
        pub const ID: &str = #id;
        pub const NAME: &str = #name;
        pub const WORLD_VERSION: i32 = #world_version;
        pub const SERIES: &str = #series;
        pub const PROTOCOL_VERSION: i32 = #protocol_version;
        pub const STABLE: bool = #stable;
        pub const DATA_PACK_FORMAT_MAJOR: i32 = #data_pack_major;
        pub const DATA_PACK_FORMAT_MINOR: i32 = #data_pack_minor;
        pub const RESOURCE_PACK_FORMAT_MAJOR: i32 = #resource_pack_major;
        pub const RESOURCE_PACK_FORMAT_MINOR: i32 = #resource_pack_minor;
    }
}
