use std::{collections::BTreeMap, fs};

use heck::ToShoutySnakeCase;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use serde::Deserialize;

/// Raw deserialization shape for a single potion entry from `potion.json`.
#[derive(Deserialize)]
struct Potion {
    /// Numeric registry ID for this potion.
    id: u8,
    /// Status effects granted when this potion is consumed or applied.
    effects: Vec<Effect>,
}

/// A single status effect instance applied by a potion, as defined in `potion.json`.
#[derive(Deserialize)]
pub struct Effect {
    /// Namespaced effect resource location (e.g. `"minecraft:speed"`).
    #[serde(rename = "id")]
    effect_type: String,
    /// Duration of the effect in ticks.
    #[serde(default)]
    duration: i32,
    /// Amplifier level (0 = level I, 1 = level II, …).
    #[serde(default)]
    amplifier: u8,
    /// Whether this effect is ambient (produced by beacon, reducing particle density).
    #[serde(default)]
    ambient: bool,
    /// Whether particles should be displayed while the effect is active.
    show_particles: Option<bool>,
    /// Whether the effect icon should appear in the HUD.
    show_icon: Option<bool>,
}

impl Effect {
    /// Converts this effect entry into a `TokenStream` for use in generated code.
    pub fn to_tokens(&self) -> TokenStream {
        let effect_type = format_ident!(
            "{}",
            self.effect_type
                .strip_prefix("minecraft:")
                .unwrap()
                .to_uppercase()
        );
        let duration = self.duration;
        let amplifier = self.amplifier;
        let ambient = self.ambient;
        let show_particles = self.show_particles.unwrap_or(true);
        let show_icon = self.show_icon.unwrap_or(show_particles);
        quote! {
            Effect {
                effect_type: &StatusEffect::#effect_type,
                duration: #duration,
                amplifier: #amplifier,
                ambient: #ambient,
                show_particles: #show_particles,
                show_icon: #show_icon,
                blend: false,
            }
        }
    }
}

/// Generates the `TokenStream` for the `Potion` struct, `Effect` struct, and `from_name` lookup.
pub fn build() -> TokenStream {
    let potions: BTreeMap<String, Potion> =
        serde_json::from_str(&fs::read_to_string("../../assets/potion.json").unwrap())
            .expect("Failed to parse potion.json");

    let bedrock: BTreeMap<String, u8> =
        serde_json::from_str(&fs::read_to_string("../../assets/bedrock/potion_data.json").unwrap())
            .expect("Failed to parse bedrock/potion_data.json");
    let bedrock_ids = crate::bedrock_creative::potion_ids();

    let mut variants = TokenStream::new();
    let mut name_to_type = TokenStream::new();
    let mut id_to_type = TokenStream::new();

    for (name, potion) in potions {
        let format_name = format_ident!("{}", name.to_shouty_snake_case());
        let id = potion.id;
        let bedrock_id = *bedrock
            .get(&name)
            .unwrap_or_else(|| panic!("No Bedrock mapping for potion {name}"));
        assert!(
            bedrock_ids.contains(&bedrock_id),
            "Unknown Bedrock potion metadata for {name}"
        );
        let slots = potion.effects;
        let slots = slots.iter().map(Effect::to_tokens);

        variants.extend([quote! {
            pub const #format_name: Self = Self {
                name: #name,
                id: #id,
                bedrock_id: #bedrock_id,
                effects: &[#(#slots),*],
            };
        }]);

        name_to_type.extend(quote! { #name => Some(&Self::#format_name), });
        id_to_type.extend(quote! { #id => Some(&Self::#format_name), });
    }

    quote! {
        use std::hash::Hash;
        use crate::effect::StatusEffect;

        pub struct Potion {
            pub id: u8,
            pub bedrock_id: u8,
            pub name: &'static str,
            pub effects: &'static [Effect],
        }

        #[derive(Clone)]
        pub struct Effect {
            pub effect_type: &'static StatusEffect,
            pub duration: i32,
            pub amplifier: u8,
            pub ambient: bool,
            pub show_particles: bool,
            pub show_icon: bool,
            pub blend: bool,
        }

        impl Effect {
            /// A plain effect: not ambient, particles and icon shown, no blending.
            #[must_use]
            pub const fn new(effect_type: &'static StatusEffect, duration: i32, amplifier: u8) -> Self {
                Self {
                    effect_type,
                    duration,
                    amplifier,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                }
            }

            /// Marks the effect as ambient, like a beacon's.
            #[must_use]
            pub const fn ambient(mut self) -> Self {
                self.ambient = true;
                self
            }

            /// Lets the client blend the effect in, e.g. darkness.
            #[must_use]
            pub const fn blend(mut self) -> Self {
                self.blend = true;
                self
            }

            /// Hides the particles but keeps the icon.
            #[must_use]
            pub const fn without_particles(mut self) -> Self {
                self.show_particles = false;
                self
            }

            /// Hides the particles and the icon.
            #[must_use]
            pub const fn hidden(mut self) -> Self {
                self.show_particles = false;
                self.show_icon = false;
                self
            }
        }

        impl Potion {
            /// Includes Bedrock-only variants for recipes accepting any potion.
            pub const BEDROCK_IDS: &'static [u8] = &[#(#bedrock_ids),*];

            #variants

            #[must_use]
            pub fn from_name(name: &str) -> Option<&'static Self> {
                match name {
                    #name_to_type
                    _ => None
                }
            }

            #[must_use]
            pub fn from_id(id: u8) -> Option<&'static Self> {
                match id {
                    #id_to_type
                    _ => None
                }
            }
        }
    }
}
