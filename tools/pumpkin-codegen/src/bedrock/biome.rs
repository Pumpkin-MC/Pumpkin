use crate::assets::read_bytes;
use std::io::Cursor;

use proc_macro2::TokenStream;
use pumpkin_nbt::{NbtCompound, nbt_compress::read_gzip_compound_tag, tag::NbtTag};
use quote::quote;

fn list<'a>(compound: &'a NbtCompound, key: &str) -> &'a [NbtTag] {
    compound
        .get_list(key)
        .unwrap_or_else(|| panic!("biome_definitions.nbt has no list {key}"))
}

/// Indices are unsigned, but NBT only has signed shorts. Vanilla biomes have the id -1.
fn index(tag: &NbtTag) -> u16 {
    match tag {
        NbtTag::Short(value) => value.cast_unsigned(),
        other => panic!("expected an index in biome_definitions.nbt, found {other:?}"),
    }
}

fn biome_tokens(biome: &NbtTag) -> TokenStream {
    let biome = biome.extract_compound().expect("biome is not a compound");
    let name = index(biome.get("index").expect("biome without a name"));
    let data = biome.get_compound("data").expect("biome without data");

    // TODO: `chunkGenData` has no generator because the file does not contain it.
    let fields = data
        .child_tags
        .iter()
        .map(|(key, value)| match (&**key, value) {
            ("id", id) => {
                let id = index(id);
                quote! { id: #id }
            }
            ("temperature", NbtTag::Float(value)) => quote! { temperature: #value },
            ("downfall", NbtTag::Float(value)) => quote! { downfall: #value },
            ("foliageSnow", NbtTag::Float(value)) => quote! { foliage_snow: #value },
            ("depth", NbtTag::Float(value)) => quote! { depth: #value },
            ("scale", NbtTag::Float(value)) => quote! { scale: #value },
            ("mapWaterColorARGB", NbtTag::Int(value)) => quote! { map_water_color_argb: #value },
            ("rain", NbtTag::Byte(value)) => {
                let rain = *value != 0;
                quote! { rain: #rain }
            }
            ("tags", NbtTag::Compound(tags)) => {
                let tags = list(tags, "tags").iter().map(index);
                quote! { tags: &[#(#tags),*] }
            }
            (key, value) => panic!("unexpected biome data {key}: {value:?}"),
        });
    quote! { (#name, BiomeDefinitionData { #(#fields),* }) }
}

pub fn build() -> TokenStream {
    let root = read_gzip_compound_tag(Cursor::new(read_bytes("bedrock/biome_definitions.nbt")))
        .expect("Failed to parse bedrock/biome_definitions.nbt");

    let biomes: Vec<_> = list(&root, "biomeData").iter().map(biome_tokens).collect();
    assert!(!biomes.is_empty(), "biome_definitions.nbt has no biomes");
    let strings = list(&root, "biomeStringList")
        .iter()
        .map(|string| string.extract_string().expect("invalid biome string"));

    quote! {
        pub struct BiomeDefinitionList {
            /// The biomes by the index of their name in `string_list`.
            pub map_of_biome_names_to_data: &'static [(u16, BiomeDefinitionData)],
            pub string_list: &'static [&'static str],
        }

        pub struct BiomeDefinitionData {
            pub id: u16,
            pub temperature: f32,
            pub downfall: f32,
            pub foliage_snow: f32,
            pub depth: f32,
            pub scale: f32,
            pub map_water_color_argb: i32,
            pub rain: bool,
            /// Indices into the `string_list`.
            pub tags: &'static [u16],
        }

        pub static BIOME_DEFINITIONS: BiomeDefinitionList = BiomeDefinitionList {
            map_of_biome_names_to_data: &[#(#biomes),*],
            string_list: &[#(#strings),*],
        };
    }
}
