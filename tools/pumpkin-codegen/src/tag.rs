use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
};

use crate::block::BlockAssets;
use crate::entity_type::EntityType;
use crate::fluid::Fluid;
use crate::item::Item;
use heck::ToPascalCase;
use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident, quote};

// Builder that generates an enum with `from_string` and `identifier_string` methods.
pub struct EnumCreator {
    /// Name of the enum to generate (converted to PascalCase).
    pub name: String,
    /// Set of variant names (converted to PascalCase for the enum variants).
    pub values: BTreeSet<String>,
}

impl ToTokens for EnumCreator {
    /// Emits the enum definition and its `from_string`/`identifier_string` impl block.
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let name = format_ident!("{}", self.name.to_pascal_case());

        let variants = self.values.iter().map(|v| {
            let variant_name = format_ident!("{}", v.to_pascal_case());
            quote! { #variant_name }
        });

        let all_variants = self.values.iter().map(|v| {
            let variant_name = format_ident!("{}", v.to_pascal_case());
            quote! { Self::#variant_name }
        });

        let is_network_synced_cat = |v: &str| -> bool {
            if v == "villager_trade" || v == "trade_set" {
                return false;
            }
            if v.starts_with("worldgen/") && v != "worldgen/biome" {
                return false;
            }
            true
        };

        let network_variants = self
            .values
            .iter()
            .filter(|v| is_network_synced_cat(v))
            .map(|v| {
                let variant_name = format_ident!("{}", v.to_pascal_case());
                quote! { Self::#variant_name }
            });

        let unsynced_arms = self
            .values
            .iter()
            .filter(|v| !is_network_synced_cat(v))
            .map(|v| {
                let variant_name = format_ident!("{}", v.to_pascal_case());
                quote! { Self::#variant_name => false }
            });

        let from_string_arms = self.values.iter().map(|v| {
            let variant_name = format_ident!("{}", v.to_pascal_case());
            quote! { #v => Some(Self::#variant_name) }
        });

        let to_string_arms = self.values.iter().map(|v| {
            let variant_name = format_ident!("{}", v.to_pascal_case());
            quote! { Self::#variant_name => #v }
        });

        tokens.extend(quote! {
            #[derive(Eq, PartialEq, Hash, Debug, Clone, Copy)]
            pub enum #name {
                #(#variants),*
            }

            impl #name {
                pub const ALL: &[Self] = &[
                    #(#all_variants),*
                ];

                pub const NETWORK_KEYS: &[Self] = &[
                    #(#network_variants),*
                ];

                #[must_use]
                pub const fn is_network_synced(&self) -> bool {
                    match self {
                        #(#unsynced_arms,)*
                        _ => true,
                    }
                }

                #[must_use]
                pub const fn is_valid_for_version(&self, _version: JavaMinecraftVersion) -> bool {
                    self.is_network_synced()
                }

                #[must_use]
                pub fn from_string(s: &str) -> Option<Self> {
                    match s {
                        #(#from_string_arms,)*
                        _ => None,
                    }
                }

                #[must_use]
                pub const fn identifier_string(&self) -> &str {
                    match self {
                        #(#to_string_arms),*
                    }
                }
            }
        });
    }
}

fn load_datapack_registry_ids(dir: &std::path::Path) -> BTreeMap<String, u16> {
    let mut id_map = BTreeMap::new();
    if dir.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
            .collect();
        entries.sort_by_key(|e| e.path());
        for (i, entry) in entries.iter().enumerate() {
            let stem = entry
                .path()
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            id_map.insert(format!("minecraft:{stem}"), i as u16);
            id_map.insert(stem, i as u16);
        }
    }
    id_map
}

/// Each category's tags: their members, resolved, and the entries their files list.
type CategoryTags = BTreeMap<String, BTreeMap<String, Vec<String>>>;

fn load_datapack_tags(data_dir: &std::path::Path) -> (CategoryTags, CategoryTags) {
    let mut raw_categories: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();

    fn walk_namespace_tags(
        dir: &std::path::Path,
        tags_dir: &std::path::Path,
        namespace: &str,
        raw: &mut BTreeMap<String, BTreeMap<String, Vec<String>>>,
    ) {
        if let Ok(entries) = fs::read_dir(dir) {
            let mut entries: Vec<_> = entries.flatten().collect();
            entries.sort_by_key(|e| e.path());
            for entry in entries {
                let path = entry.path();
                if path.is_dir() {
                    walk_namespace_tags(&path, tags_dir, namespace, raw);
                } else if path.extension().is_some_and(|ext| ext == "json") {
                    if path.file_name().is_some_and(|n| n == "_list.json") {
                        continue;
                    }
                    let rel = path.strip_prefix(tags_dir).unwrap();
                    let components: Vec<_> = rel
                        .iter()
                        .map(|c| c.to_string_lossy().into_owned())
                        .collect();
                    if components.is_empty() {
                        continue;
                    }
                    let (category, tag_rel_path) =
                        if components[0] == "worldgen" && components.len() >= 2 {
                            let sub = match components[1].as_str() {
                                "biomes" => "biome",
                                "feature" => "configured_feature",
                                s => s,
                            };
                            let cat = format!("worldgen/{sub}");
                            let rest = components[2..].join("/");
                            let tag_stem = rest.trim_end_matches(".json").to_string();
                            (cat, tag_stem)
                        } else {
                            let cat_norm = match components[0].as_str() {
                                "blocks" => "block",
                                "items" => "item",
                                "fluids" => "fluid",
                                "entity_types" => "entity_type",
                                "game_events" => "game_event",
                                "biomes" => "biome",
                                s => s,
                            };
                            let rest = components[1..].join("/");
                            let tag_stem = rest.trim_end_matches(".json").to_string();
                            (cat_norm.to_string(), tag_stem)
                        };

                    let tag_name = format!("{namespace}:{tag_rel_path}");
                    if let Ok(content) = fs::read_to_string(&path) {
                        #[derive(serde::Deserialize)]
                        struct TagFile {
                            values: Vec<serde_json::Value>,
                        }
                        if let Ok(tag_file) = serde_json::from_str::<TagFile>(&content) {
                            // Entries in vanilla's `TagEntry.toString` form: `#` for a tag,
                            // `?` after an optional one.
                            let mut values = Vec::new();
                            for val in tag_file.values {
                                if let Some(s) = val.as_str() {
                                    values.push(s.to_string());
                                } else if let Some(id) = val.get("id").and_then(|i| i.as_str()) {
                                    let required = val
                                        .get("required")
                                        .and_then(serde_json::Value::as_bool)
                                        .unwrap_or(true);
                                    values.push(if required {
                                        id.to_string()
                                    } else {
                                        format!("{id}?")
                                    });
                                }
                            }
                            raw.entry(category).or_default().insert(tag_name, values);
                        }
                    }
                }
            }
        }
    }

    if let Ok(entries) = fs::read_dir(data_dir) {
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.path());
        for entry in entries {
            let namespace = entry.file_name().to_string_lossy().into_owned();
            let tags_dir = entry.path().join("tags");
            if tags_dir.is_dir() {
                walk_namespace_tags(&tags_dir, &tags_dir, &namespace, &mut raw_categories);
            }
        }
    }

    // Recursively resolve references for each category
    let mut resolved_categories: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();

    for (cat, tag_map) in &raw_categories {
        let mut cat_resolved = BTreeMap::new();

        fn resolve_tag(
            tag_name: &str,
            tag_map: &BTreeMap<String, Vec<String>>,
            visited: &mut HashSet<String>,
        ) -> Vec<String> {
            if visited.contains(tag_name) {
                return Vec::new();
            }
            visited.insert(tag_name.to_string());
            let mut result = Vec::new();
            if let Some(raw_values) = tag_map.get(tag_name) {
                for v in raw_values {
                    let v = v.strip_suffix('?').unwrap_or(v);
                    if let Some(sub_tag) = v.strip_prefix('#') {
                        let full_sub = if sub_tag.contains(':') {
                            sub_tag.to_string()
                        } else {
                            format!("minecraft:{sub_tag}")
                        };
                        let mut sub_visited = visited.clone();
                        for child in resolve_tag(&full_sub, tag_map, &mut sub_visited) {
                            if !result.contains(&child) {
                                result.push(child);
                            }
                        }
                    } else {
                        let clean = v.strip_prefix("minecraft:").unwrap_or(v).to_string();
                        if !result.contains(&clean) {
                            result.push(clean);
                        }
                    }
                }
            }
            result
        }

        for tag_name in tag_map.keys() {
            let mut visited = HashSet::new();
            let resolved = resolve_tag(tag_name, tag_map, &mut visited);
            cat_resolved.insert(tag_name.clone(), resolved);
        }

        resolved_categories.insert(cat.clone(), cat_resolved);
    }

    (resolved_categories, raw_categories)
}

/// A tag file's entries with full ids, when they are more than its members: some name a tag
/// or are optional. Otherwise the members are the entries.
fn tag_file_entries(raw: &[String]) -> Option<Vec<String>> {
    if !raw.iter().any(|e| e.starts_with('#') || e.ends_with('?')) {
        return None;
    }
    let full = |id: &str| {
        if id.contains(':') {
            id.to_string()
        } else {
            format!("minecraft:{id}")
        }
    };
    Some(
        raw.iter()
            .map(|e| {
                let (body, optional) = e.strip_suffix('?').map_or((e.as_str(), ""), |b| (b, "?"));
                match body.strip_prefix('#') {
                    Some(tag) => format!("#{}{optional}", full(tag)),
                    None => format!("{}{optional}", full(body)),
                }
            })
            .collect(),
    )
}

/// Generates the `TokenStream` for the `Tag` type, `RegistryKey` enum, tag
/// modules, and the `Taggable` trait with its lookup helpers.
pub(crate) fn build() -> TokenStream {
    let versions = [("26_4", "V_26_4")];

    let version_mapping = [("V_26_4", "V_26_4")];

    // --- Load Global Assets ---
    let blocks_assets: BlockAssets =
        serde_json::from_str(&fs::read_to_string("../../assets/blocks.json").unwrap())
            .expect("Failed to parse blocks.json");
    let mut block_id_map: BTreeMap<String, u16> = BTreeMap::new();
    for b in &blocks_assets.blocks {
        block_id_map.insert(b.name.clone(), b.id.0);
        block_id_map.insert(format!("minecraft:{}", b.name), b.id.0);
    }

    let items: BTreeMap<String, Item> =
        serde_json::from_str(&fs::read_to_string("../../assets/items.json").unwrap())
            .expect("Failed to parse items.json");
    let mut item_id_map: BTreeMap<String, u16> = BTreeMap::new();
    for (name, item) in &items {
        item_id_map.insert(name.clone(), item.id);
        item_id_map.insert(format!("minecraft:{name}"), item.id);
    }

    let fluids: Vec<Fluid> =
        serde_json::from_str(&fs::read_to_string("../../assets/fluids.json").unwrap())
            .expect("Failed to parse fluids.json");
    let mut fluid_id_map: BTreeMap<String, u16> = BTreeMap::new();
    for f in &fluids {
        fluid_id_map.insert(f.name.clone(), f.id);
        fluid_id_map.insert(format!("minecraft:{}", f.name), f.id);
    }

    let entities: BTreeMap<String, EntityType> =
        serde_json::from_str(&fs::read_to_string("../../assets/entities.json").unwrap())
            .expect("Failed to parse entities.json");
    let mut entity_id_map: BTreeMap<String, u16> = BTreeMap::new();
    for (name, entity) in &entities {
        entity_id_map.insert(name.clone(), entity.id);
        entity_id_map.insert(format!("minecraft:{name}"), entity.id);
    }

    let game_events: Vec<crate::game_event::GameEvent> =
        serde_json::from_str(&fs::read_to_string("../../assets/game_event.json").unwrap())
            .expect("Failed to parse game_event.json");
    let mut game_event_id_map: BTreeMap<String, u16> = BTreeMap::new();
    for (i, event) in game_events.iter().enumerate() {
        let name = &event.name;
        game_event_id_map.insert(name.clone(), i as u16);
        game_event_id_map.insert(format!("minecraft:{name}"), i as u16);
    }

    #[derive(serde::Deserialize)]
    struct PotionEntry {
        id: u8,
    }
    let potions: BTreeMap<String, PotionEntry> =
        serde_json::from_str(&fs::read_to_string("../../assets/potion.json").unwrap())
            .expect("Failed to parse potion.json");
    let mut potion_id_map: BTreeMap<String, u16> = BTreeMap::new();
    for (name, potion) in &potions {
        potion_id_map.insert(name.clone(), u16::from(potion.id));
        potion_id_map.insert(format!("minecraft:{name}"), u16::from(potion.id));
    }

    let mut poi_id_map: BTreeMap<String, u16> = BTreeMap::new();
    for (name, definition) in crate::poi_type::read_poi_types() {
        poi_id_map.insert(name.clone(), u16::from(definition.id()));
        poi_id_map.insert(format!("minecraft:{name}"), u16::from(definition.id()));
    }

    let mut datapack_id_maps: BTreeMap<String, BTreeMap<String, u16>> = BTreeMap::new();
    let mut all_registry_keys = HashSet::new();

    let mut latest_tag_modules = Vec::new();
    let mut latest_match_arms = Vec::new();
    let mut all_version_code = Vec::new();
    let mut version_fn_match_arms = Vec::new();
    // Each built-in tag's place, over every registry: what the loaded tags are kept by.
    let mut tag_index: u16 = 0;

    for (ver_folder, ver_ident_str) in versions {
        let datapack_data_dir = std::path::Path::new("../../assets/datapack/data");
        let datapack_base = datapack_data_dir.join("minecraft");

        let (tags, raw_tags) = load_datapack_tags(datapack_data_dir);
        let is_latest = ver_folder == "26_4";

        let mut ver_cat_match_arms = Vec::new();
        let fn_name = format_ident!("get_tags_{}", ver_ident_str);

        for (key, tag_map) in tags {
            all_registry_keys.insert(key.clone());
            let key_pascal = format_ident!("{}", key.to_pascal_case());
            let dict_name = if is_latest {
                format_ident!("{}_TAGS", key.to_pascal_case().to_uppercase())
            } else {
                format_ident!(
                    "TAGS_{}_{}",
                    ver_ident_str,
                    key.replace(['/', '.', '-'], "_").to_uppercase()
                )
            };

            let mut tag_entries = Vec::new();
            let mut tag_map_entries = Vec::new();

            if !datapack_id_maps.contains_key(&key) {
                let dir = std::path::Path::new("../../assets/datapack/data/minecraft").join(&key);
                if dir.is_dir() {
                    datapack_id_maps.insert(key.clone(), load_datapack_registry_ids(&dir));
                }
            }

            for (tag_name, values) in tag_map {
                let entries = tag_file_entries(&raw_tags[&key][&tag_name]);
                let entries = match entries {
                    Some(entries) => quote! { Some(&[#(#entries),*]) },
                    None => quote! { None },
                };
                let ids: Vec<u16> = values
                    .iter()
                    .filter_map(|v| match key.as_str() {
                        "block" => block_id_map.get(v).copied(),
                        "item" => item_id_map.get(v).copied(),
                        "fluid" => fluid_id_map.get(v).copied(),
                        "entity_type" => entity_id_map.get(v).copied(),
                        "game_event" => game_event_id_map.get(v).copied(),
                        "potion" => potion_id_map.get(v).copied(),
                        "point_of_interest_type" => poi_id_map.get(v).copied(),
                        _ => datapack_id_maps.get(&key).and_then(|m| m.get(v).copied()),
                    })
                    .collect();

                let tag_const_name = format_ident!(
                    "{}",
                    tag_name.replace([':', '/', '.', '-'], "_").to_uppercase()
                );

                if is_latest {
                    let index = tag_index;
                    tag_index += 1;
                    tag_entries.push(quote! {
                        pub const #tag_const_name: Tag = Tag::new(#tag_name, &[#(#values),*], &[#(#ids),*], #entries, #index);
                    });
                    tag_map_entries.push(quote! { #tag_name => &#key_pascal::#tag_const_name });
                } else {
                    tag_map_entries.push(quote! {
                        #tag_name => &Tag::new(#tag_name, &[#(#values),*], &[#(#ids),*], #entries, u16::MAX)
                    });
                }
            }

            if is_latest {
                latest_tag_modules.push(quote! {
                    #[allow(non_snake_case)]
                    pub mod #key_pascal {
                        use super::Tag;
                        #(#tag_entries)*
                    }
                    static #dict_name: phf::Map<&'static str, &'static Tag> = phf::phf_map! {
                        #(#tag_map_entries),*
                    };
                });
                latest_match_arms.push(quote! { RegistryKey::#key_pascal => &#dict_name });
            } else {
                all_version_code.push(quote! {
                    static #dict_name: phf::Map<&'static str, &'static Tag> = phf::phf_map! {
                        #(#tag_map_entries),*
                    };
                });
                ver_cat_match_arms.push(quote! { RegistryKey::#key_pascal => Some(&#dict_name) });
            }
        }

        if !is_latest {
            all_version_code.push(quote! {
                #[allow(non_snake_case, unreachable_patterns)]
                const fn #fn_name(key: RegistryKey) -> Option<&'static phf::Map<&'static str, &'static Tag>> {
                    match key {
                        #(#ver_cat_match_arms,)*
                        _ => None,
                    }
                }
            });
        }
    }

    for (ver_variant, ver_ident_str) in version_mapping {
        let ver_ident = format_ident!("{ver_variant}");
        if ver_ident_str == "V_26_4" {
            version_fn_match_arms.push(quote! {
                JavaMinecraftVersion::#ver_ident => get_latest_map(tag_category)
            });
        } else {
            let fn_name = format_ident!("get_tags_{}", ver_ident_str);
            version_fn_match_arms.push(quote! {
                JavaMinecraftVersion::#ver_ident => #fn_name(tag_category)
            });
        }
    }

    // --- Generate RegistryKey Enum ---
    let registry_key_enum = EnumCreator {
        name: "RegistryKey".to_string(),
        values: all_registry_keys.into_iter().collect(),
    }
    .to_token_stream();

    quote! {
        use pumpkin_util::version::JavaMinecraftVersion;

        pub use crate::loaded_tags::Tag;

        /// How many tags are built in; [`Tag`] indices are below it.
        pub const BUILT_IN_TAG_COUNT: usize = #tag_index as usize;

        #registry_key_enum

        #(#latest_tag_modules)*

        #(#all_version_code)*

        /// The built-in tags of `key`, as generated.
        #[must_use]
        pub const fn get_latest_map(key: RegistryKey) -> &'static phf::Map<&'static str, &'static Tag> {
            match key {
                #(#latest_match_arms,)*
            }
        }

        /// The members' names of `tag` as loaded.
        #[must_use]
        pub fn get_tag_values(tag_category: RegistryKey, tag: &str) -> Option<crate::loaded_tags::Names> {
            crate::loaded_tags::values(tag_category, tag)
        }

        /// The members of `tag` as loaded.
        #[must_use]
        pub fn get_tag_ids(tag_category: RegistryKey, tag: &str) -> Option<crate::loaded_tags::Ids> {
            crate::loaded_tags::ids(tag_category, tag)
        }

        pub trait Taggable {
            fn tag_key() -> RegistryKey;
            fn registry_key(&self) -> &str;
            fn registry_id(&self) -> u16;

            /// Whether it is in `tag` as loaded; none when there is no such tag.
            #[must_use]
            fn is_tagged_with(&self, tag: &str) -> Option<bool> {
                crate::loaded_tags::contains(Self::tag_key(), tag, self.registry_id())
            }

            #[must_use]
            fn has_tag(&self, tag: &'static Tag) -> bool {
                tag.contains(self.registry_id())
            }

            /// Whether it is in `tag` without data packs, for what vanilla decides by class.
            #[must_use]
            fn has_built_in_tag(&self, tag: &'static Tag) -> bool {
                tag.built_in_ids().contains(&self.registry_id())
            }

            #[must_use]
            fn get_tag_values(tag: &str) -> Option<crate::loaded_tags::Names> {
                get_tag_values(Self::tag_key(), tag)
            }
        }
    }
}
