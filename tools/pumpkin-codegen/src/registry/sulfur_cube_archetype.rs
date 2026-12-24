use crate::assets::read_data_dir;
use crate::names;
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use pumpkin_util::math::float_provider::FloatProvider;
use quote::{format_ident, quote};
use serde::Deserialize;

use crate::item::enchantments::{parse_entity_effect, parse_requirements};
use crate::world::loot_table::Generator as LootConditionGenerator;

#[derive(Deserialize)]
struct SulfurCubeArchetypeJson {
    items: String,
    attribute_modifiers: Vec<AttributeModifierJson>,
    #[serde(default)]
    buoyant: bool,
    explosion: Option<ExplosionJson>,
    contact_damage: Option<ContactDamageJson>,
    knockback_modifiers: KnockbackModifiersJson,
    sound_settings: SoundSettingsJson,
    #[serde(default)]
    location_based_effects: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct AttributeModifierJson {
    amount: f64,
    attribute: String,
    id: String,
    operation: String,
}

#[derive(Deserialize)]
struct ExplosionJson {
    power: i32,
    causes_fire: bool,
    fuse: i32,
}

#[derive(Deserialize)]
struct ContactDamageJson {
    amount: FloatProvider,
    damage_type: String,
    attribute_to_source: bool,
}

#[derive(Deserialize)]
struct KnockbackModifiersJson {
    horizontal_power: f32,
    vertical_power: f32,
}

#[derive(Deserialize)]
struct SoundSettingsJson {
    hit_sound: Option<String>,
    push_sound: Option<String>,
    push_sound_impulse_threshold: f32,
    push_sound_cooldown: f32,
}

pub fn build() -> TokenStream {
    let archetypes: BTreeMap<String, SulfurCubeArchetypeJson> =
        read_data_dir("sulfur_cube_archetype");

    let mut const_defs = Vec::new();
    let mut all_archetypes = Vec::new();
    let mut requirements_generator = LootConditionGenerator::default();

    for (name, json) in &archetypes {
        let const_ident = names::shouty(&name);
        all_archetypes.push(quote! { &Self::#const_ident });

        let items = json
            .items
            .strip_prefix('#')
            .expect("sulfur cube archetype items must be a tag");
        let items_ident = format_ident!("{}", items.replace([':', '/'], "_").to_uppercase());
        let items = quote! { &crate::tag::Item::#items_ident };

        let modifiers = json.attribute_modifiers.iter().map(|modifier| {
            let attribute = names::bare(&modifier.attribute);
            let attribute_ident = names::shouty(&attribute);
            let operation_ident = match modifier.operation.as_str() {
                "add_value" => format_ident!("AddValue"),
                "add_multiplied_base" => format_ident!("AddMultipliedBase"),
                "add_multiplied_total" => format_ident!("AddMultipliedTotal"),
                other => panic!("unsupported sulfur cube attribute modifier operation {other}"),
            };
            let amount = modifier.amount;
            let id = &modifier.id;
            quote! {
                SulfurCubeAttributeModifier {
                    attribute: &Attributes::#attribute_ident,
                    id: #id,
                    amount: #amount,
                    operation: Operation::#operation_ident,
                }
            }
        });

        let explosion = match &json.explosion {
            Some(explosion) => {
                let power = explosion.power;
                let causes_fire = explosion.causes_fire;
                let fuse = explosion.fuse;
                quote! {
                    Some(SulfurCubeExplosion {
                        power: #power,
                        causes_fire: #causes_fire,
                        fuse: #fuse,
                    })
                }
            }
            None => quote! { None },
        };

        let contact_damage = match &json.contact_damage {
            Some(contact_damage) => {
                let damage_type = names::bare(&contact_damage.damage_type);
                let damage_type_ident = names::shouty(&damage_type);
                let amount = &contact_damage.amount;
                let attribute_to_source = contact_damage.attribute_to_source;
                quote! {
                    Some(SulfurCubeContactDamage {
                        damage_type: &DamageType::#damage_type_ident,
                        amount: #amount,
                        attribute_to_source: #attribute_to_source,
                    })
                }
            }
            None => quote! { None },
        };

        let knockback_modifiers = &json.knockback_modifiers;
        let horizontal_power = knockback_modifiers.horizontal_power;
        let vertical_power = knockback_modifiers.vertical_power;

        let sound_settings = &json.sound_settings;
        let hit_sound = optional_sound_tokens(sound_settings.hit_sound.as_deref());
        let push_sound = optional_sound_tokens(sound_settings.push_sound.as_deref());
        let push_sound_impulse_threshold = sound_settings.push_sound_impulse_threshold;
        let push_sound_cooldown = sound_settings.push_sound_cooldown;

        let buoyant = json.buoyant;

        let location_based_effects = json.location_based_effects.iter().map(|item| {
            let effect = parse_entity_effect(item.get("effect").expect("location effect"));
            let requirements = parse_requirements(item, &mut requirements_generator);
            quote! {
                SulfurCubeLocationEffect {
                    effect: #effect,
                    requirements: #requirements,
                }
            }
        });

        const_defs.push(quote! {
            pub const #const_ident: Self = Self {
                name: #name,
                items: #items,
                attribute_modifiers: &[#(#modifiers),*],
                buoyant: #buoyant,
                explosion: #explosion,
                contact_damage: #contact_damage,
                knockback_modifiers: SulfurCubeKnockbackModifiers {
                    horizontal_power: #horizontal_power,
                    vertical_power: #vertical_power,
                },
                sound_settings: SulfurCubeSoundSettings {
                    hit_sound: #hit_sound,
                    push_sound: #push_sound,
                    push_sound_impulse_threshold: #push_sound_impulse_threshold,
                    push_sound_cooldown: #push_sound_cooldown,
                },
                location_based_effects: &[#(#location_based_effects),*],
            };
        });
    }

    let requirements_predicates = requirements_generator.predicates;

    quote! {
        /* This file is generated. Do not edit manually. */

        use crate::attributes::Attributes;
        use crate::damage::DamageType;
        use crate::enchantment::{EnchantmentEntityEffect, LevelBasedValue, ReplaceDiskPredicate};
        use crate::data_component_impl::Operation;
        use crate::sound::Sound;
        use crate::tag::Tag;
        use pumpkin_util::loot_table::{LootCondition, LootEntityTarget, LootPredicateValue};
        use pumpkin_util::math::float_provider::*;

        #requirements_predicates

        pub struct SulfurCubeLocationEffect {
            pub effect: EnchantmentEntityEffect,
            pub requirements: Option<LootCondition>,
        }

        pub struct SulfurCubeAttributeModifier {
            pub attribute: &'static Attributes,
            pub id: &'static str,
            pub amount: f64,
            pub operation: Operation,
        }

        pub struct SulfurCubeExplosion {
            pub power: i32,
            pub causes_fire: bool,
            pub fuse: i32,
        }

        pub struct SulfurCubeContactDamage {
            pub damage_type: &'static DamageType,
            pub amount: FloatProvider,
            pub attribute_to_source: bool,
        }

        #[derive(Clone, Copy)]
        pub struct SulfurCubeKnockbackModifiers {
            pub horizontal_power: f32,
            pub vertical_power: f32,
        }

        #[derive(Clone, Copy)]
        pub struct SulfurCubeSoundSettings {
            pub hit_sound: Option<Sound>,
            pub push_sound: Option<Sound>,
            pub push_sound_impulse_threshold: f32,
            pub push_sound_cooldown: f32,
        }

        pub struct SulfurCubeArchetype {
            pub name: &'static str,
            pub items: &'static Tag,
            pub attribute_modifiers: &'static [SulfurCubeAttributeModifier],
            pub buoyant: bool,
            pub explosion: Option<SulfurCubeExplosion>,
            pub contact_damage: Option<SulfurCubeContactDamage>,
            pub knockback_modifiers: SulfurCubeKnockbackModifiers,
            pub sound_settings: SulfurCubeSoundSettings,
            pub location_based_effects: &'static [SulfurCubeLocationEffect],
        }

        impl SulfurCubeArchetype {
            #(#const_defs)*

            #[must_use]
            pub const fn all() -> &'static [&'static Self] {
                &[#(#all_archetypes),*]
            }
        }
    }
}

fn optional_sound_tokens(sound: Option<&str>) -> TokenStream {
    names::option(sound.map(|sound| {
        let sound = names::sound(sound);
        quote! { Sound::#sound }
    }))
}
