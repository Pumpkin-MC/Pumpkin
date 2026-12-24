use crate::assets::read_data_dir;
use crate::names;
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use pumpkin_util::math::float_provider::FloatProvider;
use quote::{format_ident, quote};
use serde::Deserialize;

#[derive(Deserialize)]
struct DispenseSound {
    sound: String,
    volume: FloatProvider,
    pitch: FloatProvider,
}

#[derive(Deserialize)]
struct ShootProjectile {
    offset: [f64; 3],
    scale: f64,
    uncertainty: f32,
    power: f32,
    sound: Option<DispenseSound>,
}

pub(crate) fn build() -> TokenStream {
    let files: BTreeMap<String, Vec<serde_json::Value>> = read_data_dir("dispense_behavior");

    let mut kind_names: Vec<String> = Vec::new();
    let mut kind_arms = Vec::new();
    let mut statics = Vec::new();
    let mut arms = Vec::new();
    for (stem, behaviors) in &files {
        let full_key = format!("minecraft:{stem}");
        let kinds: Vec<_> = behaviors
            .iter()
            .map(|behavior| {
                let name = behavior["type"]
                    .as_str()
                    .expect("dispense behavior type")
                    .strip_prefix("minecraft:")
                    .expect("vanilla dispense behavior type")
                    .to_string();
                let variant = names::pascal(&name);
                if !kind_names.contains(&name) {
                    kind_names.push(name);
                }
                quote! { DispenseBehaviorKind::#variant }
            })
            .collect();
        kind_arms.push(quote! { #full_key | #stem => Some(&[#(#kinds),*]), });

        let Some(shoot) = behaviors
            .iter()
            .find(|behavior| behavior["type"] == "minecraft:shoot_projectile")
        else {
            continue;
        };
        let ShootProjectile {
            offset: [x, y, z],
            scale,
            uncertainty,
            power,
            sound,
        } = serde_json::from_value(shoot.clone())
            .unwrap_or_else(|e| panic!("Failed to parse shoot_projectile in {stem}: {e}"));
        let ident = format_ident!("{}", stem.to_uppercase());
        let sound = sound.as_ref().map_or_else(
            || quote! { None },
            |s| {
                let variant = names::pascal(&s.sound);
                let volume = &s.volume;
                let pitch = &s.pitch;
                quote! {
                    Some(DispenseSound {
                        sound: Sound::#variant,
                        volume: #volume,
                        pitch: #pitch,
                    })
                }
            },
        );
        statics.push(quote! {
            pub static #ident: ShootProjectile = ShootProjectile {
                offset: [#x, #y, #z],
                scale: #scale,
                uncertainty: #uncertainty,
                power: #power,
                sound: #sound,
            };
        });
        arms.push(quote! { #full_key | #stem => Some(&#ident), });
    }
    kind_names.sort();
    let kind_variants = kind_names.iter().map(|name| {
        let variant = names::pascal(&name);
        let doc = format!("`minecraft:{name}`");
        quote! { #[doc = #doc] #variant, }
    });

    quote! {
        use crate::sound::Sound;
        use pumpkin_util::math::float_provider::{
            ConstantFloatProvider, FloatProvider, NormalFloatProvider, TrapezoidFloatProvider,
            UniformFloatProvider,
        };

        pub struct DispenseSound {
            pub sound: Sound,
            pub volume: FloatProvider,
            pub pitch: FloatProvider,
        }

        pub struct ShootProjectile {
            pub offset: [f64; 3],
            pub scale: f64,
            pub uncertainty: f32,
            pub power: f32,
            pub sound: Option<DispenseSound>,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum DispenseBehaviorKind {
            #(#kind_variants)*
        }

        #[must_use]
        pub fn behavior_kinds(key: &str) -> Option<&'static [DispenseBehaviorKind]> {
            match key {
                #(#kind_arms)*
                _ => None,
            }
        }

        #(#statics)*

        #[must_use]
        pub fn shoot_projectile(key: &str) -> Option<&'static ShootProjectile> {
            match key {
                #(#arms)*
                _ => None,
            }
        }
    }
}
