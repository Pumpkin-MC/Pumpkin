//! Builds the enum of a registry whose entries are the files of one datapack directory.

use std::collections::BTreeMap;

use proc_macro2::{Ident, Literal, TokenStream};
use quote::{format_ident, quote};
use serde::Deserialize;

use crate::names;

/// The enum gets one variant per entry, in registry order, and can be looked up by name.
/// Everything beyond that is added with [`Self::getter`] and [`Self::method`].
pub struct RegistryEnum<'a, T> {
    entries: &'a BTreeMap<String, T>,
    ident: Ident,
    /// What an entry is called in the documentation, such as `trim material`.
    label: &'a str,
    repr: Ident,
    default: Option<&'a str>,
    /// Adds `ALL` and `from_id`.
    indexed: bool,
    methods: Vec<TokenStream>,
}

impl<'a, T> RegistryEnum<'a, T> {
    pub fn new(name: &str, label: &'a str, entries: &'a BTreeMap<String, T>) -> Self {
        assert!(!entries.is_empty(), "the {label} registry is empty");
        Self {
            entries,
            ident: format_ident!("{name}"),
            label,
            repr: format_ident!("u32"),
            default: None,
            indexed: false,
            methods: Vec::new(),
        }
    }

    pub fn repr_u8(mut self) -> Self {
        self.repr = format_ident!("u8");
        self
    }

    /// Implements `Default` with this entry.
    pub fn default_entry(mut self, name: &'a str) -> Self {
        assert!(self.entries.contains_key(name), "{name} does not exist");
        self.default = Some(name);
        self
    }

    pub fn indexed(mut self) -> Self {
        self.indexed = true;
        self
    }

    /// Adds a method that returns one value per entry.
    pub fn getter(
        self,
        name: &str,
        doc: &str,
        ty: TokenStream,
        value: impl Fn(&str, &T) -> TokenStream,
    ) -> Self {
        let name = format_ident!("{name}");
        let doc = (!doc.is_empty()).then(|| quote! { #[doc = #doc] });
        let variants = self.entries.keys().map(|name| names::pascal(name));
        let values = self.entries.iter().map(|(name, entry)| value(name, entry));
        let method = quote! {
            #doc
            #[must_use]
            pub const fn #name(&self) -> #ty {
                match self {
                    #(Self::#variants => #values,)*
                }
            }
        };
        self.method(method)
    }

    pub fn str_getter(self, name: &str, doc: &str, value: impl Fn(&str, &T) -> String) -> Self {
        self.getter(name, doc, quote! { &'static str }, |name, entry| {
            let value = value(name, entry);
            quote! { #value }
        })
    }

    pub fn method(mut self, method: TokenStream) -> Self {
        self.methods.push(method);
        self
    }

    /// Adds `select_for_biome`, which picks a variant from the spawn conditions of all entries.
    pub fn biome_selector(self, conditions: impl Fn(&T) -> &[SpawnCondition]) -> Self {
        let mut checks = Vec::new();
        let mut fallback = None;
        for (name, entry) in self.entries {
            let variant = names::pascal(name);
            for spawn in conditions(entry) {
                let Some(BiomeCondition::Biome { biomes }) = &spawn.condition else {
                    fallback = Some(variant.clone());
                    continue;
                };
                let matches = if biomes.starts_with('#') {
                    let tag = names::tag(biomes);
                    quote! { crate::tag::WorldgenBiome::#tag.values().contains(bare) }
                } else {
                    let biome = names::bare(biomes);
                    quote! { bare == #biome }
                };
                let check = quote! {
                    if #matches {
                        return Self::#variant;
                    }
                };
                checks.push((spawn.priority, check));
            }
        }
        checks.sort_by_key(|(priority, _)| std::cmp::Reverse(*priority));
        let checks = checks.into_iter().map(|(_, check)| check);
        let fallback =
            fallback.unwrap_or_else(|| panic!("every {} depends on a spawn condition", self.label));

        self.method(quote! {
            #[doc = "Selects the variant that spawns in this biome, from the variants' spawn conditions."]
            #[must_use]
            pub fn select_for_biome(biome_name: &str) -> Self {
                let bare = biome_name.strip_prefix("minecraft:").unwrap_or(biome_name);
                #(#checks)*
                Self::#fallback
            }
        })
    }

    pub fn build(self) -> TokenStream {
        let Self {
            entries,
            ident,
            label,
            repr,
            default,
            indexed,
            methods,
        } = self;
        let names: Vec<&String> = entries.keys().collect();
        let namespaced: Vec<String> = names.iter().map(|n| format!("minecraft:{n}")).collect();
        let variants: Vec<Ident> = names.iter().map(|name| names::pascal(name)).collect();

        let default_derive = default.map(|_| quote! { , Default });
        let default_attributes = names
            .iter()
            .map(|name| (default == Some(name.as_str())).then(|| quote! { #[default] }));

        let all_items = quote! { &[#(Self::#variants,)*] };
        let (all_const, all_body, from_id) = if indexed {
            let ids = (0..variants.len()).map(Literal::usize_unsuffixed);
            (
                quote! { pub const ALL: &'static [Self] = #all_items; },
                quote! { Self::ALL },
                quote! {
                    #[must_use]
                    pub const fn from_id(id: #repr) -> Option<Self> {
                        match id {
                            #(#ids => Some(Self::#variants),)*
                            _ => None,
                        }
                    }
                },
            )
        } else {
            (TokenStream::new(), all_items, TokenStream::new())
        };

        let from_name_doc =
            format!("Returns the {label} from a resource name (bare or namespaced).");
        let id_doc = format!("Returns the numeric ID of the {label} in the synced registry.");
        let to_name_doc = format!("Returns the bare string name of the {label}.");
        let all_doc = format!("Returns every vanilla {label}.");

        quote! {
            #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug #default_derive)]
            #[repr(#repr)]
            pub enum #ident {
                #(#default_attributes #variants,)*
            }

            impl #ident {
                #all_const

                #[doc = #from_name_doc]
                #[must_use]
                pub fn from_name(name: &str) -> Option<Self> {
                    match name {
                        #(#namespaced | #names => Some(Self::#variants),)*
                        _ => None,
                    }
                }

                #[doc = #id_doc]
                #[must_use]
                pub const fn id(&self) -> #repr {
                    *self as #repr
                }

                #from_id

                #[doc = #to_name_doc]
                #[must_use]
                pub const fn to_name(&self) -> &'static str {
                    match self {
                        #(Self::#variants => #names,)*
                    }
                }

                #(#methods)*

                #[doc = #all_doc]
                #[must_use]
                pub const fn all() -> &'static [Self] {
                    #all_body
                }
            }
        }
    }
}

#[derive(Deserialize)]
pub struct SpawnCondition {
    pub priority: i32,
    pub condition: Option<BiomeCondition>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
pub enum BiomeCondition {
    #[serde(rename = "minecraft:biome")]
    Biome { biomes: String },
}

/// A text component that only holds a translation key.
#[derive(Deserialize)]
pub struct Translation {
    pub translate: String,
}
