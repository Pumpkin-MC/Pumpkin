use crate::assets::read_data_dir;
use crate::names;
use crate::registry::registry_enum::{RegistryEnum, SpawnCondition};
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::quote;
use serde::Deserialize;

#[derive(Deserialize)]
struct EntityVariantJson {
    asset_id: String,
    baby_asset_id: Option<String>,
    model: Option<String>,
    spawn_conditions: Vec<SpawnCondition>,
}

fn build_entity_variant(registry: &str, enum_name: &str) -> TokenStream {
    let variants: BTreeMap<String, EntityVariantJson> = read_data_dir(registry);
    RegistryEnum::new(enum_name, "variant", &variants)
        .repr_u8()
        .indexed()
        .default_entry("temperate")
        .str_getter("asset_id", "", |_, json| json.asset_id.clone())
        .getter(
            "baby_asset_id",
            "",
            quote! { Option<&'static str> },
            |_, json| names::option(json.baby_asset_id.as_deref()),
        )
        .getter("model", "", quote! { Option<&'static str> }, |_, json| {
            names::option(json.model.as_deref())
        })
        .biome_selector(|json| &json.spawn_conditions)
        .build()
}

pub fn build_cow() -> TokenStream {
    build_entity_variant("cow_variant", "CowVariant")
}

pub fn build_pig() -> TokenStream {
    build_entity_variant("pig_variant", "PigVariant")
}

pub fn build_chicken() -> TokenStream {
    build_entity_variant("chicken_variant", "ChickenVariant")
}

pub fn build_zombie_nautilus() -> TokenStream {
    build_entity_variant("zombie_nautilus_variant", "ZombieNautilusVariant")
}

// These methods must exist even if a key disappears from every variant.
const COMMON_SOUNDS: &[&str] = &["ambient_sound", "death_sound", "hurt_sound"];
const STEP: &str = "step_sound";
const EAT: &str = "eat_sound";

type SoundGroup = BTreeMap<String, String>;

#[derive(Deserialize)]
#[serde(untagged)]
enum SoundVariantJson {
    ByAge {
        adult_sounds: SoundGroup,
        baby_sounds: SoundGroup,
    },
    /// Cows sound the same at every age.
    Ageless(SoundGroup),
}

impl SoundVariantJson {
    fn adult(&self) -> &SoundGroup {
        match self {
            Self::ByAge { adult_sounds, .. } => adult_sounds,
            Self::Ageless(sounds) => sounds,
        }
    }

    fn baby(&self) -> &SoundGroup {
        match self {
            Self::ByAge { baby_sounds, .. } => baby_sounds,
            Self::Ageless(sounds) => sounds,
        }
    }
}

fn build_sound_variant(registry: &str, enum_name: &str, extra_sounds: &[&str]) -> TokenStream {
    let variants: BTreeMap<String, SoundVariantJson> = read_data_dir(registry);
    let sounds = [COMMON_SOUNDS, extra_sounds].concat();
    for (name, variant) in &variants {
        for (age, group) in [("adult", variant.adult()), ("baby", variant.baby())] {
            for &sound in &sounds {
                assert!(
                    group.contains_key(sound),
                    "{registry}/{name} has no {age} {sound}"
                );
            }
            for sound in group.keys() {
                assert!(
                    sounds.contains(&sound.as_str()),
                    "unknown {registry}/{name} {age} sound {sound}"
                );
            }
        }
    }

    let mut registry_enum = RegistryEnum::new(enum_name, "sound variant", &variants)
        .repr_u8()
        .indexed()
        .default_entry("classic");
    for sound in sounds {
        registry_enum = registry_enum.method(sound_method(sound, &variants));
    }
    registry_enum.build()
}

fn sound_method(sound: &str, variants: &BTreeMap<String, SoundVariantJson>) -> TokenStream {
    let arms = variants.iter().map(|(name, json)| {
        let variant = names::pascal(name);
        let adult = names::sound(&json.adult()[sound]);
        let baby = names::sound(&json.baby()[sound]);
        quote! {
            Self::#variant => if is_baby { crate::sound::Sound::#baby } else { crate::sound::Sound::#adult },
        }
    });
    let method = quote::format_ident!("{sound}");
    quote! {
        #[must_use]
        pub const fn #method(&self, is_baby: bool) -> crate::sound::Sound {
            match self {
                #(#arms)*
            }
        }
    }
}

pub fn build_cow_sound() -> TokenStream {
    build_sound_variant("cow_sound_variant", "CowSoundVariant", &[STEP])
}

pub fn build_pig_sound() -> TokenStream {
    build_sound_variant("pig_sound_variant", "PigSoundVariant", &[STEP, EAT])
}

pub fn build_chicken_sound() -> TokenStream {
    build_sound_variant("chicken_sound_variant", "ChickenSoundVariant", &[STEP])
}

pub fn build_cat_sound() -> TokenStream {
    build_sound_variant(
        "cat_sound_variant",
        "CatSoundVariant",
        &[
            EAT,
            "hiss_sound",
            "purr_sound",
            "purreow_sound",
            "beg_for_food_sound",
            "stray_ambient_sound",
        ],
    )
}

pub fn build_wolf_sound() -> TokenStream {
    build_sound_variant(
        "wolf_sound_variant",
        "WolfSoundVariant",
        &[STEP, "growl_sound", "pant_sound", "whine_sound"],
    )
}
