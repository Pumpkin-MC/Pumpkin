use std::fs;

use heck::{ToPascalCase, ToShoutySnakeCase};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

use crate::array_to_tokenstream;

#[derive(serde::Deserialize)]
struct Field {
    name: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(serde::Deserialize)]
struct ParticleOptions {
    name: String,
    fields: Vec<Field>,
    default_options: Option<Vec<u8>>,
    #[serde(default)]
    block_colors: std::collections::BTreeMap<String, Vec<i32>>,
}

/// Generates the `TokenStream` for the `Particle` enum and its `from_name`/`to_name` methods.
pub fn build() -> TokenStream {
    let particle: Vec<String> =
        serde_json::from_str(&fs::read_to_string("../../assets/particles.json").unwrap())
            .expect("Failed to parse particles.json");
    let options: Vec<ParticleOptions> =
        serde_json::from_str(&fs::read_to_string("../../assets/particle_options.json").unwrap())
            .expect("Failed to parse particle_options.json");
    assert!(
        particle.iter().eq(options.iter().map(|p| &p.name)),
        "Particle registries differ"
    );
    let mut layouts = std::collections::BTreeMap::<_, Vec<_>>::new();
    for p in &options {
        let fields = p
            .fields
            .iter()
            .map(|field| {
                if field.name == "block_state" && field.kind == "var_int" {
                    "BlockState".to_owned()
                } else {
                    field.kind.to_pascal_case()
                }
            })
            .collect::<Vec<_>>();
        layouts
            .entry(fields)
            .or_default()
            .push(format_ident!("{}", p.name.to_pascal_case()));
    }
    let field_types = layouts
        .keys()
        .flatten()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|kind| format_ident!("{kind}"));
    let layouts = layouts.iter().map(|(fields, names)| {
        let fields = fields.iter().map(|kind| format_ident!("{kind}"));
        quote! { #(Self::#names)|* => &[#(ParticleField::#fields),*], }
    });
    let defaults = options.iter().filter_map(|p| {
        let bytes = p.default_options.as_ref()?;
        let name = format_ident!("{}", p.name.to_pascal_case());
        Some(quote! { Self::#name => Some(&[#(#bytes),*]), })
    });
    let colors = options.iter().flat_map(|p| {
        p.block_colors.iter().filter_map(|(block, colors)| {
            let [color] = colors.as_slice() else {
                return None;
            };
            let name = format_ident!(
                "{}_{}_COLOR",
                block.to_shouty_snake_case(),
                p.name.to_shouty_snake_case()
            );
            Some(quote! { pub const #name: i32 = #color; })
        })
    });
    let variants = array_to_tokenstream(&particle);
    let type_from_name = &particle
        .iter()
        .map(|particle| {
            let id = &particle;
            let name = format_ident!("{}", particle.to_pascal_case());

            quote! {
                #id => Some(Self::#name),
            }
        })
        .collect::<TokenStream>();
    let type_to_name = &particle
        .iter()
        .map(|particle| {
            let id = &particle;
            let name = format_ident!("{}", particle.to_pascal_case());

            quote! {
                Self::#name => #id,
            }
        })
        .collect::<TokenStream>();
    let type_from_id = &particle
        .iter()
        .enumerate()
        .map(|(idx, particle)| {
            let idx = idx as u16;
            let name = format_ident!("{}", particle.to_pascal_case());

            quote! {
                #idx => Some(Self::#name),
            }
        })
        .collect::<TokenStream>();
    quote! {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Particle {
            #variants
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum ParticleField {
            #(#field_types),*
        }

        impl Particle {
            #(#colors)*

            #[must_use]
            #[allow(clippy::too_many_lines)]
            pub const fn option_fields(self) -> &'static [ParticleField] {
                match self {
                    #(#layouts)*
                }
            }

            /// Options encoded by the vanilla codec for an empty argument compound.
            #[must_use]
            pub const fn default_options(self) -> Option<&'static [u8]> {
                match self {
                    #(#defaults)*
                    _ if self.option_fields().is_empty() => Some(&[]),
                    _ => None,
                }
            }

            #[doc = r" Try to parse a `Particle` from a resource location string."]
            #[must_use]
            #[allow(clippy::too_many_lines)]
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    #type_from_name
                    _ => None
                }
            }

            #[must_use]
            #[allow(clippy::too_many_lines)]
            pub const fn to_name(&self) -> &'static str {
                match self {
                    #type_to_name
                }
            }

            #[doc = r" Try to parse a `Particle` from an ID."]
            #[must_use]
            #[allow(clippy::too_many_lines)]
            pub const fn from_id(id: u16) -> Option<Self> {
                match id {
                    #type_from_id
                    _ => None,
                }
            }

            #[must_use]
            pub const fn to_id(&self) -> u16 {
                *self as u16
            }
        }
    }
}
