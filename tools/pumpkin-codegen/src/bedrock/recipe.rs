use crate::assets::{read_gzip, read_json};
use std::{
    collections::{BTreeMap, HashMap},
    io::Cursor,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use proc_macro2::{Literal, TokenStream};
use pumpkin_nbt::{Nbt, NbtCompound, deserializer::NbtReadHelperBedrockLe, tag::NbtTag};
use quote::quote;
use serde::Deserialize;
use uuid::Uuid;

fn parse_le_nbt(bytes: &[u8]) -> Nbt {
    let mut cursor = Cursor::new(bytes);
    let mut helper = NbtReadHelperBedrockLe::new(&mut cursor);
    let nbt = Nbt::read(&mut helper).expect("Invalid Little-Endian NBT blob");
    assert_eq!(
        cursor.position() as usize,
        bytes.len(),
        "Trailing bytes in Little-Endian NBT blob"
    );
    nbt
}

#[derive(Deserialize)]
struct RuntimeItemStateJson {
    name: String,
    id: i16,
}

#[derive(Deserialize)]
struct CreativeItemsDocJson {
    items: Vec<CreativeItemBlockStateJson>,
}

#[derive(Deserialize)]
struct CreativeItemBlockStateJson {
    id: String,
    block_state_b64: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RecipesDocumentJson {
    version: u32,
    recipes: Vec<serde_json::Value>,
    potion_mixes: Vec<PotionMixJson>,
    container_mixes: Vec<ContainerMixJson>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum IngredientJson {
    #[serde(rename = "default")]
    Default {
        count: i32,
        id: String,
        #[serde(rename = "itemId")]
        _item_id: i16,
        #[serde(rename = "auxValue")]
        aux_value: i32,
    },
    #[serde(rename = "item_tag")]
    ItemTag {
        count: i32,
        #[serde(rename = "itemTag")]
        item_tag: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputItemJson {
    #[serde(rename = "legacyId")]
    legacy_id: i16,
    id: String,
    #[serde(default = "default_count")]
    count: u16,
    #[serde(default)]
    damage: u32,
    nbt_b64: Option<String>,
}

const fn default_count() -> u16 {
    1
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ShapelessRecipeJson {
    #[serde(rename = "type")]
    _recipe_type: u8,
    id: String,
    input: Vec<IngredientJson>,
    output: Vec<OutputItemJson>,
    block: String,
    priority: i32,
    /// Not generated: the server unlocks every recipe.
    #[serde(default, rename = "unlockContext")]
    _unlock_context: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ShapedRecipeJson {
    #[serde(rename = "type")]
    _recipe_type: u8,
    id: String,
    input: BTreeMap<String, IngredientJson>,
    output: Vec<OutputItemJson>,
    shape: Vec<String>,
    block: String,
    priority: i32,
    assume_symmetry: bool,
    /// Not generated: the server unlocks every recipe.
    #[serde(default, rename = "unlockContext")]
    _unlock_context: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MultiRecipeJson {
    #[serde(rename = "type")]
    _recipe_type: u8,
    uuid: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SmithingInputsJson {
    template: IngredientJson,
    base: IngredientJson,
    addition: IngredientJson,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SmithingTransformRecipeJson {
    #[serde(rename = "type")]
    _recipe_type: u8,
    input: SmithingInputsJson,
    output: OutputItemJson,
    block: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SmithingTrimRecipeJson {
    #[serde(rename = "type")]
    _recipe_type: u8,
    input: SmithingInputsJson,
    block: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PotionMixJson {
    input_id: String,
    input_meta: i32,
    reagent_id: String,
    reagent_meta: i32,
    output_id: String,
    output_meta: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ContainerMixJson {
    input_id: String,
    reagent_id: String,
    output_id: String,
}

/// The Bedrock items a recipe can name.
struct Items {
    runtime_ids: HashMap<String, i16>,
    block_runtime_ids: HashMap<String, i32>,
}

impl Items {
    fn runtime_id(&self, id: &str) -> i16 {
        *self
            .runtime_ids
            .get(id)
            .unwrap_or_else(|| panic!("Missing runtime item state for {id}"))
    }

    fn output(&self, item: &OutputItemJson) -> TokenStream {
        let id = self.runtime_id(&item.id);
        assert_eq!(
            id, item.legacy_id,
            "Recipe output legacyId mismatch for {}",
            item.id
        );
        assert_ne!(id, 0, "Recipe without an output item");
        let block_runtime_id = self.block_runtime_ids.get(&item.id).unwrap_or_else(|| {
            panic!("Missing creative item block runtime lookup for {}", item.id)
        });
        let OutputItemJson { count, damage, .. } = item;
        let nbt = item.nbt_b64.as_ref().map(|nbt| {
            let bytes = STANDARD
                .decode(nbt)
                .expect("Failed to decode recipe output nbt_b64");
            nbt_tokens(&parse_le_nbt(&bytes))
        });
        match nbt {
            Some(nbt) => quote! { output_nbt(#id, #count, #damage, #block_runtime_id, #nbt) },
            None => quote! { output(#id, #count, #damage, #block_runtime_id) },
        }
    }

    fn outputs(&self, items: &[OutputItemJson]) -> TokenStream {
        let items = items.iter().map(|item| self.output(item));
        quote! { &[#(#items),*] }
    }
}

fn nbt_tokens(nbt: &Nbt) -> TokenStream {
    let name = &nbt.name;
    let root = nbt_compound_tokens(&nbt.root_tag);
    quote! { NbtInit { name: #name, root_tag: #root } }
}

fn nbt_compound_tokens(compound: &NbtCompound) -> TokenStream {
    let entries = compound.child_tags.iter().map(|(name, tag)| {
        let name = &**name;
        let tag = nbt_tag_tokens(tag);
        quote! { (#name, #tag) }
    });
    quote! { NbtCompoundInit(&[#(#entries),*]) }
}

fn nbt_tag_tokens(tag: &NbtTag) -> TokenStream {
    match tag {
        NbtTag::Byte(value) => quote! { NbtTagInit::Byte(#value) },
        NbtTag::Int(value) => quote! { NbtTagInit::Int(#value) },
        NbtTag::ByteArray(values) => quote! { NbtTagInit::ByteArray(&[#(#values),*]) },
        NbtTag::List(tags) => {
            let tags = tags.iter().map(nbt_tag_tokens);
            quote! { NbtTagInit::List(&[#(#tags),*]) }
        }
        NbtTag::Compound(compound) => {
            let compound = nbt_compound_tokens(compound);
            quote! { NbtTagInit::Compound(#compound) }
        }
        other => panic!("No NbtTagInit for the recipe output tag {other:?}"),
    }
}

fn ingredient(ingredient: &IngredientJson) -> TokenStream {
    match ingredient {
        IngredientJson::Default {
            count,
            id,
            aux_value,
            ..
        } => quote! { item(#id, #aux_value, #count) },
        IngredientJson::ItemTag { count, item_tag } => quote! { tag(#item_tag, #count) },
    }
}

fn recipe_uuid(net_id: u32, block: &str, id: &str) -> TokenStream {
    uuid_tokens(Uuid::new_v3(
        &Uuid::NAMESPACE_OID,
        format!("bedrock_recipe:{net_id}:{block}:{id}").as_bytes(),
    ))
}

fn uuid_tokens(uuid: Uuid) -> TokenStream {
    format!("{:#034x}", uuid.as_u128())
        .parse()
        .expect("a hexadecimal number is valid Rust")
}

fn shaped(recipe: &ShapedRecipeJson, net_id: u32, items: &Items) -> TokenStream {
    let ShapedRecipeJson {
        id,
        block,
        priority,
        assume_symmetry,
        ..
    } = recipe;
    let height = recipe.shape.len();
    let width = recipe.shape.first().map_or(0, String::len);
    assert!(
        height > 0 && width > 0 && recipe.shape.iter().all(|row| row.len() == width),
        "Invalid shape in shaped recipe {id}"
    );
    let input = recipe
        .shape
        .iter()
        .flat_map(|row| row.chars())
        .map(|symbol| {
            if symbol == ' ' {
                return quote! { EMPTY };
            }
            ingredient(
                recipe
                    .input
                    .get(symbol.encode_utf8(&mut [0; 4]))
                    .unwrap_or_else(|| panic!("Missing shaped key '{symbol}' in recipe {id}")),
            )
        });
    let [width, height] =
        [width, height].map(|size| i32::try_from(size).expect("shape fits in i32"));
    let output = items.outputs(&recipe.output);
    let uuid = recipe_uuid(net_id, block, id);
    quote! {
        ShapedRecipePayload {
            recipe_id: #id,
            width: #width,
            height: #height,
            input: &[#(#input),*],
            output: #output,
            uuid: #uuid,
            block: #block,
            priority: #priority,
            assume_symmetry: #assume_symmetry,
            recipe_network_id: #net_id,
        }
    }
}

fn shapeless(recipe: &ShapelessRecipeJson, net_id: u32, items: &Items) -> TokenStream {
    let ShapelessRecipeJson {
        id,
        block,
        priority,
        ..
    } = recipe;
    let input = recipe.input.iter().map(ingredient);
    let output = items.outputs(&recipe.output);
    let uuid = recipe_uuid(net_id, block, id);
    quote! {
        ShapelessRecipePayload {
            recipe_id: #id,
            input: &[#(#input),*],
            output: #output,
            uuid: #uuid,
            block: #block,
            priority: #priority,
            recipe_network_id: #net_id,
        }
    }
}

fn stonecutter(recipe: &ShapelessRecipeJson, net_id: u32) -> TokenStream {
    let OutputItemJson {
        legacy_id,
        damage,
        count,
        ..
    } = recipe
        .output
        .first()
        .expect("Stonecutter recipe missing output");
    quote! {
        StonecutterRecipe {
            network_id: #net_id,
            output_item_id: #legacy_id,
            output_aux_value: #damage,
            output_count: #count,
        }
    }
}

fn smithing(id: &str, input: &SmithingInputsJson, tag: &str, net_id: u32) -> TokenStream {
    let [template, base, addition] =
        [&input.template, &input.base, &input.addition].map(ingredient);
    quote! {
        recipe_id: #id,
        template_ingredient: #template,
        base_ingredient: #base,
        addition_ingredient: #addition,
        tag: #tag,
        net_id: #net_id,
    }
}

fn load_runtime_items() -> HashMap<String, i16> {
    let items: Vec<RuntimeItemStateJson> = read_json("bedrock/runtime_item_states.json");

    items.into_iter().map(|item| (item.name, item.id)).collect()
}

fn load_block_runtime_ids() -> HashMap<String, i32> {
    let doc: CreativeItemsDocJson = read_json("bedrock/creative_items.json");

    let mut map = HashMap::new();
    for item in doc.items {
        let runtime_id = if let Some(b64) = item.block_state_b64 {
            let raw = STANDARD
                .decode(b64)
                .expect("Failed to decode creative_items block_state_b64");
            let nbt = parse_le_nbt(&raw);
            nbt.get_int("network_id")
                .unwrap_or_else(|| panic!("Missing network_id in block_state_b64 for {}", item.id))
        } else {
            0
        };
        if let Some(prev) = map.insert(item.id.clone(), runtime_id) {
            assert_eq!(
                prev, runtime_id,
                "Conflicting block runtime IDs for creative item {}",
                item.id
            );
        }
    }
    map
}

pub fn build() -> TokenStream {
    let items = Items {
        runtime_ids: load_runtime_items(),
        block_runtime_ids: load_block_runtime_ids(),
    };

    let doc: RecipesDocumentJson = serde_json::from_slice(&read_gzip("bedrock/recipes.json.gz"))
        .expect("Failed to parse bedrock/recipes.json.gz");
    assert_eq!(
        doc.version, 2259,
        "Unexpected Bedrock recipes.json.gz version"
    );

    let mut shaped_entries = Vec::new();
    let mut shapeless_entries = Vec::new();
    let mut multi_entries = Vec::new();
    let mut user_data_shapeless_entries = Vec::new();
    let mut smithing_transform_entries = Vec::new();
    let mut smithing_trim_entries = Vec::new();

    for raw in doc.recipes {
        let recipe_type = raw
            .get("type")
            .and_then(serde_json::Value::as_u64)
            .expect("Recipe entry missing numeric type");
        match recipe_type {
            0 => shapeless_entries.push(
                serde_json::from_value::<ShapelessRecipeJson>(raw)
                    .expect("Invalid type 0 shapeless recipe"),
            ),
            1 => shaped_entries.push(
                serde_json::from_value::<ShapedRecipeJson>(raw)
                    .expect("Invalid type 1 shaped recipe"),
            ),
            4 => multi_entries.push(
                serde_json::from_value::<MultiRecipeJson>(raw)
                    .expect("Invalid type 4 multi recipe"),
            ),
            5 => user_data_shapeless_entries.push(
                serde_json::from_value::<ShapelessRecipeJson>(raw)
                    .expect("Invalid type 5 user-data shapeless recipe"),
            ),
            8 => smithing_transform_entries.push(
                serde_json::from_value::<SmithingTransformRecipeJson>(raw)
                    .expect("Invalid type 8 smithing transform recipe"),
            ),
            9 => smithing_trim_entries.push(
                serde_json::from_value::<SmithingTrimRecipeJson>(raw)
                    .expect("Invalid type 9 smithing trim recipe"),
            ),
            other => panic!("Unsupported Bedrock recipe type {other} in recipes.json.gz"),
        }
    }

    // The clients identify a recipe by its number, which counts through all lists.
    let mut net_ids = 1u32..;
    let mut net_id = || net_ids.next().expect("too many recipes");

    let shaped: Vec<_> = shaped_entries
        .iter()
        .map(|recipe| shaped(recipe, net_id(), &items))
        .collect();
    let mut stonecutter_recipes = Vec::new();
    let shapeless_recipes: Vec<_> = shapeless_entries
        .iter()
        .map(|recipe| {
            let net_id = net_id();
            if recipe.block == "stonecutter" {
                stonecutter_recipes.push(stonecutter(recipe, net_id));
            }
            shapeless(recipe, net_id, &items)
        })
        .collect();
    let multi: Vec<_> = multi_entries
        .iter()
        .map(|recipe| {
            let uuid = uuid_tokens(recipe.uuid);
            let net_id = net_id();
            quote! { MultiRecipePayload { multi_recipe_uuid: #uuid, net_id: #net_id } }
        })
        .collect();
    let user_data_shapeless: Vec<_> = user_data_shapeless_entries
        .iter()
        .map(|recipe| shapeless(recipe, net_id(), &items))
        .collect();
    let smithing_transform: Vec<_> = smithing_transform_entries
        .iter()
        .map(|recipe| {
            let id = format!("{}_smithing", recipe.output.id);
            let fields = smithing(&id, &recipe.input, &recipe.block, net_id());
            let result = items.output(&recipe.output);
            quote! { SmithingTransformRecipePayload { #fields result: #result } }
        })
        .collect();
    let smithing_trim: Vec<_> = smithing_trim_entries
        .iter()
        .enumerate()
        .map(|(index, recipe)| {
            let id = if index == 0 {
                "minecraft:smithing_armor_trim".to_owned()
            } else {
                format!("minecraft:smithing_armor_trim_{index}")
            };
            let fields = smithing(&id, &recipe.input, &recipe.block, net_id());
            quote! { SmithingTrimRecipePayload { #fields } }
        })
        .collect();
    let next_net_id = net_id();

    let potion_mixes = doc.potion_mixes.iter().map(|mix| {
        let [input, reagent, output] = [&mix.input_id, &mix.reagent_id, &mix.output_id]
            .map(|id| i32::from(items.runtime_id(id)));
        let PotionMixJson {
            input_meta,
            reagent_meta,
            output_meta,
            ..
        } = mix;
        quote! {
            PotionMixDataEntry {
                from_potion_id: #input,
                from_item_aux: #input_meta,
                reagent_item_id: #reagent,
                reagent_item_aux: #reagent_meta,
                to_potion_id: #output,
                to_item_aux: #output_meta,
            }
        }
    });
    let container_mixes = doc.container_mixes.iter().map(|mix| {
        let [input, reagent, output] = [&mix.input_id, &mix.reagent_id, &mix.output_id]
            .map(|id| i32::from(items.runtime_id(id)));
        quote! {
            ContainerMixDataEntry {
                from_item_id: #input,
                reagent_item_id: #reagent,
                to_item_id: #output,
            }
        }
    });

    quote! {
        use pumpkin_nbt::{NbtCompoundInit, NbtInit, NbtTagInit};

        pub enum ItemDescriptor {
            Empty,
            ItemName { full_name: &'static str, aux_value: i32 },
            ItemTag { item_tag: &'static str },
        }

        pub struct RecipeIngredient {
            pub descriptor: ItemDescriptor,
            pub stack_size: i32,
        }

        pub struct NetworkItemDescriptor {
            pub id: i16,
            pub stack_size: u16,
            pub aux_value: u32,
            pub block_runtime_id: i32,
            pub nbt_data: Option<NbtInit>,
        }

        pub struct ShapedRecipePayload {
            pub recipe_id: &'static str,
            pub width: i32,
            pub height: i32,
            pub input: &'static [RecipeIngredient],
            pub output: &'static [NetworkItemDescriptor],
            pub uuid: u128,
            pub block: &'static str,
            pub priority: i32,
            pub assume_symmetry: bool,
            pub recipe_network_id: u32,
        }

        pub struct ShapelessRecipePayload {
            pub recipe_id: &'static str,
            pub input: &'static [RecipeIngredient],
            pub output: &'static [NetworkItemDescriptor],
            pub uuid: u128,
            pub block: &'static str,
            pub priority: i32,
            pub recipe_network_id: u32,
        }

        pub struct MultiRecipePayload {
            pub multi_recipe_uuid: u128,
            pub net_id: u32,
        }

        pub struct SmithingTransformRecipePayload {
            pub recipe_id: &'static str,
            pub template_ingredient: RecipeIngredient,
            pub base_ingredient: RecipeIngredient,
            pub addition_ingredient: RecipeIngredient,
            pub result: NetworkItemDescriptor,
            pub tag: &'static str,
            pub net_id: u32,
        }

        pub struct SmithingTrimRecipePayload {
            pub recipe_id: &'static str,
            pub template_ingredient: RecipeIngredient,
            pub base_ingredient: RecipeIngredient,
            pub addition_ingredient: RecipeIngredient,
            pub tag: &'static str,
            pub net_id: u32,
        }

        pub struct PotionMixDataEntry {
            pub from_potion_id: i32,
            pub from_item_aux: i32,
            pub reagent_item_id: i32,
            pub reagent_item_aux: i32,
            pub to_potion_id: i32,
            pub to_item_aux: i32,
        }

        pub struct ContainerMixDataEntry {
            pub from_item_id: i32,
            pub reagent_item_id: i32,
            pub to_item_id: i32,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct StonecutterRecipe {
            pub network_id: u32,
            pub output_item_id: i16,
            pub output_aux_value: u32,
            pub output_count: u16,
        }

        const EMPTY: RecipeIngredient = RecipeIngredient {
            descriptor: ItemDescriptor::Empty,
            stack_size: 0,
        };

        const fn item(full_name: &'static str, aux_value: i32, stack_size: i32) -> RecipeIngredient {
            RecipeIngredient {
                descriptor: ItemDescriptor::ItemName { full_name, aux_value },
                stack_size,
            }
        }

        const fn tag(item_tag: &'static str, stack_size: i32) -> RecipeIngredient {
            RecipeIngredient {
                descriptor: ItemDescriptor::ItemTag { item_tag },
                stack_size,
            }
        }

        const fn output(
            id: i16,
            stack_size: u16,
            aux_value: u32,
            block_runtime_id: i32,
        ) -> NetworkItemDescriptor {
            NetworkItemDescriptor { id, stack_size, aux_value, block_runtime_id, nbt_data: None }
        }

        const fn output_nbt(
            id: i16,
            stack_size: u16,
            aux_value: u32,
            block_runtime_id: i32,
            nbt_data: NbtInit,
        ) -> NetworkItemDescriptor {
            NetworkItemDescriptor {
                id,
                stack_size,
                aux_value,
                block_runtime_id,
                nbt_data: Some(nbt_data),
            }
        }

        /// The first number free for recipes that are added at runtime.
        pub const NEXT_RECIPE_NETWORK_ID: u32 = #next_net_id;

        pub static SHAPED_RECIPES: &[ShapedRecipePayload] = &[#(#shaped),*];
        pub static SHAPELESS_RECIPES: &[ShapelessRecipePayload] = &[#(#shapeless_recipes),*];
        pub static MULTI_RECIPES: &[MultiRecipePayload] = &[#(#multi),*];
        pub static USER_DATA_SHAPELESS_RECIPES: &[ShapelessRecipePayload] =
            &[#(#user_data_shapeless),*];
        pub static SMITHING_TRANSFORM_RECIPES: &[SmithingTransformRecipePayload] =
            &[#(#smithing_transform),*];
        pub static SMITHING_TRIM_RECIPES: &[SmithingTrimRecipePayload] = &[#(#smithing_trim),*];
        pub static POTION_MIXES: &[PotionMixDataEntry] = &[#(#potion_mixes),*];
        pub static CONTAINER_MIXES: &[ContainerMixDataEntry] = &[#(#container_mixes),*];
        /// The stonecutter recipes of [`SHAPELESS_RECIPES`], sorted by `network_id`.
        pub static STONECUTTER_RECIPES: &[StonecutterRecipe] = &[#(#stonecutter_recipes),*];
    }
}
