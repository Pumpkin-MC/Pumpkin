use heck::ToShoutySnakeCase;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use serde::Deserialize;
use std::{collections::BTreeMap, fs};
use syn::{Ident, LitInt};

/// Raw deserialization wrapper for a single damage type entry from `damage_type.json`.
#[derive(Deserialize)]
struct DamageTypeEntry {
    /// Numeric registry ID for this damage type.
    id: u8,
    /// Component data describing the behavior and messaging for this damage type.
    components: DamageTypeData,
}

/// Component data describing the behavior and messaging for a damage type.
#[derive(Deserialize)]
pub struct DamageTypeData {
    /// Which death-message variant to display; defaults to `Default` when absent.
    death_message_type: Option<DeathMessageType>,
    /// Exhaustion (hunger) cost applied to the player when taking this damage.
    exhaustion: f32,
    /// Sound and visual effect triggered when this damage is received.
    effects: Option<DamageEffects>,
    /// Translation key fragment used to look up the death message string.
    message_id: String,
    /// Whether and when this damage type scales with game difficulty.
    scaling: DamageScaling,
}

/// Sound and visual effect applied when an entity takes this kind of damage.
#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum DamageEffects {
    Hurt,
    Thorns,
    Drowning,
    Burning,
    Poking,
    Freezing,
}

/// Determines whether this damage type scales with difficulty.
#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum DamageScaling {
    Never,
    WhenCausedByLivingNonPlayer,
    Always,
}

/// Controls which death message variant is displayed for this damage type.
#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum DeathMessageType {
    Default,
    FallVariants,
    IntentionalGameDesign,
}

/// Generates the `TokenStream` for the `DamageType` struct, its associated enums, and constants.
pub fn build() -> TokenStream {
    let dir = std::path::Path::new("../../assets/datapack/data/minecraft/damage_type");
    let mut damage_types: BTreeMap<String, DamageTypeData> = BTreeMap::new();
    let mut entries: Vec<_> = fs::read_dir(dir)
        .expect("Missing damage_type directory")
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        .collect();
    entries.sort_by_key(|e| e.path());

    for entry in entries {
        let path = entry.path();
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let content = fs::read_to_string(&path).expect("Failed to read damage_type file");
        let data: DamageTypeData =
            serde_json::from_str(&content).expect("Failed to parse damage_type JSON");
        damage_types.insert(stem, data);
    }

    let mut constants = Vec::new();
    let mut type_from_name = TokenStream::new();
    let mut type_from_id = TokenStream::new();
    let mut names = Vec::new();

    for (id, (name, data)) in damage_types.iter().enumerate() {
        let const_ident = format_ident!("{}", name.to_shouty_snake_case());
        let resource_name = name.to_lowercase();
        names.push(resource_name.clone());

        type_from_name.extend(quote! {
            #resource_name => Some(Self::#const_ident),
        });

        let id_lit = LitInt::new(&id.to_string(), proc_macro2::Span::call_site());
        type_from_id.extend(quote! {
            #id_lit => Some(Self::#const_ident),
        });

        let data = data;
        let death_message_type = if let Some(msg) = &data.death_message_type {
            let msg_ident = Ident::new(&format!("{msg:?}"), proc_macro2::Span::call_site());
            quote! { DeathMessageType::#msg_ident }
        } else {
            quote! { DeathMessageType::Default }
        };

        let effects = if let Some(msg) = &data.effects {
            let msg_ident = Ident::new(&format!("{msg:?}"), proc_macro2::Span::call_site());
            quote! { Some(DamageEffects::#msg_ident) }
        } else {
            quote! { None }
        };

        let exhaustion = data.exhaustion;
        let message_id = &data.message_id;
        let scaling_ident = Ident::new(
            &format!("{:?}", data.scaling),
            proc_macro2::Span::call_site(),
        );
        let scaling = quote! {DamageScaling::#scaling_ident};

        constants.push(quote! {
            pub const #const_ident: DamageType = DamageType {
                death_message_type: #death_message_type,
                exhaustion: #exhaustion,
                effects: #effects,
                message_id: #message_id,
                scaling: #scaling,
                id: #id_lit,
            };
        });
    }

    quote! {
        use crate::tag::{RegistryKey, Tag, Taggable};

        #[derive(Clone, Copy, PartialEq, Debug)]
        pub struct DamageType {
            pub death_message_type: DeathMessageType,
            pub exhaustion: f32,
            pub effects: Option<DamageEffects>,
            pub message_id: &'static str,
            pub scaling: DamageScaling,
            pub id: u8,
        }

        #[derive(Clone, Copy, PartialEq, Debug)]
        pub enum DeathMessageType {
            Default,
            FallVariants,
            IntentionalGameDesign,
        }

        #[derive(Clone, Copy, PartialEq, Debug)]
        pub enum DamageEffects {
            Hurt,
            Thorns,
            Drowning,
            Burning,
            Poking,
            Freezing,
        }

        #[derive(Clone, Copy, PartialEq, Debug)]
        pub enum DamageScaling {
            Never,
            WhenCausedByLivingNonPlayer,
            Always,
        }

        impl DamageType {
            #(#constants)*

            #[doc = r" Each vanilla damage type's registry key without its namespace, indexed by id."]
            pub const NAMES: &[&str] = &[#(#names),*];

            #[doc = r" Try to parse a damage type from a resource location string."]
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    #type_from_name
                    _ => None
                }
            }

            #[doc = r" Try to parse a damage type from a numeric registry id."]
            pub const fn from_id(id: u8) -> Option<Self> {
                match id {
                    #type_from_id
                    _ => None
                }
            }
        }

        impl Taggable for DamageType {
            #[inline]
            fn tag_key() -> RegistryKey {
                RegistryKey::DamageType
            }
            #[inline]
            fn registry_key(&self) -> &str {
                self.message_id
            }
            #[inline]
            fn registry_id(&self) -> u16 {
                self.id as u16
            }
        }
    }
}
