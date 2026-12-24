use crate::assets::{embedded_packs, files_in, read_json, subdirs};
use crate::layout;
use crate::names;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use proc_macro2::{Literal, TokenStream};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use quote::{format_ident, quote};
use rayon::prelude::*;
use serde::Deserialize;

use crate::worldgen::structure_nbt::{TemplateNbt, double_triple, int_triple, palette_entry};

const DEFAULT_NAMESPACE: &str = "minecraft";

#[derive(Deserialize)]
struct MinimalBlockAssets {
    blocks: Vec<MinimalBlock>,
}

#[derive(Deserialize)]
struct MinimalBlock {
    name: String,
    properties: Vec<i32>,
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

/// Position of a palette entry in the states of its block.
///
/// The server derives the name and the properties of the entry from the state, so this fails for
/// an entry that would come out differently.
fn state_offset(
    block: &MinimalBlock,
    prop_map: &BTreeMap<i32, MinimalProperty>,
    entry: &ParsedPaletteEntry,
) -> u16 {
    let ParsedPaletteEntry { name, properties } = entry;
    assert_eq!(
        block.properties.len(),
        properties.len(),
        "{name} has properties {properties:?} in a structure"
    );
    let mut offset = 0;
    for ((key, value), hash) in properties.iter().zip(&block.properties) {
        let property = &prop_map[hash];
        assert_eq!(
            *key, property.serialized_name,
            "unexpected property of {name}"
        );
        let (count, index) = match &property.property_type {
            MinimalPropertyType::Boolean => (2, ["true", "false"].iter().position(|v| v == value)),
            MinimalPropertyType::Int { min, max } => (
                usize::from(max - min) + 1,
                (*min..=*max).position(|v| v.to_string() == *value),
            ),
            MinimalPropertyType::Enum { values } => {
                (values.len(), values.iter().position(|v| v == value))
            }
        };
        let index = index.unwrap_or_else(|| panic!("{name} has no state with {key}={value}"));
        offset = offset * count + index;
    }
    u16::try_from(offset).expect("a block has less than 65536 states")
}

/// Combines blocks of the same state that follow each other along the z axis, which is the order
/// of the blocks in the files. The rows are `[x, y, z, palette index, length]`.
fn block_runs(blocks: &[[u8; 4]]) -> Vec<[u8; 5]> {
    let mut runs: Vec<[u8; 5]> = Vec::new();
    for &[x, y, z, state] in blocks {
        match runs.last_mut() {
            Some([rx, ry, rz, run_state, length])
                if (*rx, *ry, *run_state) == (x, y, state)
                    && u16::from(*rz) + u16::from(*length) == u16::from(z)
                    && *length < u8::MAX =>
            {
                *length += 1;
            }
            _ => runs.push([x, y, z, state, 1]),
        }
    }
    runs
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
    resource_id: String,
    bare_id: String,
    is_default: bool,
    size: [i32; 3],
    author: String,
    palettes: Vec<Vec<ParsedPaletteEntry>>,
    blocks: Vec<[u8; 4]>,
    block_entities: Vec<ParsedBlockEntity>,
    entities: Vec<ParsedEntity>,
}

fn parse_palette_entry(entry: &NbtCompound) -> ParsedPaletteEntry {
    let (name, properties) = palette_entry(entry);
    let mut properties: Vec<(String, String)> = properties
        .map(|properties| {
            properties
                .child_tags
                .iter()
                .map(|(key, value)| match value {
                    NbtTag::String(value) => (key.to_string(), value.to_string()),
                    other => panic!("block state property {key} is not a string: {other:?}"),
                })
                .collect()
        })
        .unwrap_or_default();
    properties.sort_by(|a, b| a.0.cmp(&b.0));
    ParsedPaletteEntry {
        name: name.to_owned(),
        properties,
    }
}

fn parse_template(
    resource_id: String,
    bare_id: String,
    is_default: bool,
    path: &Path,
) -> ParsedStructureTemplate {
    let template = TemplateNbt::read(path);
    let palettes = template
        .palettes()
        .into_iter()
        .map(|palette| palette.into_iter().map(parse_palette_entry).collect())
        .collect();

    let mut blocks = Vec::new();
    let mut block_entities = Vec::new();
    for block in template.blocks() {
        let pack = |value: i32| u8::try_from(value).expect("block position does not fit into u8");
        let [x, y, z] = block.pos.map(pack);
        let state = u8::try_from(block.state).expect("palette index does not fit into u8");
        blocks.push([x, y, z, state]);
        if let Some(nbt) = block.nbt {
            block_entities.push(ParsedBlockEntity {
                pos: block.pos,
                nbt: pumpkin_nbt::Nbt::from(nbt.clone()).write_unnamed().to_vec(),
            });
        }
    }

    let entities = template
        .entities()
        .map(|entity| {
            let nbt = entity.get_compound("nbt").cloned().unwrap_or_default();
            ParsedEntity {
                pos: double_triple(entity, "pos"),
                block_pos: int_triple(entity, "blockPos"),
                nbt: pumpkin_nbt::Nbt::from(nbt).write_unnamed().to_vec(),
            }
        })
        .collect();

    ParsedStructureTemplate {
        resource_id,
        bare_id,
        is_default,
        size: template.size(),
        author: template.author().to_owned(),
        palettes,
        blocks,
        block_entities,
        entities,
    }
}

pub fn build() -> TokenStream {
    let packs = embedded_packs();
    let mut files: BTreeMap<String, (bool, String, PathBuf)> = BTreeMap::new();
    for (_, path) in &packs {
        for (namespace, namespace_dir) in subdirs(&path.join("data")) {
            let structure_dir = namespace_dir.join("structure");
            if !structure_dir.is_dir() {
                continue;
            }
            for file in files_in(&structure_dir, "nbt") {
                let is_default = namespace == DEFAULT_NAMESPACE;
                let resource_id = format!("{namespace}:{}", file.id);
                files.insert(resource_id, (is_default, file.id, file.path));
            }
        }
    }

    let parsed_templates: Vec<ParsedStructureTemplate> = files
        .into_par_iter()
        .map(|(resource_id, (is_default, bare_id, path))| {
            parse_template(resource_id, bare_id, is_default, &path)
        })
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
    let mut index = BTreeMap::new();

    for tmpl in &parsed_templates {
        let tmpl_ident = format_ident!(
            "{}",
            names::bare(&tmpl.resource_id)
                .replace([':', '/', '.', '-'], "_")
                .to_uppercase()
        );
        let [sx, sy, sz] = tmpl.size;
        let author = &tmpl.author;
        let block_count = tmpl.blocks.len();
        let block_runs = Literal::byte_string(block_runs(&tmpl.blocks).as_flattened());

        let palette_tokens: Vec<TokenStream> = tmpl
            .palettes
            .iter()
            .map(|pal| {
                let entries = layout::rows(pal.iter().map(|entry| {
                    let block = block_map
                        .get(names::bare(&entry.name))
                        .unwrap_or_else(|| panic!("unknown block {} in a structure", entry.name));
                    let offset = state_offset(block, &prop_map, entry);
                    format!(
                        "state(block_ids::{}, {offset}),",
                        names::shouty(&entry.name)
                    )
                }));
                quote! {
                    &[#entries]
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
                block_count: #block_count,
                block_runs: #block_runs,
                block_entities: &[#(#block_entities_tokens),*],
                entities: &[#(#entities_tokens),*],
            };
        });

        let key = if tmpl.is_default {
            &tmpl.bare_id
        } else {
            &tmpl.resource_id
        };
        let duplicate = index.insert(key.as_str(), tmpl_ident);
        assert!(duplicate.is_none(), "duplicate structure {key}");
    }

    let index_len = index.len();
    let index_rows = layout::rows(
        index
            .iter()
            .map(|(key, ident)| format!("({key:?}, &{ident}),")),
    );

    let names: Vec<&str> = parsed_templates
        .iter()
        .map(|t| t.resource_id.as_str())
        .collect();
    let pack_names: Vec<&str> = packs.iter().map(|(name, _)| name.as_str()).collect();

    quote! {
        use crate::block_ids;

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

        /// A block state by its position in the states of its block.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct PaletteState {
            pub block: u16,
            pub offset: u16,
        }

        #[derive(Clone, Copy, Debug)]
        pub struct StaticStructureTemplate {
            pub size: [i32; 3],
            pub author: &'static str,
            pub palettes: &'static [&'static [PaletteState]],
            pub block_count: usize,
            /// See [`Self::blocks`].
            block_runs: &'static [u8],
            pub block_entities: &'static [StaticBlockEntity],
            pub entities: &'static [StaticEntity],
        }

        impl StaticStructureTemplate {
            /// The position and the palette index of every block.
            pub fn blocks(&self) -> impl Iterator<Item = ([u8; 3], u8)> {
                // A run is `[x, y, z, palette index, length]` and continues along the z axis.
                let runs = self.block_runs.as_chunks::<5>().0;
                runs.iter().flat_map(|&[x, y, z, state, length]| {
                    (0..length).map(move |offset| ([x, y, z + offset], state))
                })
            }
        }

        const fn state(block: u16, offset: u16) -> PaletteState {
            PaletteState { block, offset }
        }

        #(#definitions)*

        /// Sorted by id, without the default namespace.
        static TEMPLATE_INDEX: [(&str, &StaticStructureTemplate); #index_len] = [#index_rows];

        #[must_use]
        pub fn get_structure_template(path: &str) -> Option<&'static StaticStructureTemplate> {
            let path = path.strip_prefix("minecraft:").unwrap_or(path);
            TEMPLATE_INDEX
                .binary_search_by_key(&path, |&(key, _)| key)
                .ok()
                .map(|i| TEMPLATE_INDEX[i].1)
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
