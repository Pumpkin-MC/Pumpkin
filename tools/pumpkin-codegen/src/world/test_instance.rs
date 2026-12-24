use crate::assets::{embedded_packs, files_in, include_path, subdirs};
use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};

const DEFAULT_NAMESPACE: &str = "minecraft";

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
    let mut resources: BTreeMap<String, (bool, String, String)> = BTreeMap::new();

    for (pack, path) in embedded_packs() {
        if pack == "vanilla" && !include_vanilla {
            continue;
        }
        for (namespace, namespace_dir) in subdirs(&path.join("data")) {
            let resource_dir = namespace_dir.join(directory);
            if !resource_dir.is_dir() {
                continue;
            }
            for file in files_in(&resource_dir, extension) {
                let resource_id = format!("{namespace}:{}", file.id);
                let is_default = namespace == DEFAULT_NAMESPACE;
                resources.insert(resource_id, (is_default, file.id, include_path(&file.path)));
            }
        }
    }

    let mut arms = Vec::new();
    for (resource_id, (is_default, bare_id, rel_path)) in &resources {
        if *is_default {
            arms.push(quote! {
                #resource_id | #bare_id => Some(include_str!(#rel_path)),
            });
        } else {
            arms.push(quote! {
                #resource_id => Some(include_str!(#rel_path)),
            });
        }
    }

    let names: Vec<&str> = resources.keys().map(String::as_str).collect();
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
