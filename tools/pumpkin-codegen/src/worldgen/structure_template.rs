use super::structure_nbt::{TemplateNbt, double_triple, int_triple, palette_entry};
use crate::assets::{PackResource, embedded_packs, pack_resources, read_json};
use crate::names;
use std::collections::BTreeMap;

use proc_macro2::{Literal, TokenStream};
use pumpkin_nbt::{Nbt, compound::NbtCompound, tag::NbtTag};
use quote::{format_ident, quote};
use rayon::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct MinimalBlockAssets {
    blocks: Vec<MinimalBlock>,
}

#[derive(Deserialize)]
struct MinimalBlock {
    name: String,
    default_state_id: u16,
    properties: Vec<i32>,
    states: Vec<MinimalBlockState>,
}

#[derive(Deserialize)]
struct MinimalBlockState {
    id: u16,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum MinimalPropertyType {
    #[serde(rename = "boolean")]
    Boolean,
    #[serde(rename = "int")]
    Int { min: u8, max: u8 },
    #[serde(rename = "enum")]
    Enum { values: Vec<String> },
}

#[derive(Deserialize)]
struct MinimalProperty {
    hash_key: i32,
    serialized_name: String,
    #[serde(flatten)]
    property_type: MinimalPropertyType,
}

fn resolve_state_id(
    block_map: &BTreeMap<String, MinimalBlock>,
    prop_map: &BTreeMap<i32, MinimalProperty>,
    name: &str,
    properties: &[(String, String)],
) -> u16 {
    let Some(block) = block_map.get(names::bare(name)) else {
        panic!("Unknown block in structure template: {name}");
    };
    if block.properties.is_empty() || properties.is_empty() {
        return block.default_state_id;
    }

    let min_state_id = block.states[0].id;
    let mut default_idx = block.default_state_id - min_state_id;
    let mut curr = 0u16;
    let mut mul = 1u16;

    for &prop_hash in block.properties.iter().rev() {
        let prop = &prop_map[&prop_hash];
        let count = match &prop.property_type {
            MinimalPropertyType::Boolean => 2,
            MinimalPropertyType::Int { min, max } => u16::from(*max - *min + 1),
            MinimalPropertyType::Enum { values } => values.len() as u16,
        };
        let default_val_idx = default_idx % count;
        default_idx /= count;

        let val_idx =
            if let Some((_, v)) = properties.iter().find(|(k, _)| *k == prop.serialized_name) {
                let invalid = || panic!("{name} has no state with {}={v}", prop.serialized_name);
                match &prop.property_type {
                    MinimalPropertyType::Boolean => match v.as_str() {
                        "true" => 0,
                        "false" => 1,
                        _ => invalid(),
                    },
                    MinimalPropertyType::Int { min, max } => v
                        .parse::<u8>()
                        .ok()
                        .filter(|&n| n >= *min && n <= *max)
                        .map_or_else(invalid, |n| u16::from(n - *min)),
                    MinimalPropertyType::Enum { values } => values
                        .iter()
                        .position(|s| s == v)
                        .map_or_else(invalid, |idx| idx as u16),
                }
            } else {
                default_val_idx
            };

        curr += val_idx * mul;
        mul *= count;
    }

    block.states[curr as usize].id
}

struct ParsedPaletteEntry {
    name: String,
    properties: Vec<(String, String)>,
}

struct ParsedBlockEntity {
    pos: [i32; 3],
    nbt: Vec<u8>,
}

struct ParsedEntity {
    pos: [f64; 3],
    block_pos: [i32; 3],
    nbt: Vec<u8>,
}

struct ParsedStructureTemplate {
    resource: PackResource,
    size: [i32; 3],
    author: String,
    palettes: Vec<Vec<ParsedPaletteEntry>>,
    packed_blocks: Vec<u8>,
    block_entities: Vec<ParsedBlockEntity>,
    entities: Vec<ParsedEntity>,
}

fn parse_palette_entry(entry: &NbtCompound) -> ParsedPaletteEntry {
    let (name, properties) = palette_entry(entry);
    let mut properties: Vec<(String, String)> = properties
        .into_iter()
        .flat_map(|properties| &properties.child_tags)
        .map(|(key, value)| match value {
            NbtTag::String(value) => (key.to_string(), value.to_string()),
            other => panic!("block state property {key} is not a string: {other:?}"),
        })
        .collect();
    properties.sort_by(|a, b| a.0.cmp(&b.0));
    ParsedPaletteEntry {
        name: name.to_owned(),
        properties,
    }
}

fn nbt_bytes(nbt: NbtCompound) -> Vec<u8> {
    Nbt::from(nbt).write_unnamed().to_vec()
}

fn parse_template(resource: PackResource) -> ParsedStructureTemplate {
    let template = TemplateNbt::read(&resource.path);
    let palettes = template
        .palettes()
        .into_iter()
        .map(|palette| palette.into_iter().map(parse_palette_entry).collect())
        .collect();

    let mut packed_blocks = Vec::new();
    let mut block_entities = Vec::new();
    for block in template.blocks() {
        let pack = |value: i32| u8::try_from(value).expect("block position does not fit into u8");
        packed_blocks.extend(block.pos.map(pack));
        packed_blocks.push(u8::try_from(block.state).expect("palette index does not fit into u8"));
        if let Some(nbt) = block.nbt {
            block_entities.push(ParsedBlockEntity {
                pos: block.pos,
                nbt: nbt_bytes(nbt.clone()),
            });
        }
    }

    let entities = template
        .entities()
        .map(|entity| ParsedEntity {
            pos: double_triple(entity, "pos"),
            block_pos: int_triple(entity, "blockPos"),
            nbt: nbt_bytes(entity.get_compound("nbt").cloned().unwrap_or_default()),
        })
        .collect();

    ParsedStructureTemplate {
        size: template.size(),
        author: template.author().to_owned(),
        palettes,
        packed_blocks,
        block_entities,
        entities,
        resource,
    }
}

pub fn build() -> TokenStream {
    let packs = embedded_packs();
    let parsed_templates: Vec<ParsedStructureTemplate> = pack_resources(&packs, "structure", "nbt")
        .into_par_iter()
        .map(parse_template)
        .collect();

    let blocks_assets: MinimalBlockAssets = read_json("blocks.json");
    let block_map: BTreeMap<String, MinimalBlock> = blocks_assets
        .blocks
        .into_iter()
        .map(|b| (b.name.clone(), b))
        .collect();

    let generated_properties: Vec<MinimalProperty> = read_json("properties.json");
    let prop_map: BTreeMap<i32, MinimalProperty> = generated_properties
        .into_iter()
        .map(|p| (p.hash_key, p))
        .collect();

    let mut definitions = Vec::with_capacity(parsed_templates.len());
    let mut const_refs = Vec::with_capacity(parsed_templates.len());
    let mut index: Vec<(&str, usize)> = Vec::with_capacity(parsed_templates.len() * 2);

    for (i, tmpl) in parsed_templates.iter().enumerate() {
        let tmpl_ident = format_ident!("TEMPLATE_{}", i);
        let [sx, sy, sz] = tmpl.size;
        let author = &tmpl.author;
        let packed_blocks_lit = Literal::byte_string(&tmpl.packed_blocks);

        let palette_tokens: Vec<TokenStream> = tmpl
            .palettes
            .iter()
            .map(|pal| {
                let entries: Vec<TokenStream> = pal
                    .iter()
                    .map(|entry| {
                        let name = &entry.name;
                        let state_id =
                            resolve_state_id(&block_map, &prop_map, name, &entry.properties);
                        let props: Vec<TokenStream> = entry
                            .properties
                            .iter()
                            .map(|(k, v)| crate::processor_list::prop_tokens(k, v))
                            .collect();
                        quote! {
                            StaticPaletteEntry {
                                name: #name,
                                properties: &[#(#props),*],
                                state_id: crate::BlockStateId::new_or_air(#state_id),
                            }
                        }
                    })
                    .collect();
                quote! {
                    &[#(#entries),*]
                }
            })
            .collect();

        let block_entities_tokens: Vec<TokenStream> = tmpl
            .block_entities
            .iter()
            .map(|be| {
                let [x, y, z] = be.pos;
                let nbt_lit = Literal::byte_string(&be.nbt);
                quote! {
                    StaticBlockEntity {
                        pos: [#x, #y, #z],
                        nbt: #nbt_lit,
                    }
                }
            })
            .collect();

        let entities_tokens: Vec<TokenStream> = tmpl
            .entities
            .iter()
            .map(|e| {
                let [x, y, z] = e.pos;
                let [bx, by, bz] = e.block_pos;
                let nbt_lit = Literal::byte_string(&e.nbt);
                quote! {
                    StaticEntity {
                        pos: [#x, #y, #z],
                        block_pos: [#bx, #by, #bz],
                        nbt: #nbt_lit,
                    }
                }
            })
            .collect();

        definitions.push(quote! {
            static #tmpl_ident: StaticStructureTemplate = StaticStructureTemplate {
                size: [#sx, #sy, #sz],
                author: #author,
                palettes: &[#(#palette_tokens),*],
                packed_blocks: #packed_blocks_lit,
                block_entities: &[#(#block_entities_tokens),*],
                entities: &[#(#entities_tokens),*],
            };
        });

        const_refs.push(quote! { &#tmpl_ident });

        index.push((&tmpl.resource.id, i));
        if let Some(bare_id) = &tmpl.resource.bare_id {
            index.push((bare_id, i));
        }
    }

    index.sort_by_key(|&(key, _)| key);
    let index_len = index.len();
    let data_len = parsed_templates.len();
    let index_rows = index.iter().map(|(key, i)| quote! { (#key, #i) });

    let names: Vec<&str> = parsed_templates
        .iter()
        .map(|t| t.resource.id.as_str())
        .collect();
    let pack_names = packs.iter().map(|(name, _)| name);

    quote! {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct StaticPaletteEntry {
            pub name: &'static str,
            pub properties: &'static [crate::block_properties::Property],
            pub state_id: crate::BlockStateId,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct StaticBlockEntity {
            pub pos: [i32; 3],
            pub nbt: &'static [u8],
        }

        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct StaticEntity {
            pub pos: [f64; 3],
            pub block_pos: [i32; 3],
            pub nbt: &'static [u8],
        }

        #[derive(Clone, Copy, Debug)]
        pub struct StaticStructureTemplate {
            pub size: [i32; 3],
            pub author: &'static str,
            pub palettes: &'static [&'static [StaticPaletteEntry]],
            pub packed_blocks: &'static [u8],
            pub block_entities: &'static [StaticBlockEntity],
            pub entities: &'static [StaticEntity],
        }

        #(#definitions)*

        static TEMPLATES: [&StaticStructureTemplate; #data_len] = [
            #(#const_refs),*
        ];

        static TEMPLATE_INDEX: [(&str, usize); #index_len] = [
            #(#index_rows),*
        ];

        #[must_use]
        pub fn get_structure_template(path: &str) -> Option<&'static StaticStructureTemplate> {
            TEMPLATE_INDEX
                .binary_search_by_key(&path, |&(key, _)| key)
                .ok()
                .map(|i| TEMPLATES[TEMPLATE_INDEX[i].1])
        }

        #[must_use]
        #[allow(clippy::too_many_lines, clippy::large_stack_arrays)]
        pub const fn all_template_names() -> &'static [&'static str] {
            &[
                #( #names ),*
            ]
        }

        #[must_use]
        #[allow(clippy::too_many_lines, clippy::large_stack_arrays)]
        pub const fn all_embedded_datapack_names() -> &'static [&'static str] {
            &[
                #( #pack_names ),*
            ]
        }
    }
}
