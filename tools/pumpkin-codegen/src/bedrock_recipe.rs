use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    fs,
    io::{Cursor, Error, ErrorKind, Read, Write},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use proc_macro2::{Literal, TokenStream};
use pumpkin_nbt::{
    Nbt, NbtCompound,
    deserializer::{NbtDataSource, NbtReadHelper},
    nbt_compound_tag,
};
use quote::quote;
use serde::Deserialize;
use uuid::Uuid;

/// Standard fixed-width Little-Endian NBT reader for Bedrock's `userDataBuf`
/// and `block_state_b64` blobs.
struct LeNbtReadHelper<D> {
    reader: D,
}

impl<D> LeNbtReadHelper<D> {
    const fn new(reader: D) -> Self {
        Self { reader }
    }
}

impl<'a, D: NbtDataSource<'a>> LeNbtReadHelper<D> {
    fn get_string_len(&mut self) -> pumpkin_nbt::deserializer::Result<u16> {
        let mut buf = [0u8; 2];
        self.reader.read_bytes(&mut buf)?;
        Ok(u16::from_le_bytes(buf))
    }
}

impl<'a, D: NbtDataSource<'a>> NbtReadHelper<'a> for LeNbtReadHelper<D> {
    type Reader = D;

    fn reader(&mut self) -> &mut D {
        &mut self.reader
    }

    fn skip_string(&mut self) -> pumpkin_nbt::deserializer::Result<()> {
        let len = i64::from(self.get_string_len()?);
        self.skip_bytes(len)
    }

    fn get_u8(&mut self) -> pumpkin_nbt::deserializer::Result<u8> {
        self.reader.read_u8()
    }

    fn get_i8(&mut self) -> pumpkin_nbt::deserializer::Result<i8> {
        Ok(self.reader.read_u8()? as i8)
    }

    fn get_i16(&mut self) -> pumpkin_nbt::deserializer::Result<i16> {
        let mut buf = [0u8; 2];
        self.reader.read_bytes(&mut buf)?;
        Ok(i16::from_le_bytes(buf))
    }

    fn get_i32(&mut self) -> pumpkin_nbt::deserializer::Result<i32> {
        let mut buf = [0u8; 4];
        self.reader.read_bytes(&mut buf)?;
        Ok(i32::from_le_bytes(buf))
    }

    fn get_i64(&mut self) -> pumpkin_nbt::deserializer::Result<i64> {
        let mut buf = [0u8; 8];
        self.reader.read_bytes(&mut buf)?;
        Ok(i64::from_le_bytes(buf))
    }

    fn get_f32(&mut self) -> pumpkin_nbt::deserializer::Result<f32> {
        let mut buf = [0u8; 4];
        self.reader.read_bytes(&mut buf)?;
        Ok(f32::from_le_bytes(buf))
    }

    fn get_f64(&mut self) -> pumpkin_nbt::deserializer::Result<f64> {
        let mut buf = [0u8; 8];
        self.reader.read_bytes(&mut buf)?;
        Ok(f64::from_le_bytes(buf))
    }

    fn get_string(&mut self) -> pumpkin_nbt::deserializer::Result<Cow<'a, str>> {
        let len = usize::from(self.get_string_len()?);
        self.reader.read_string(len)
    }

    fn get_byte_array(&mut self, len: usize) -> pumpkin_nbt::deserializer::Result<Cow<'a, [i8]>> {
        self.reader.read_byte_array(len)
    }
}

fn parse_le_nbt(bytes: &[u8]) -> Nbt {
    let mut cursor = Cursor::new(bytes);
    let mut helper = LeNbtReadHelper::new(&mut cursor);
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
    #[serde(default)]
    unlock_context: Option<String>,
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
    #[serde(default)]
    unlock_context: Option<String>,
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

enum ItemDescriptor {
    Empty,
    ItemName { full_name: String, aux_value: i32 },
    // Molang {
    //     tag_expression: String,
    //     molang_version: MolangVersionData,
    // },
    ItemTag { item_tag: String },
}

struct RecipeIngredient {
    descriptor: ItemDescriptor,
    stack_size: u16,
}

struct NetworkItemDescriptor {
    id: i32,
    stack_size: u16,
    aux_value: u32,
    block_runtime_id: i32,
    nbt_data: Nbt,
    //place_on_blocks: Vec<String>,
    //destroy_blocks: Vec<String>,
    //shield_blocking_tick: i64,
}

pub enum UnlockingContext {
    None,
    AlwaysUnlocked,
    PlayerInWater,
    PlayerHasManyItems,
}

pub struct RecipeUnlockRequirement {
    pub context: UnlockingContext,
    // pub ingredients: Option<&'static [RecipeIngredient]>,
}

struct ShapedRecipePayload {
    recipe_id: String,
    width: i32,
    height: i32,
    input: Vec<RecipeIngredient>,
    output: Vec<NetworkItemDescriptor>,
    uuid: Uuid,
    block: String,
    priority: i32,
    assume_symmetry: bool,
    unlock_requirement: Option<RecipeUnlockRequirement>,
    recipe_network_id: u32,
}

struct ShapelessRecipePayload {
    recipe_id: String,
    input: Vec<RecipeIngredient>,
    output: Vec<NetworkItemDescriptor>,
    uuid: Uuid,
    block: String,
    priority: i32,
    unlock_requirement: Option<RecipeUnlockRequirement>,
    recipe_network_id: u32,
}

struct MultiRecipePayload {
    multi_recipe_uuid: Uuid,
    net_id: u32,
}

struct SmithingTransformRecipePayload {
    recipe_id: String,
    template_ingredient: RecipeIngredient,
    base_ingredient: RecipeIngredient,
    addition_ingredient: RecipeIngredient,
    result: NetworkItemDescriptor,
    tag: String,
    net_id: u32,
}

struct SmithingTrimRecipePayload {
    recipe_id: String,
    template_ingredient: RecipeIngredient,
    base_ingredient: RecipeIngredient,
    addition_ingredient: RecipeIngredient,
    tag: String,
    net_id: u32,
}

struct PotionMixDataEntry {
    from_potion_id: i32,
    from_item_aux: i32,
    reagent_item_id: i32,
    reagent_item_aux: i32,
    to_potion_id: i32,
    to_item_aux: i32,
}

struct ContainerMixDataEntry {
    from_item_id: i32,
    reagent_item_id: i32,
    to_item_id: i32,
}

struct StonecutterMeta {
    network_id: u32,
    output_item_id: i16,
    output_aux_value: u32,
}

const fn empty_ingredient() -> RecipeIngredient {
    RecipeIngredient {
        descriptor: ItemDescriptor::Empty,
        stack_size: 0,
    }
}

fn validate_stack_size(count: i32, context: &str) -> u16 {
    let stack_size = u16::try_from(count).unwrap_or_else(|_| {
        panic!("Recipe ingredient count {count} out of u16 range for {context}")
    });
    assert!(
        stack_size >= 1,
        "Recipe ingredient stack_size must be >= 1, got {stack_size} for {context}"
    );
    stack_size
}

fn parse_and_validate_ingredient(
    ingredient: &IngredientJson,
    runtime_items: &HashMap<String, i16>,
) -> RecipeIngredient {
    match ingredient {
        IngredientJson::Default {
            count,
            id,
            _item_id,
            aux_value,
        } => {
            assert!(
                !id.is_empty(),
                "Recipe ItemName descriptor full_name must not be empty"
            );
            let expected_id = *runtime_items
                .get(id)
                .unwrap_or_else(|| panic!("Unknown item '{id}' in recipe ingredient"));
            if *_item_id != 0 {
                assert_eq!(
                    expected_id, *_item_id,
                    "Recipe ingredient itemId mismatch for {id}: json={_item_id}, runtime={expected_id}"
                );
            }
            assert!(
                (0..=32767).contains(aux_value),
                "Recipe ingredient aux_value {aux_value} out of 0..=32767 range for {id}"
            );
            let stack_size = validate_stack_size(*count, id);
            RecipeIngredient {
                descriptor: ItemDescriptor::ItemName {
                    full_name: id.clone(),
                    aux_value: *aux_value,
                },
                stack_size,
            }
        }
        IngredientJson::ItemTag { count, item_tag } => {
            assert!(
                !item_tag.is_empty(),
                "Recipe ItemTag descriptor item_tag must not be empty"
            );
            let stack_size = validate_stack_size(*count, item_tag);
            RecipeIngredient {
                descriptor: ItemDescriptor::ItemTag {
                    item_tag: item_tag.clone(),
                },
                stack_size,
            }
        }
    }
}

fn build_network_item_descriptor(
    item: &OutputItemJson,
    runtime_items: &HashMap<String, i16>,
    block_runtime_ids: &HashMap<String, i32>,
) -> NetworkItemDescriptor {
    let expected_id = *runtime_items
        .get(&item.id)
        .unwrap_or_else(|| panic!("Missing runtime item state for {}", item.id));
    assert_eq!(
        expected_id, item.legacy_id,
        "Recipe output legacyId mismatch for {}",
        item.id
    );

    let block_runtime_id = if item.legacy_id == 0 {
        0
    } else {
        *block_runtime_ids
            .get(&item.id)
            .unwrap_or_else(|| panic!("Missing creative item block runtime lookup for {}", item.id))
    };

    let nbt_data = item.nbt_b64.as_ref().map_or_default(|nbt_b64| {
        let raw_nbt = STANDARD
            .decode(nbt_b64)
            .expect("Failed to decode recipe output nbt_b64");
        parse_le_nbt(&raw_nbt)
    });

    NetworkItemDescriptor {
        id: i32::from(item.legacy_id),
        stack_size: item.count,
        aux_value: item.damage,
        block_runtime_id,
        nbt_data,
    }
}

fn recipe_uuid(net_id: u32, block: &str, id: &str) -> Uuid {
    Uuid::new_v3(
        &Uuid::NAMESPACE_OID,
        format!("bedrock_recipe:{net_id}:{block}:{id}").as_bytes(),
    )
}

fn load_runtime_items() -> HashMap<String, i16> {
    let items: Vec<RuntimeItemStateJson> = serde_json::from_str(
        &fs::read_to_string("../../assets/bedrock/runtime_item_states.json")
            .expect("Failed to read bedrock/runtime_item_states.json"),
    )
    .expect("Failed to parse bedrock/runtime_item_states.json");

    items.into_iter().map(|item| (item.name, item.id)).collect()
}

fn load_block_runtime_ids() -> HashMap<String, i32> {
    let doc: CreativeItemsDocJson = serde_json::from_str(
        &fs::read_to_string("../../assets/bedrock/creative_items.json")
            .expect("Failed to read bedrock/creative_items.json"),
    )
    .expect("Failed to parse bedrock/creative_items.json");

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

fn opt_owned_str_tokens(value: Option<&String>) -> TokenStream {
    match value {
        Some(s) => {
            let s = s.as_str();
            quote! { Some(#s) }
        }
        None => quote! { None },
    }
}

fn opt_i64_tokens(value: Option<i64>) -> TokenStream {
    match value {
        Some(v) => quote! { Some(#v) },
        None => quote! { None },
    }
}

fn opt_nbt_bytes_tokens(value: Option<&Vec<u8>>) -> TokenStream {
    match value {
        Some(bytes) => {
            let len = bytes.len();
            let lit = Literal::byte_string(bytes);
            quote! { Some(#lit) }
        }
        None => quote! { None },
    }
}

fn uuid_tokens(uuid: Uuid) -> TokenStream {
    let formatted = {
        let value = uuid.as_u128();
        let hex = format!("{value:032x}");
        format!(
            "0x{}_{}_{}_{}_{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32],
        )
    };
    let token: proc_macro2::TokenStream = formatted
        .parse()
        .expect("valid underscored u128 hex literal");
    quote! { uuid::Uuid::from_u128(#token) }
}

fn descriptor_tokens(desc: &ItemDescriptor) -> TokenStream {
    match desc {
        ItemDescriptor::Empty => quote! { ItemDescriptor::Empty },
        ItemDescriptor::ItemName {
            full_name,
            aux_value,
        } => {
            let full_name = full_name.as_str();
            quote! {
                ItemDescriptor::ItemName {
                    full_name: #full_name,
                    aux_value: #aux_value,
                }
            }
        }
        ItemDescriptor::ItemTag { item_tag } => {
            let item_tag = item_tag.as_str();
            quote! {
                ItemDescriptor::ItemTag {
                    item_tag: #item_tag,
                }
            }
        }
    }
}

fn ingredient_tokens(ing: &RecipeIngredient) -> TokenStream {
    let descriptor = descriptor_tokens(&ing.descriptor);
    let stack_size = ing.stack_size;
    quote! {
        RecipeIngredient {
            descriptor: #descriptor,
            stack_size: #stack_size,
        }
    }
}

fn ingredient_slice_tokens(items: &[RecipeIngredient]) -> TokenStream {
    let len = items.len();
    let entries = items.iter().map(ingredient_tokens);
    quote! { &[#(#entries),*] }
}

fn item_descriptor_tokens(item: &NetworkItemDescriptor) -> TokenStream {
    let id = item.id;
    let stack_size = item.stack_size;
    let aux_value = item.aux_value;
    let block_runtime_id = item.block_runtime_id;
    //let nbt_bytes = opt_nbt_bytes_tokens(item.nbt_bytes.as_ref());
    quote! {
        NetworkItemDescriptor {
            id: #id,
            stack_size: #stack_size,
            aux_value: #aux_value,
            block_runtime_id: #block_runtime_id,
            //nbt_data: #nbt_data,
        }
    }
}

fn item_descriptor_slice_tokens(items: &[NetworkItemDescriptor]) -> TokenStream {
    let len = items.len();
    let entries = items.iter().map(item_descriptor_tokens);
    quote! { &[#(#entries),*] }
}

fn parse_unlock_requirement(unlock_context: Option<&str>) -> Option<RecipeUnlockRequirement> {
    let context = match unlock_context? {
        "ALWAYS_UNLOCKED" => UnlockingContext::AlwaysUnlocked,
        "PLAYER_IN_WATER" => UnlockingContext::PlayerInWater,
        "PLAYER_HAS_MANY_ITEMS" => UnlockingContext::PlayerHasManyItems,
        other => panic!("Unknown unlock_context '{other}' in recipe"),
    };
    Some(RecipeUnlockRequirement { context })
}

fn unlocking_context_tokens(context: &UnlockingContext) -> TokenStream {
    match context {
        UnlockingContext::None => quote! { UnlockingContext::None },
        UnlockingContext::AlwaysUnlocked => quote! { UnlockingContext::AlwaysUnlocked },
        UnlockingContext::PlayerInWater => quote! { UnlockingContext::PlayerInWater },
        UnlockingContext::PlayerHasManyItems => quote! { UnlockingContext::PlayerHasManyItems },
    }
}

fn unlock_requirement_tokens(req: Option<&RecipeUnlockRequirement>) -> TokenStream {
    match req {
        Some(req) => {
            let context = unlocking_context_tokens(&req.context);
            quote! { Some(RecipeUnlockRequirement { context: #context }) }
        }
        None => quote! { None },
    }
}

pub fn build() -> TokenStream {
    let runtime_items = load_runtime_items();
    let block_runtime_ids = load_block_runtime_ids();

    let gz_bytes = fs::read("../../assets/bedrock/recipes.json.gz")
        .expect("Failed to read bedrock/recipes.json.gz");
    let mut json_str = String::new();
    GzDecoder::new(gz_bytes.as_slice())
        .read_to_string(&mut json_str)
        .expect("Failed to decompress bedrock/recipes.json.gz");
    let doc: RecipesDocumentJson =
        serde_json::from_str(&json_str).expect("Failed to parse bedrock/recipes.json.gz");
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

    let mut next_net_id = 1u32;

    let mut shaped_data = Vec::with_capacity(shaped_entries.len());
    for recipe in &shaped_entries {
        let height = recipe.shape.len();
        let width = recipe.shape.first().map_or(0, String::len);
        assert!(
            height > 0 && width > 0,
            "Empty shape in shaped recipe {}",
            recipe.id
        );

        let mut input = Vec::with_capacity(width * height);
        for row in &recipe.shape {
            assert_eq!(
                row.len(),
                width,
                "Inconsistent row width in shaped recipe {}",
                recipe.id
            );
            for symbol in row.chars() {
                if symbol == ' ' {
                    input.push(empty_ingredient());
                } else {
                    let mut key_buf = [0u8; 4];
                    let key = symbol.encode_utf8(&mut key_buf);
                    let ingredient = recipe.input.get(key).unwrap_or_else(|| {
                        panic!("Missing shaped key '{symbol}' in recipe {}", recipe.id)
                    });
                    input.push(parse_and_validate_ingredient(ingredient, &runtime_items));
                }
            }
        }

        let output = recipe
            .output
            .iter()
            .map(|item| build_network_item_descriptor(item, &runtime_items, &block_runtime_ids))
            .collect();

        let net_id = next_net_id;
        next_net_id += 1;

        shaped_data.push(ShapedRecipePayload {
            recipe_id: recipe.id.clone(),
            width: i32::try_from(width).expect("shaped width fits in i32"),
            height: i32::try_from(height).expect("shaped height fits in i32"),
            input,
            output,
            uuid: recipe_uuid(net_id, &recipe.block, &recipe.id),
            block: recipe.block.clone(),
            priority: recipe.priority,
            assume_symmetry: recipe.assume_symmetry,
            unlock_requirement: parse_unlock_requirement(recipe.unlock_context.as_deref()),
            recipe_network_id: net_id,
        });
    }

    let mut shapeless_data = Vec::with_capacity(shapeless_entries.len());
    let mut stonecutter_recipes = Vec::new();
    for recipe in &shapeless_entries {
        let net_id = next_net_id;
        next_net_id += 1;
        if recipe.block == "stonecutter" {
            let output = recipe
                .output
                .first()
                .expect("Stonecutter recipe missing output");
            stonecutter_recipes.push(StonecutterMeta {
                network_id: net_id,
                output_item_id: output.legacy_id,
                output_aux_value: output.damage,
            });
        }

        let input = recipe
            .input
            .iter()
            .map(|ing| parse_and_validate_ingredient(ing, &runtime_items))
            .collect();
        let output = recipe
            .output
            .iter()
            .map(|item| build_network_item_descriptor(item, &runtime_items, &block_runtime_ids))
            .collect();

        shapeless_data.push(ShapelessRecipePayload {
            recipe_id: recipe.id.clone(),
            input,
            output,
            uuid: recipe_uuid(net_id, &recipe.block, &recipe.id),
            block: recipe.block.clone(),
            priority: recipe.priority,

            unlock_requirement: parse_unlock_requirement(recipe.unlock_context.as_deref()),
            recipe_network_id: net_id,
        });
    }

    let mut multi_data = Vec::with_capacity(multi_entries.len());
    for recipe in &multi_entries {
        let net_id = next_net_id;
        next_net_id += 1;
        multi_data.push(MultiRecipePayload {
            multi_recipe_uuid: recipe.uuid,
            net_id,
        });
    }

    let mut user_data_shapeless_data = Vec::with_capacity(user_data_shapeless_entries.len());
    for recipe in &user_data_shapeless_entries {
        let net_id = next_net_id;
        next_net_id += 1;
        let input = recipe
            .input
            .iter()
            .map(|ing| parse_and_validate_ingredient(ing, &runtime_items))
            .collect();
        let output = recipe
            .output
            .iter()
            .map(|item| build_network_item_descriptor(item, &runtime_items, &block_runtime_ids))
            .collect();

        user_data_shapeless_data.push(ShapelessRecipePayload {
            recipe_id: recipe.id.clone(),
            input,
            output,
            uuid: recipe_uuid(net_id, &recipe.block, &recipe.id),
            block: recipe.block.clone(),
            priority: recipe.priority,
            unlock_requirement: parse_unlock_requirement(recipe.unlock_context.as_deref()),
            recipe_network_id: net_id,
        });
    }

    let mut smithing_transform_data = Vec::with_capacity(smithing_transform_entries.len());
    for recipe in &smithing_transform_entries {
        let net_id = next_net_id;
        next_net_id += 1;
        smithing_transform_data.push(SmithingTransformRecipePayload {
            recipe_id: format!("{}_smithing", recipe.output.id),
            template_ingredient: parse_and_validate_ingredient(
                &recipe.input.template,
                &runtime_items,
            ),
            base_ingredient: parse_and_validate_ingredient(&recipe.input.base, &runtime_items),
            addition_ingredient: parse_and_validate_ingredient(
                &recipe.input.addition,
                &runtime_items,
            ),
            result: build_network_item_descriptor(
                &recipe.output,
                &runtime_items,
                &block_runtime_ids,
            ),
            tag: recipe.block.clone(),
            net_id,
        });
    }

    let mut smithing_trim_data = Vec::with_capacity(smithing_trim_entries.len());
    for (idx, recipe) in smithing_trim_entries.iter().enumerate() {
        let net_id = next_net_id;
        next_net_id += 1;
        let recipe_id = if idx == 0 {
            "minecraft:smithing_armor_trim".to_string()
        } else {
            format!("minecraft:smithing_armor_trim_{idx}")
        };
        smithing_trim_data.push(SmithingTrimRecipePayload {
            recipe_id,
            template_ingredient: parse_and_validate_ingredient(
                &recipe.input.template,
                &runtime_items,
            ),
            base_ingredient: parse_and_validate_ingredient(&recipe.input.base, &runtime_items),
            addition_ingredient: parse_and_validate_ingredient(
                &recipe.input.addition,
                &runtime_items,
            ),
            tag: recipe.block.clone(),
            net_id,
        });
    }

    let potion_mix_data: Vec<PotionMixDataEntry> =
        doc.potion_mixes
            .iter()
            .map(|mix| {
                let from_potion_id =
                    i32::from(*runtime_items.get(&mix.input_id).unwrap_or_else(|| {
                        panic!("Missing runtime item state for {}", mix.input_id)
                    }));
                let reagent_item_id =
                    i32::from(*runtime_items.get(&mix.reagent_id).unwrap_or_else(|| {
                        panic!("Missing runtime item state for {}", mix.reagent_id)
                    }));
                let to_potion_id =
                    i32::from(*runtime_items.get(&mix.output_id).unwrap_or_else(|| {
                        panic!("Missing runtime item state for {}", mix.output_id)
                    }));
                PotionMixDataEntry {
                    from_potion_id,
                    from_item_aux: mix.input_meta,
                    reagent_item_id,
                    reagent_item_aux: mix.reagent_meta,
                    to_potion_id,
                    to_item_aux: mix.output_meta,
                }
            })
            .collect();

    let container_mix_data: Vec<ContainerMixDataEntry> =
        doc.container_mixes
            .iter()
            .map(|mix| {
                let from_item_id =
                    i32::from(*runtime_items.get(&mix.input_id).unwrap_or_else(|| {
                        panic!("Missing runtime item state for {}", mix.input_id)
                    }));
                let reagent_item_id =
                    i32::from(*runtime_items.get(&mix.reagent_id).unwrap_or_else(|| {
                        panic!("Missing runtime item state for {}", mix.reagent_id)
                    }));
                let to_item_id =
                    i32::from(*runtime_items.get(&mix.output_id).unwrap_or_else(|| {
                        panic!("Missing runtime item state for {}", mix.output_id)
                    }));
                ContainerMixDataEntry {
                    from_item_id,
                    reagent_item_id,
                    to_item_id,
                }
            })
            .collect();

    let shaped_len = shaped_data.len();
    let shaped_tokens = shaped_data.iter().map(|r| {
        let recipe_id = r.recipe_id.as_str();
        let width = r.width;
        let height = r.height;
        let input = ingredient_slice_tokens(&r.input);
        let output = item_descriptor_slice_tokens(&r.output);
        let uuid = uuid_tokens(r.uuid);
        let block = r.block.as_str();
        let priority = r.priority;
        let assume_symmetry = r.assume_symmetry;
        let unlock_requirement = unlock_requirement_tokens(r.unlock_requirement.as_ref());
        let recipe_network_id = r.recipe_network_id;
        quote! {
            ShapedRecipePayload {
                recipe_id: #recipe_id,
                width: #width,
                height: #height,
                input: #input,
                output: #output,
                uuid: #uuid,
                block: #block,
                priority: #priority,
                assume_symmetry: #assume_symmetry,
                unlock_requirement: #unlock_requirement,
                recipe_network_id: #recipe_network_id,
            }
        }
    });

    let shapeless_len = shapeless_data.len();
    let shapeless_tokens = shapeless_data.iter().map(|r| {
        let recipe_id = r.recipe_id.as_str();
        let input = ingredient_slice_tokens(&r.input);
        let output = item_descriptor_slice_tokens(&r.output);
        let uuid = uuid_tokens(r.uuid);
        let block = r.block.as_str();
        let priority = r.priority;
        let unlock_requirement = unlock_requirement_tokens(r.unlock_requirement.as_ref());
        let recipe_network_id = r.recipe_network_id;
        quote! {
            ShapelessRecipePayload {
                recipe_id: #recipe_id,
                input: #input,
                output: #output,
                uuid: #uuid,
                block: #block,
                priority: #priority,
                unlock_requirement: #unlock_requirement,
                recipe_network_id: #recipe_network_id,
            }
        }
    });

    let multi_len = multi_data.len();
    let multi_tokens = multi_data.iter().map(|r| {
        let multi_recipe_uuid = uuid_tokens(r.multi_recipe_uuid);
        let net_id = r.net_id;
        quote! {
            MultiRecipePayload {
                multi_recipe_uuid: #multi_recipe_uuid,
                net_id: #net_id,
            }
        }
    });

    let user_data_shapeless_len = user_data_shapeless_data.len();
    let user_data_shapeless_tokens = user_data_shapeless_data.iter().map(|r| {
        let recipe_id = r.recipe_id.as_str();
        let input = ingredient_slice_tokens(&r.input);
        let output = item_descriptor_slice_tokens(&r.output);
        let uuid = uuid_tokens(r.uuid);
        let block = r.block.as_str();
        let priority = r.priority;
        let unlock_requirement = unlock_requirement_tokens(r.unlock_requirement.as_ref());
        let recipe_network_id = r.recipe_network_id;
        quote! {
            ShapelessRecipePayload {
                recipe_id: #recipe_id,
                input: #input,
                output: #output,
                uuid: #uuid,
                block: #block,
                priority: #priority,
                unlock_requirement: #unlock_requirement,
                recipe_network_id: #recipe_network_id,
            }
        }
    });

    let smithing_transform_len = smithing_transform_data.len();
    let smithing_transform_tokens = smithing_transform_data.iter().map(|r| {
        let recipe_id = r.recipe_id.as_str();
        let template_ingredient = ingredient_tokens(&r.template_ingredient);
        let base_ingredient = ingredient_tokens(&r.base_ingredient);
        let addition_ingredient = ingredient_tokens(&r.addition_ingredient);
        let result = item_descriptor_tokens(&r.result);
        let tag = r.tag.as_str();
        let net_id = r.net_id;
        quote! {
            SmithingTransformRecipePayload {
                recipe_id: #recipe_id,
                template_ingredient: #template_ingredient,
                base_ingredient: #base_ingredient,
                addition_ingredient: #addition_ingredient,
                result: #result,
                tag: #tag,
                net_id: #net_id,
            }
        }
    });

    let smithing_trim_len = smithing_trim_data.len();
    let smithing_trim_tokens = smithing_trim_data.iter().map(|r| {
        let recipe_id = r.recipe_id.as_str();
        let template_ingredient = ingredient_tokens(&r.template_ingredient);
        let base_ingredient = ingredient_tokens(&r.base_ingredient);
        let addition_ingredient = ingredient_tokens(&r.addition_ingredient);
        let tag = r.tag.as_str();
        let net_id = r.net_id;
        quote! {
            SmithingTrimRecipePayload {
                recipe_id: #recipe_id,
                template_ingredient: #template_ingredient,
                base_ingredient: #base_ingredient,
                addition_ingredient: #addition_ingredient,
                tag: #tag,
                net_id: #net_id,
            }
        }
    });

    let potion_mix_len = potion_mix_data.len();
    let potion_mix_tokens = potion_mix_data.iter().map(|m| {
        let from_potion_id = m.from_potion_id;
        let from_item_aux = m.from_item_aux;
        let reagent_item_id = m.reagent_item_id;
        let reagent_item_aux = m.reagent_item_aux;
        let to_potion_id = m.to_potion_id;
        let to_item_aux = m.to_item_aux;
        quote! {
            PotionMixDataEntry {
                from_potion_id: #from_potion_id,
                from_item_aux: #from_item_aux,
                reagent_item_id: #reagent_item_id,
                reagent_item_aux: #reagent_item_aux,
                to_potion_id: #to_potion_id,
                to_item_aux: #to_item_aux,
            }
        }
    });

    let container_mix_len = container_mix_data.len();
    let container_mix_tokens = container_mix_data.iter().map(|m| {
        let from_item_id = m.from_item_id;
        let reagent_item_id = m.reagent_item_id;
        let to_item_id = m.to_item_id;
        quote! {
            ContainerMixDataEntry {
                from_item_id: #from_item_id,
                reagent_item_id: #reagent_item_id,
                to_item_id: #to_item_id,
            }
        }
    });

    let stonecutter_len = stonecutter_recipes.len();
    let stonecutter_tokens = stonecutter_recipes.iter().map(|entry| {
        let network_id = entry.network_id;
        let output_item_id = entry.output_item_id;
        let output_aux_value = entry.output_aux_value;
        quote! {
            StonecutterRecipe {
                network_id: #network_id,
                output_item_id: #output_item_id,
                output_aux_value: #output_aux_value,
            }
        }
    });

    quote! {
        pub enum ItemDescriptor {
            Empty,
            ItemName {
                full_name: &'static str,
                aux_value: i32,
            },
            // Molang {
            //     tag_expression: &'static str,
            //     molang_version: MolangVersion,
            // },
            ItemTag {
                item_tag: &'static str,
            },
        }

        pub struct RecipeIngredient {
            pub descriptor: ItemDescriptor,
            pub stack_size: u16,
        }

        pub struct NetworkItemDescriptor {
            pub id: i32,
            pub stack_size: u16,
            pub aux_value: u32,
            pub block_runtime_id: i32,

            // TODO: after NBT exists
            //pub nbt_data: NbtInit,

            //pub place_on_blocks: &'static [&'static str],
            //pub destroy_blocks: &'static [&'static str],
            //pub shield_blocking_tick: Option<i64>,
        }

        pub enum UnlockingContext {
            None,
            AlwaysUnlocked,
            PlayerInWater,
            PlayerHasManyItems,
        }

        pub struct RecipeUnlockRequirement {
            pub context: UnlockingContext,
            // pub ingredients: Option<&'static [RecipeIngredient]>,
        }

        pub struct ShapedRecipePayload {
            pub recipe_id: &'static str,
            pub width: i32,
            pub height: i32,
            pub input: &'static [RecipeIngredient],
            pub output: &'static [NetworkItemDescriptor],
            pub uuid: uuid::Uuid,
            pub block: &'static str,
            pub priority: i32,
            pub assume_symmetry: bool,
            pub unlock_requirement: Option<RecipeUnlockRequirement>,
            pub recipe_network_id: u32,
        }

        pub struct ShapelessRecipePayload {
            pub recipe_id: &'static str,
            pub input: &'static [RecipeIngredient],
            pub output: &'static [NetworkItemDescriptor],
            pub uuid: uuid::Uuid,
            pub block: &'static str,
            pub priority: i32,
            pub unlock_requirement: Option<RecipeUnlockRequirement>,
            pub recipe_network_id: u32,
        }

        pub struct MultiRecipePayload {
            pub multi_recipe_uuid: uuid::Uuid,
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

        pub struct StonecutterRecipe {
            pub network_id: u32,
            pub output_item_id: i16,
            pub output_aux_value: u32,
        }

        pub const NEXT_RECIPE_NETWORK_ID: u32 = #next_net_id;

        pub const SHAPED_RECIPES: &[ShapedRecipePayload; #shaped_len] = &[
            #(#shaped_tokens),*
        ];

        pub const SHAPELESS_RECIPES: &[ShapelessRecipePayload; #shapeless_len] = &[
            #(#shapeless_tokens),*
        ];

        pub const MULTI_RECIPES: &[MultiRecipePayload; #multi_len] = &[
            #(#multi_tokens),*
        ];

        pub const USER_DATA_SHAPELESS_RECIPES: &[ShapelessRecipePayload; #user_data_shapeless_len] = &[
            #(#user_data_shapeless_tokens),*
        ];

        pub const SMITHING_TRANSFORM_RECIPES: &[SmithingTransformRecipePayload; #smithing_transform_len] = &[
            #(#smithing_transform_tokens),*
        ];

        pub const SMITHING_TRIM_RECIPES: &[SmithingTrimRecipePayload; #smithing_trim_len] = &[
            #(#smithing_trim_tokens),*
        ];

        pub const POTION_MIXES: &[PotionMixDataEntry; #potion_mix_len] = &[
            #(#potion_mix_tokens),*
        ];

        pub const CONTAINER_MIXES: &[ContainerMixDataEntry; #container_mix_len] = &[
            #(#container_mix_tokens),*
        ];

        pub const STONECUTTER_RECIPES: &[StonecutterRecipe; #stonecutter_len] = &[
            #(#stonecutter_tokens),*
        ];
    }
}
