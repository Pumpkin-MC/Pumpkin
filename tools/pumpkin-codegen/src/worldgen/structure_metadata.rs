use super::structure_nbt::{TemplateNbt, palette_entry};
use crate::assets::{files_in, vanilla_data_dir};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use rayon::prelude::*;
use std::path::Path;

struct ParsedJigsaw {
    pos: [i32; 3],
    name: String,
    target: String,
    pool: String,
    final_state: String,
    joint: String,
    facing: String,
    up: String,
    selection_priority: i32,
    placement_priority: i32,
}

struct ParsedTemplate {
    id: String,
    const_name: String,
    size: [i32; 3],
    jigsaws: Vec<ParsedJigsaw>,
}

fn parse_template(id: String, path: &Path) -> ParsedTemplate {
    let template = TemplateNbt::read(path);
    // Every palette of a template places its jigsaws the same way.
    let orientations: Vec<Option<(String, String)>> = template.palettes()[0]
        .iter()
        .map(|entry| {
            let (block, properties) = palette_entry(entry);
            (block == "minecraft:jigsaw").then(|| {
                let orientation = properties
                    .and_then(|properties| properties.get_string("orientation"))
                    .expect("jigsaw without orientation");
                let (facing, up) = orientation
                    .split_once('_')
                    .expect("jigsaw orientation is not <facing>_<up>");
                (facing.to_owned(), up.to_owned())
            })
        })
        .collect();

    let jigsaws = template
        .blocks()
        .filter_map(|block| {
            let (facing, up) = orientations[block.state].clone()?;
            let nbt = block.nbt.expect("jigsaw without block entity data");
            let string = |key| nbt.get_string(key).unwrap_or_default().to_owned();
            let int = |key| nbt.get_int(key).unwrap_or(0);
            Some(ParsedJigsaw {
                pos: block.pos,
                name: string("name"),
                target: string("target"),
                pool: string("pool"),
                final_state: string("final_state"),
                joint: string("joint"),
                facing,
                up,
                selection_priority: int("selection_priority"),
                placement_priority: int("placement_priority"),
            })
        })
        .collect();

    ParsedTemplate {
        const_name: id.to_uppercase().replace(['/', '-', ':', '.'], "_"),
        size: template.size(),
        jigsaws,
        id,
    }
}

fn direction_to_tokens(dir: &str) -> TokenStream {
    match dir {
        "down" => quote!(pumpkin_util::BlockDirection::Down),
        "up" => quote!(pumpkin_util::BlockDirection::Up),
        "north" => quote!(pumpkin_util::BlockDirection::North),
        "south" => quote!(pumpkin_util::BlockDirection::South),
        "west" => quote!(pumpkin_util::BlockDirection::West),
        "east" => quote!(pumpkin_util::BlockDirection::East),
        other => panic!("unknown jigsaw direction {other}"),
    }
}

fn joint_to_tokens(joint: &str) -> TokenStream {
    match joint {
        "aligned" => quote!(StaticJigsawJointType::Aligned),
        "rollable" => quote!(StaticJigsawJointType::Rollable),
        other => panic!("unknown jigsaw joint {other:?}"),
    }
}

pub fn build() -> TokenStream {
    let parsed_templates: Vec<ParsedTemplate> =
        files_in(&vanilla_data_dir().join("structure"), "nbt")
            .into_par_iter()
            .map(|file| parse_template(file.id, &file.path))
            .collect();

    let mut constants = Vec::new();
    let mut by_id_entries = Vec::new();
    let mut all_names = Vec::new();

    for tmpl in &parsed_templates {
        let const_ident = format_ident!("{}", tmpl.const_name);
        let id_str = &tmpl.id;
        let full_id = format!("minecraft:{id_str}");
        let [sx, sy, sz] = tmpl.size;

        let jigsaw_tokens: Vec<TokenStream> = tmpl
            .jigsaws
            .iter()
            .map(|j| {
                let [jx, jy, jz] = j.pos;
                let j_name = &j.name;
                let j_target = &j.target;
                let j_pool = &j.pool;
                let j_final_state = &j.final_state;
                let j_joint = joint_to_tokens(&j.joint);
                let j_facing = direction_to_tokens(&j.facing);
                let j_up = direction_to_tokens(&j.up);
                let j_sel = j.selection_priority;
                let j_place = j.placement_priority;

                quote! {
                    StaticJigsawBlock {
                        pos: [#jx, #jy, #jz],
                        name: #j_name,
                        target: #j_target,
                        pool: #j_pool,
                        final_state: #j_final_state,
                        joint: #j_joint,
                        facing: #j_facing,
                        up: #j_up,
                        selection_priority: #j_sel,
                        placement_priority: #j_place,
                    }
                }
            })
            .collect();

        constants.push(quote! {
            pub const #const_ident: StaticStructureMetadata = StaticStructureMetadata {
                size: [#sx, #sy, #sz],
                jigsaws: &[#(#jigsaw_tokens),*],
            };
        });

        by_id_entries.push(quote! {
            #id_str => &StaticStructureMetadataList::#const_ident,
        });

        all_names.push(full_id);
    }

    quote! {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
        pub enum StaticJigsawJointType {
            #[default]
            Rollable,
            Aligned,
        }

        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct StaticJigsawBlock {
            pub pos: [i32; 3],
            pub name: &'static str,
            pub target: &'static str,
            pub pool: &'static str,
            pub final_state: &'static str,
            pub joint: StaticJigsawJointType,
            pub facing: pumpkin_util::BlockDirection,
            pub up: pumpkin_util::BlockDirection,
            pub selection_priority: i32,
            pub placement_priority: i32,
        }

        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct StaticStructureMetadata {
            pub size: [i32; 3],
            pub jigsaws: &'static [StaticJigsawBlock],
        }

        pub struct StaticStructureMetadataList;

        static STRUCTURE_METADATA_BY_ID: phf::Map<&'static str, &'static StaticStructureMetadata> = phf::phf_map! {
            #(#by_id_entries)*
        };

        impl StaticStructureMetadataList {
            #(#constants)*

            #[must_use]
            pub fn get(id: &str) -> Option<&'static StaticStructureMetadata> {
                let key = id.strip_prefix("minecraft:").unwrap_or(id);
                STRUCTURE_METADATA_BY_ID.get(key).copied()
            }

            #[must_use]
            pub const fn all_names() -> &'static [&'static str] {
                &[
                    #(#all_names),*
                ]
            }
        }
    }
}
