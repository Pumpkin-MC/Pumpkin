use crate::assets::{embedded_packs, include_path, pack_resources};

use proc_macro2::TokenStream;
use quote::{format_ident, quote};

pub fn build() -> TokenStream {
    build_resource(
        "test_instance",
        "json",
        true,
        "get_test_instance_json",
        "all_test_instance_names",
    )
}

pub fn build_environment() -> TokenStream {
    build_resource(
        "test_environment",
        "json",
        true,
        "get_test_environment_json",
        "all_test_environment_names",
    )
}

pub fn build_function() -> TokenStream {
    build_resource(
        "function",
        "mcfunction",
        false,
        "get_test_function_source",
        "all_test_function_names",
    )
}

fn build_resource(
    directory: &str,
    extension: &str,
    include_vanilla: bool,
    getter: &str,
    names_getter: &str,
) -> TokenStream {
    let mut packs = embedded_packs();
    if !include_vanilla {
        packs.retain(|(name, _)| name != "vanilla");
    }
    let resources = pack_resources(&packs, directory, extension);

    let arms = resources.iter().map(|resource| {
        let id = &resource.id;
        let bare_id = resource.bare_id.iter();
        let path = include_path(&resource.path);
        quote! {
            #id #(| #bare_id)* => Some(include_str!(#path)),
        }
    });

    let names = resources.iter().map(|resource| &resource.id);
    let getter = format_ident!("{getter}");
    let names_getter = format_ident!("{names_getter}");

    quote! {
        #[allow(clippy::too_many_lines)]
        #[allow(clippy::match_same_arms)]
        #[allow(clippy::missing_const_for_fn)]
        #[allow(clippy::match_single_binding)]
        #[must_use]
        pub fn #getter(path: &str) -> Option<&'static str> {
            match path {
                #( #arms )*
                _ => None,
            }
        }

        #[must_use]
        #[allow(clippy::too_many_lines, clippy::large_stack_arrays)]
        pub const fn #names_getter() -> &'static [&'static str] {
            &[
                #( #names ),*
            ]
        }
    }
}
