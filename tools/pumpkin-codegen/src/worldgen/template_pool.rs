use crate::assets::read_data_dir;
use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident, quote};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize, Clone)]
pub struct RawTemplatePool {
    pub fallback: String,
    pub elements: Vec<RawWeightedPoolElement>,
}

#[derive(Deserialize, Clone)]
pub struct RawWeightedPoolElement {
    pub element: RawPoolElement,
    pub weight: u32,
}

#[derive(Deserialize, Clone)]
#[serde(tag = "element_type")]
pub enum RawPoolElement {
    #[serde(rename = "minecraft:empty_pool_element")]
    Empty,
    #[serde(rename = "minecraft:single_pool_element")]
    Single {
        location: String,
        processors: RawProcessorList,
        projection: RawProjection,
    },
    #[serde(rename = "minecraft:legacy_single_pool_element")]
    LegacySingle {
        location: String,
        processors: RawProcessorList,
        projection: RawProjection,
    },
    #[serde(rename = "minecraft:list_pool_element")]
    List {
        elements: Vec<RawPoolElement>,
        projection: RawProjection,
    },
    #[serde(rename = "minecraft:feature_pool_element")]
    Feature {
        feature: String,
        projection: RawProjection,
    },
}

#[derive(Deserialize, Clone)]
#[serde(untagged)]
pub enum RawProcessorList {
    Named(String),
    Inline { processors: Vec<serde_json::Value> },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RawProjection {
    Rigid,
    TerrainMatching,
}

impl RawPoolElement {
    fn projection(&self) -> RawProjection {
        match self {
            Self::Empty => RawProjection::Rigid,
            Self::Single { projection, .. }
            | Self::LegacySingle { projection, .. }
            | Self::List { projection, .. }
            | Self::Feature { projection, .. } => *projection,
        }
    }
}

impl ToTokens for RawWeightedPoolElement {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let weight = self.weight;
        let proj = match self.element.projection() {
            RawProjection::Rigid => quote!(TemplatePoolProjection::Rigid),
            RawProjection::TerrainMatching => quote!(TemplatePoolProjection::TerrainMatching),
        };
        let kind = element_to_tokens(&self.element);
        tokens.extend(quote!(
            StaticPoolElement {
                weight: #weight,
                projection: #proj,
                kind: #kind,
            }
        ));
    }
}

fn element_to_tokens(element: &RawPoolElement) -> TokenStream {
    match element {
        RawPoolElement::Empty => quote!(StaticPoolElementKind::Empty),
        RawPoolElement::Single {
            location,
            processors,
            projection: _,
        } => {
            let proc_str = match processors {
                RawProcessorList::Named(s) => s.as_str(),
                RawProcessorList::Inline { processors } => {
                    assert!(processors.is_empty(), "inline processors are not supported");
                    ""
                }
            };
            quote!(StaticPoolElementKind::Single {
                location: #location,
                processors: #proc_str,
                legacy: false,
            })
        }
        RawPoolElement::LegacySingle {
            location,
            processors,
            projection: _,
        } => {
            let proc_str = match processors {
                RawProcessorList::Named(s) => s.as_str(),
                RawProcessorList::Inline { processors } => {
                    assert!(processors.is_empty(), "inline processors are not supported");
                    ""
                }
            };
            quote!(StaticPoolElementKind::Single {
                location: #location,
                processors: #proc_str,
                legacy: true,
            })
        }
        RawPoolElement::List {
            elements,
            projection: _,
        } => {
            let children: Vec<TokenStream> = elements.iter().map(element_to_tokens).collect();
            quote!(StaticPoolElementKind::List(&[#(#children),*]))
        }
        RawPoolElement::Feature {
            feature,
            projection: _,
        } => {
            quote!(StaticPoolElementKind::Feature(#feature))
        }
    }
}

pub fn build() -> TokenStream {
    let pools: BTreeMap<String, RawTemplatePool> = read_data_dir("worldgen/template_pool");

    let mut const_defs = TokenStream::new();
    let mut lookup_arms = TokenStream::new();
    let mut all_names = Vec::new();

    for (name, pool) in &pools {
        let ident_name = name.replace(['/', '-'], "_").to_uppercase();
        let const_name = format_ident!("{}", ident_name);
        let id_str = format!("minecraft:{name}");
        let fallback = &pool.fallback;
        let elements = &pool.elements;

        const_defs.extend(quote!(
            pub const #const_name: StaticTemplatePool = StaticTemplatePool {
                id: #id_str,
                fallback: #fallback,
                elements: &[#(#elements),*],
            };
        ));

        lookup_arms.extend(quote!(
            #name => Some(&Self::#const_name),
        ));

        all_names.push(name.clone());
    }

    let all_names_tokens: Vec<TokenStream> = all_names
        .iter()
        .map(|name| {
            let full = format!("minecraft:{name}");
            quote!(#full)
        })
        .collect();

    quote!(
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum TemplatePoolProjection {
            Rigid,
            TerrainMatching,
        }

        #[derive(Clone, Debug, PartialEq, Eq)]
        pub enum StaticPoolElementKind {
            Empty,
            Single {
                location: &'static str,
                processors: &'static str,
                legacy: bool,
            },
            List(&'static [StaticPoolElementKind]),
            Feature(&'static str),
        }

        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct StaticPoolElement {
            pub weight: u32,
            pub projection: TemplatePoolProjection,
            pub kind: StaticPoolElementKind,
        }

        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct StaticTemplatePool {
            pub id: &'static str,
            pub fallback: &'static str,
            pub elements: &'static [StaticPoolElement],
        }

        impl StaticTemplatePool {
            #const_defs

            #[must_use]
            pub fn get(name: &str) -> Option<&'static Self> {
                let stripped = name.strip_prefix("minecraft:").unwrap_or(name);
                match stripped {
                    #lookup_arms
                    _ => None,
                }
            }

            #[must_use]
            pub const fn all_names() -> &'static [&'static str] {
                &[#(#all_names_tokens),*]
            }
        }

        #[must_use]
        pub fn get_template_pool(name: &str) -> Option<&'static StaticTemplatePool> {
            StaticTemplatePool::get(name)
        }
    )
}
