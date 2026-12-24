use crate::assets::read_json;
use crate::names;

use proc_macro2::TokenStream;
use quote::quote;

/// Generates the `TokenStream` for the `SoundCategory` enum and its `from_name`/`to_name` methods.
pub fn build() -> TokenStream {
    let sound_categories: Vec<String> = read_json("sound_category.json");
    let variants = crate::names::variants(&sound_categories);
    let type_from_name = &sound_categories
        .iter()
        .map(|sound| {
            let id = &sound.to_lowercase();
            let name = names::pascal(&sound);

            quote! {
                #id => Some(Self::#name),
            }
        })
        .collect::<TokenStream>();

    let type_to_name = &sound_categories
        .iter()
        .map(|sound| {
            let id = &sound.to_lowercase();
            let name = names::pascal(&sound);

            quote! {
                Self::#name => #id,
            }
        })
        .collect::<TokenStream>();
    quote! {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum SoundCategory {
            #variants
        }

        impl SoundCategory {
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    #type_from_name
                    _ => None
                }
            }

            pub const fn to_name(&self) -> &'static str {
                match self {
                    #type_to_name
                }
            }
        }
    }
}
