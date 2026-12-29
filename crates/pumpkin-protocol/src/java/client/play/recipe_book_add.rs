use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::packet::clientbound::play::RECIPE_BOOK_ADD;
use pumpkin_data::recipes::{
    CookingRecipeType, CraftingRecipeTypes, RECIPES_COOKING, RECIPES_CRAFTING, RecipeCategoryTypes,
    RecipeIngredientTypes, RecipeResultStruct,
};
use pumpkin_macros::java_packet;
use pumpkin_util::version::JavaMinecraftVersion;
use std::borrow::Cow;
use std::{collections::HashMap, io::Write};

use crate::codec::item_stack_seralizer::ItemStackTemplateSerializer;
use crate::{ClientPacket, MultiVersionJavaPacket, VarInt, WritingError, ser::NetworkWriteExt};

// Recipe Display type IDs
const RECIPE_DISPLAY_SHAPELESS: i32 = 0;
const RECIPE_DISPLAY_SHAPED: i32 = 1;
const RECIPE_DISPLAY_FURNACE: i32 = 2;

// Slot Display base type IDs (26.2)
const SLOT_DISPLAY_EMPTY: u32 = 0;
const SLOT_DISPLAY_ANY_FUEL: u32 = 1;
const SLOT_DISPLAY_ITEM: u32 = 4;
const SLOT_DISPLAY_ITEM_STACK: u32 = 5;
const SLOT_DISPLAY_COMPOSITE: u32 = 10;

const ENTRY_FLAG_NOTIFICATION: u8 = 0x01;
const ENTRY_FLAG_HIGHLIGHT: u8 = 0x02;

// RecipeBookCategory IDs
const CATEGORY_CRAFTING_BUILDING: i32 = 0;
const CATEGORY_CRAFTING_REDSTONE: i32 = 1;
const CATEGORY_CRAFTING_EQUIPMENT: i32 = 2;
const CATEGORY_CRAFTING_MISC: i32 = 3;
const CATEGORY_FURNACE_FOOD: i32 = 4;
const CATEGORY_FURNACE_BLOCKS: i32 = 5;
const CATEGORY_FURNACE_MISC: i32 = 6;
const CATEGORY_BLAST_FURNACE_BLOCKS: i32 = 7;
const CATEGORY_BLAST_FURNACE_MISC: i32 = 8;
const CATEGORY_SMOKER_FOOD: i32 = 9;
const CATEGORY_CAMPFIRE: i32 = 12;

use crate::codec::recipe::DynamicRecipe;

/// Returns whether a dynamic recipe is serialized into the Java recipe book.
#[must_use]
pub const fn is_recipe_book_dynamic(recipe: &DynamicRecipe) -> bool {
    matches!(
        recipe,
        DynamicRecipe::Crafting(_) | DynamicRecipe::Cooking(_)
    )
}

/// Resolves a dynamic recipe by its 0-based offset among recipes serialized into the Java recipe book.
#[must_use]
pub fn resolve_dynamic_recipe_by_display_offset(
    dynamic_recipes: &[DynamicRecipe],
    offset: usize,
) -> Option<&DynamicRecipe> {
    dynamic_recipes
        .iter()
        .filter(|recipe| is_recipe_book_dynamic(recipe))
        .nth(offset)
}

/// Clientbound packet that adds recipes to the client's recipe book.
/// `replace = true` means the client replaces its current recipe list.
#[java_packet(RECIPE_BOOK_ADD)]
pub struct CRecipeBookAdd<'a> {
    pub replace: bool,
    pub dynamic_recipes: &'a [DynamicRecipe],
}

impl<'a> CRecipeBookAdd<'a> {
    #[must_use]
    pub const fn new(replace: bool, dynamic_recipes: &'a [DynamicRecipe]) -> Self {
        Self {
            replace,
            dynamic_recipes,
        }
    }
}

/// Returns the total number of vanilla recipes serialized into the Java recipe book
/// (displayable crafting + cooking recipes).
#[must_use]
pub fn vanilla_recipe_book_display_count() -> usize {
    RECIPES_CRAFTING
        .iter()
        .filter(|r| r.is_recipe_book_displayable())
        .count()
        + RECIPES_COOKING.len()
}

/// Builds a per-display-ID visibility mask for vanilla recipe book entries in stable order.
#[must_use]
pub fn build_vanilla_visibility_mask(is_visible: impl Fn(&str) -> bool) -> Vec<bool> {
    let mut mask = Vec::with_capacity(vanilla_recipe_book_display_count());
    for recipe in RECIPES_CRAFTING {
        if recipe.is_recipe_book_displayable() {
            mask.push(is_visible(recipe.recipe_id()));
        }
    }
    for recipe in RECIPES_COOKING {
        mask.push(is_visible(recipe.recipe_id()));
    }
    mask
}

/// Resolves all stable Java recipe book display IDs matching a normalized recipe ID
/// (`"minecraft:<path>"` or `"<ns>:<path>"`) across both vanilla and dynamic recipes.
#[must_use]
pub fn resolve_recipe_book_display_ids(
    recipe_id: &str,
    dynamic_recipes: &[DynamicRecipe],
) -> Vec<i32> {
    let mut ids = Vec::new();
    let mut display_id: i32 = 0;
    for recipe in RECIPES_CRAFTING {
        if !recipe.is_recipe_book_displayable() {
            continue;
        }
        if recipe.recipe_id() == recipe_id {
            ids.push(display_id);
        }
        display_id += 1;
    }
    for recipe in RECIPES_COOKING {
        if recipe.recipe_id() == recipe_id {
            ids.push(display_id);
        }
        display_id += 1;
    }
    for recipe in dynamic_recipes {
        if !is_recipe_book_dynamic(recipe) {
            continue;
        }
        if recipe.recipe_id().is_some_and(|id| {
            id == recipe_id
                || (!id.contains(':')
                    && recipe_id
                        .strip_prefix("minecraft:")
                        .is_some_and(|stripped| stripped == id))
        }) {
            ids.push(display_id);
        }
        display_id += 1;
    }
    ids
}

/// Resolves the first stable Java recipe book display ID for a normalized recipe ID.
#[must_use]
pub fn resolve_recipe_book_display_id(
    recipe_id: &str,
    dynamic_recipes: &[DynamicRecipe],
) -> Option<i32> {
    resolve_recipe_book_display_ids(recipe_id, dynamic_recipes)
        .into_iter()
        .next()
}

/// Variant of [`CRecipeBookAdd`] that skips recipes where their visibility flag is `false`
/// while preserving each recipe's stable global display ID.
pub struct CRecipeBookAddFiltered<'a> {
    pub replace: bool,
    pub dynamic_recipes: &'a [DynamicRecipe],
    pub visibility: &'a [bool],
    pub vanilla_visibility: Option<&'a [bool]>,
}

impl<'a> CRecipeBookAddFiltered<'a> {
    #[must_use]
    pub const fn new(
        replace: bool,
        dynamic_recipes: &'a [DynamicRecipe],
        visibility: &'a [bool],
    ) -> Self {
        Self {
            replace,
            dynamic_recipes,
            visibility,
            vanilla_visibility: None,
        }
    }

    #[must_use]
    pub const fn with_vanilla_visibility(mut self, vanilla_visibility: &'a [bool]) -> Self {
        self.vanilla_visibility = Some(vanilla_visibility);
        self
    }
}

impl MultiVersionJavaPacket for CRecipeBookAddFiltered<'_> {
    fn to_id(version: JavaMinecraftVersion) -> i32 {
        CRecipeBookAdd::to_id(version)
    }
}

impl ClientPacket for CRecipeBookAddFiltered<'_> {
    fn write_packet_data(
        &self,
        write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        write_recipe_book_add(
            self.replace,
            self.dynamic_recipes,
            self.vanilla_visibility,
            Some(self.visibility),
            write,
            *version,
        )
    }
}

fn write_item_slot_display(
    write: &mut impl Write,
    item: &Item,
    _version: JavaMinecraftVersion,
) -> Result<(), WritingError> {
    write.write_var_int(&VarInt(SLOT_DISPLAY_ITEM as i32))?;
    write.write_var_int(&VarInt(item.id as i32))?;
    Ok(())
}

fn write_item_stack_slot_display(
    write: &mut impl Write,
    item: &Item,
    count: u8,
    version: JavaMinecraftVersion,
) -> Result<(), WritingError> {
    let static_item = Item::from_id(item.id)
        .ok_or_else(|| WritingError::Message(format!("item id {} must exist", item.id)))?;
    let stack = ItemStack::new(count, static_item);
    // A result without an `id` lowers to air, which vanilla rejects as an item stack
    if stack.is_empty() {
        return write_empty_slot_display(write, version);
    }
    write.write_var_int(&VarInt(SLOT_DISPLAY_ITEM_STACK as i32))?;
    ItemStackTemplateSerializer::from(stack).write_with_version(write, &version)
}

fn write_empty_slot_display(
    write: &mut impl Write,
    _version: JavaMinecraftVersion,
) -> Result<(), WritingError> {
    write.write_var_int(&VarInt(SLOT_DISPLAY_EMPTY as i32))?;
    Ok(())
}

fn write_any_fuel_slot_display(
    write: &mut impl Write,
    _version: JavaMinecraftVersion,
) -> Result<(), WritingError> {
    write.write_var_int(&VarInt(SLOT_DISPLAY_ANY_FUEL as i32))?;
    Ok(())
}

pub(super) fn resolve_item_tag(tag: &str) -> Option<Vec<&'static Item>> {
    let tag = tag.strip_prefix('#').unwrap_or(tag);
    let full_tag = if tag.contains(':') {
        Cow::Borrowed(tag)
    } else {
        Cow::Owned(format!("minecraft:{tag}"))
    };

    let item_names =
        pumpkin_data::tag::get_tag_values(pumpkin_data::tag::RegistryKey::Item, full_tag.as_ref())?;

    let mut items = Vec::new();
    for name in item_names.iter() {
        let key = name.strip_prefix("minecraft:").unwrap_or(name);
        if let Some(item) = Item::from_registry_key(key) {
            items.push(item);
        }
    }
    if items.is_empty() { None } else { Some(items) }
}

fn write_ingredient_slot_display(
    write: &mut impl Write,
    ingredient: &RecipeIngredientTypes,
    version: JavaMinecraftVersion,
) -> Result<(), WritingError> {
    match ingredient {
        RecipeIngredientTypes::Simple(id) => {
            let key = id.strip_prefix("minecraft:").unwrap_or(id);
            if let Some(item) = Item::from_registry_key(key) {
                write_item_slot_display(write, item, version)?;
            } else {
                write_empty_slot_display(write, version)?;
            }
        }
        RecipeIngredientTypes::Tagged(tag) => {
            if let Some(items) = resolve_item_tag(tag) {
                if items.len() == 1 {
                    write_item_slot_display(write, items[0], version)?;
                } else {
                    write.write_var_int(&VarInt(SLOT_DISPLAY_COMPOSITE as i32))?;
                    write.write_var_int(&VarInt(items.len() as i32))?;
                    for item in &items {
                        write_item_slot_display(write, item, version)?;
                    }
                }
            } else {
                write_empty_slot_display(write, version)?;
            }
        }
        RecipeIngredientTypes::OneOf(ids) => {
            let mut items: Vec<&Item> = Vec::new();
            for id in *ids {
                let key = id.strip_prefix("minecraft:").unwrap_or(id);
                if let Some(item) = Item::from_registry_key(key) {
                    items.push(item);
                }
            }
            if items.is_empty() {
                write_empty_slot_display(write, version)?;
            } else if items.len() == 1 {
                write_item_slot_display(write, items[0], version)?;
            } else {
                write.write_var_int(&VarInt(SLOT_DISPLAY_COMPOSITE as i32))?;
                write.write_var_int(&VarInt(items.len() as i32))?;
                for item in &items {
                    write_item_slot_display(write, item, version)?;
                }
            }
        }
    }
    Ok(())
}

/// Write a single Ingredient as a `HolderSet`<Item> for craftingRequirements.
///
/// Vanilla wire format for `ByteBufCodecs.holderSet(Registries.ITEM)`:
///   VarInt(0)     -> named tag reference (followed by `ResourceLocation`)
///   VarInt(n + 1) -> direct list of n item IDs
pub(super) fn write_ingredient_holderset(
    write: &mut impl Write,
    ingredient: &RecipeIngredientTypes,
) -> Result<(), WritingError> {
    match ingredient {
        RecipeIngredientTypes::Simple(id) => {
            let key = id.strip_prefix("minecraft:").unwrap_or(id);
            // 1 item -> VarInt(1 + 1) = VarInt(2)
            write.write_var_int(&VarInt(2))?;
            if let Some(item) = Item::from_registry_key(key) {
                write.write_var_int(&VarInt(item.id as i32))?;
            } else {
                // Non-empty fallback item to prevent client UnsupportedOperationException
                write.write_var_int(&VarInt(0))?;
            }
        }
        RecipeIngredientTypes::Tagged(tag) => {
            if let Some(items) = resolve_item_tag(tag) {
                write.write_var_int(&VarInt(items.len() as i32 + 1))?;
                for item in &items {
                    write.write_var_int(&VarInt(item.id as i32))?;
                }
            } else {
                let tag = tag.strip_prefix('#').unwrap_or(tag);
                let full_tag = if tag.contains(':') {
                    tag.to_string()
                } else {
                    format!("minecraft:{tag}")
                };
                write.write_var_int(&VarInt(0))?;
                write.write_string(&full_tag)?;
            }
        }
        RecipeIngredientTypes::OneOf(ids) => {
            let items: Vec<i32> = ids
                .iter()
                .filter_map(|id| {
                    let key = id.strip_prefix("minecraft:").unwrap_or(id);
                    Item::from_registry_key(key).map(|item| item.id as i32)
                })
                .collect();
            if items.is_empty() {
                write.write_var_int(&VarInt(2))?;
                write.write_var_int(&VarInt(0))?;
            } else {
                write.write_var_int(&VarInt(items.len() as i32 + 1))?;
                for id in &items {
                    write.write_var_int(&VarInt(*id))?;
                }
            }
        }
    }
    Ok(())
}

/// Write the `craftingRequirements: Option<List<Ingredient>>` field (present).
fn write_crafting_requirements(
    write: &mut impl Write,
    slots: &[&RecipeIngredientTypes],
) -> Result<(), WritingError> {
    write.write_bool(true)?; // present
    write.write_var_int(&VarInt(slots.len() as i32))?;
    for slot in slots {
        write_ingredient_holderset(write, slot)?;
    }
    Ok(())
}

pub(super) fn write_result_slot_display(
    write: &mut impl Write,
    result: &RecipeResultStruct,
    version: JavaMinecraftVersion,
) -> Result<(), WritingError> {
    let key = result.id.strip_prefix("minecraft:").unwrap_or(result.id);
    if let Some(item) = Item::from_registry_key(key) {
        write_item_stack_slot_display(write, item, result.count, version)?;
    } else {
        write_empty_slot_display(write, version)?;
    }
    Ok(())
}

fn write_optional_var_int(write: &mut impl Write, value: Option<i32>) -> Result<(), WritingError> {
    let encoded = value.map_or(Ok(0), |v| {
        v.checked_add(1)
            .ok_or_else(|| WritingError::Message(format!("group id {v} overflow")))
    })?;
    write.write_var_int(&VarInt(encoded))?;
    Ok(())
}
const fn entry_flags(replace: bool, notification: bool, highlight: bool) -> u8 {
    if replace {
        return 0;
    }

    (if notification {
        ENTRY_FLAG_NOTIFICATION
    } else {
        0
    }) | (if highlight { ENTRY_FLAG_HIGHLIGHT } else { 0 })
}

const fn crafting_category(cat: &RecipeCategoryTypes) -> i32 {
    match cat {
        RecipeCategoryTypes::Equipment => CATEGORY_CRAFTING_EQUIPMENT,
        RecipeCategoryTypes::Building | RecipeCategoryTypes::Blocks => CATEGORY_CRAFTING_BUILDING,
        RecipeCategoryTypes::Restone => CATEGORY_CRAFTING_REDSTONE,
        RecipeCategoryTypes::Food | RecipeCategoryTypes::Misc => CATEGORY_CRAFTING_MISC,
    }
}

/// Write a single `RecipeDisplayEntry` + flags byte.
/// Returns `Ok(true)` if written, `Ok(false)` if skipped (special recipe).
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn write_entry(
    write: &mut impl Write,
    display_id: i32,
    version: JavaMinecraftVersion,
    group_id: Option<i32>,
    flags: u8,
    crafting_table: &Item,
    furnace: &Item,
    blast_furnace: &Item,
    smoker: &Item,
    campfire: &Item,
    crafting_recipe: Option<&CraftingRecipeTypes>,
    cooking_recipe: Option<(&CookingRecipeType, i32)>,
) -> Result<bool, WritingError> {
    if let Some(recipe) = crafting_recipe {
        match recipe {
            CraftingRecipeTypes::CraftingShaped {
                category,
                pattern,
                key,
                result,
                ..
            } => {
                // Compute width and height from pattern
                let height = pattern.len() as i32;
                let width = pattern.first().map_or(0, |r| r.len()) as i32;

                // RecipeDisplayId
                write.write_var_int(&VarInt(display_id))?;
                // RecipeDisplay type = shaped (1)
                write.write_var_int(&VarInt(RECIPE_DISPLAY_SHAPED))?;
                // width, height
                write.write_var_int(&VarInt(width))?;
                write.write_var_int(&VarInt(height))?;
                // ingredients: flat list, row by row
                write.write_var_int(&VarInt(width * height))?;
                for row in *pattern {
                    for ch in row.chars() {
                        if ch == ' ' {
                            write_empty_slot_display(write, version)?;
                        } else if let Some((_, ingredient)) = key.iter().find(|(k, _)| *k == ch) {
                            write_ingredient_slot_display(write, ingredient, version)?;
                        } else {
                            write_empty_slot_display(write, version)?;
                        }
                    }
                }
                // result
                write_result_slot_display(write, result, version)?;
                // craftingStation
                write_item_slot_display(write, crafting_table, version)?;
                // group: OptionalVarInt
                write_optional_var_int(write, group_id)?;
                // category
                write.write_var_int(&VarInt(crafting_category(category)))?;
                // craftingRequirements: one HolderSet per non-empty grid slot
                // (Ingredient cannot be empty, so empty slots must be excluded)
                {
                    let mut slots: Vec<&RecipeIngredientTypes> = Vec::new();
                    for row in *pattern {
                        for ch in row.chars() {
                            if ch != ' '
                                && let Some((_, ing)) = key.iter().find(|(k, _)| *k == ch)
                            {
                                slots.push(ing);
                            }
                        }
                    }
                    write_crafting_requirements(write, &slots)?;
                };
                write.write_u8(flags)?;
            }
            CraftingRecipeTypes::CraftingShapeless {
                category,
                ingredients,
                result,
                ..
            } => {
                // RecipeDisplayId
                write.write_var_int(&VarInt(display_id))?;
                // RecipeDisplay type = shapeless (0)
                write.write_var_int(&VarInt(RECIPE_DISPLAY_SHAPELESS))?;
                // ingredients list
                write.write_var_int(&VarInt(ingredients.len() as i32))?;
                for ing in *ingredients {
                    write_ingredient_slot_display(write, ing, version)?;
                }
                // result
                write_result_slot_display(write, result, version)?;
                // craftingStation
                write_item_slot_display(write, crafting_table, version)?;
                // group: OptionalVarInt
                write_optional_var_int(write, group_id)?;
                // category
                write.write_var_int(&VarInt(crafting_category(category)))?;
                // craftingRequirements: one HolderSet per ingredient
                {
                    let slots: Vec<&RecipeIngredientTypes> = ingredients.iter().collect();
                    write_crafting_requirements(write, &slots)?;
                };
                write.write_u8(flags)?;
            }
            CraftingRecipeTypes::CraftingTransmute {
                category,
                input,
                material,
                result,
                ..
            } => {
                // Transmute shown as shapeless with 2 ingredients
                write.write_var_int(&VarInt(display_id))?;
                write.write_var_int(&VarInt(RECIPE_DISPLAY_SHAPELESS))?;
                // 2 ingredients
                write.write_var_int(&VarInt(2))?;
                write_ingredient_slot_display(write, input, version)?;
                write_ingredient_slot_display(write, material, version)?;
                write_result_slot_display(write, result, version)?;
                write_item_slot_display(write, crafting_table, version)?;
                write_optional_var_int(write, group_id)?;
                write.write_var_int(&VarInt(crafting_category(category)))?;
                // craftingRequirements: input + material
                write_crafting_requirements(write, &[input, material])?;
                write.write_u8(flags)?;
            }
            // Skip special/decorated_pot recipes as they have no useful display
            CraftingRecipeTypes::CraftingDecoratedPot { .. }
            | CraftingRecipeTypes::CraftingSpecial { .. } => {
                return Ok(false);
            }
        }
        return Ok(true);
    }

    if let Some((recipe, book_category)) = cooking_recipe {
        let (cooking, station) = match recipe {
            CookingRecipeType::Smelting(r) => (r, furnace),
            CookingRecipeType::Blasting(r) => (r, blast_furnace),
            CookingRecipeType::Smoking(r) => (r, smoker),
            CookingRecipeType::CampfireCooking(r) => (r, campfire),
        };

        write.write_var_int(&VarInt(display_id))?;
        // RecipeDisplay type = furnace (2)
        write.write_var_int(&VarInt(RECIPE_DISPLAY_FURNACE))?;
        // ingredient
        write_ingredient_slot_display(write, &cooking.ingredient, version)?;
        // fuel: AnyFuel
        write_any_fuel_slot_display(write, version)?;
        // result
        write_result_slot_display(write, &cooking.result, version)?;
        // craftingStation
        write_item_slot_display(write, station, version)?;
        // duration
        write.write_var_int(&VarInt(cooking.cookingtime))?;
        // experience
        write.write_f32_be(cooking.experience)?;
        // group: OptionalVarInt
        write_optional_var_int(write, group_id)?;
        // category
        write.write_var_int(&VarInt(book_category))?;
        // craftingRequirements: the single ingredient
        write_crafting_requirements(write, &[&cooking.ingredient])?;
        write.write_u8(flags)?;
        return Ok(true);
    }

    Ok(false)
}

impl ClientPacket for CRecipeBookAdd<'_> {
    fn write_packet_data(
        &self,
        write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        write_recipe_book_add(
            self.replace,
            self.dynamic_recipes,
            None,
            None,
            write,
            *version,
        )
    }
}

#[allow(clippy::too_many_lines)]
fn write_recipe_book_add(
    replace: bool,
    dynamic_recipes: &[DynamicRecipe],
    vanilla_visibility: Option<&[bool]>,
    visibility: Option<&[bool]>,
    write: impl Write,
    version: JavaMinecraftVersion,
) -> Result<(), WritingError> {
    let mut write = write;

    // Station items (these IDs are stable across all versions we support)
    let crafting_table = Item::from_registry_key("crafting_table")
        .ok_or_else(|| WritingError::Message("crafting_table item must exist".into()))?;
    let furnace = Item::from_registry_key("furnace")
        .ok_or_else(|| WritingError::Message("furnace item must exist".into()))?;
    let blast_furnace = Item::from_registry_key("blast_furnace")
        .ok_or_else(|| WritingError::Message("blast_furnace item must exist".into()))?;
    let smoker = Item::from_registry_key("smoker")
        .ok_or_else(|| WritingError::Message("smoker item must exist".into()))?;
    let campfire = Item::from_registry_key("campfire")
        .ok_or_else(|| WritingError::Message("campfire item must exist".into()))?;

    // First pass - count visible entries across vanilla crafting, vanilla cooking, and dynamic recipes.
    let mut vanilla_count = 0usize;
    let mut vanilla_idx = 0usize;
    for recipe in RECIPES_CRAFTING {
        if !recipe.is_recipe_book_displayable() {
            continue;
        }
        if vanilla_visibility.is_none_or(|mask| mask.get(vanilla_idx).copied().unwrap_or(false)) {
            vanilla_count += 1;
        }
        vanilla_idx += 1;
    }
    for _ in RECIPES_COOKING {
        if vanilla_visibility.is_none_or(|mask| mask.get(vanilla_idx).copied().unwrap_or(false)) {
            vanilla_count += 1;
        }
        vanilla_idx += 1;
    }
    let dynamic_count = dynamic_recipes
        .iter()
        .enumerate()
        .filter(|(idx, r)| {
            is_recipe_book_dynamic(r)
                && visibility.is_none_or(|mask| mask.get(*idx).copied().unwrap_or(false))
        })
        .count();
    let total = vanilla_count + dynamic_count;

    // Entry count (VarInt)
    write.write_var_int(&VarInt(total as i32))?;

    let mut display_id: i32 = 0;
    let mut group_ids: HashMap<Cow<'_, str>, i32> = HashMap::new();
    let mut next_group_id: i32 = 0;
    let highlight = !replace;

    // Write crafting recipes
    for recipe in RECIPES_CRAFTING {
        if !recipe.is_recipe_book_displayable() {
            continue;
        }
        let current_display_id = display_id;
        display_id += 1;
        if vanilla_visibility.is_some_and(|mask| {
            !mask
                .get(current_display_id as usize)
                .copied()
                .unwrap_or(false)
        }) {
            continue;
        }
        let (group, notification) = match recipe {
            CraftingRecipeTypes::CraftingShaped {
                group,
                show_notification,
                ..
            } => (group.map(Cow::Borrowed), *show_notification),
            CraftingRecipeTypes::CraftingShapeless { group, .. }
            | CraftingRecipeTypes::CraftingTransmute { group, .. } => {
                (group.map(Cow::Borrowed), true)
            }
            CraftingRecipeTypes::CraftingDecoratedPot { .. }
            | CraftingRecipeTypes::CraftingSpecial { .. } => (None, true),
        };
        let group_id = resolve_group_id_owned(&mut group_ids, &mut next_group_id, group);
        let flags = entry_flags(replace, notification, highlight);
        write_entry(
            &mut write,
            current_display_id,
            version,
            group_id,
            flags,
            crafting_table,
            furnace,
            blast_furnace,
            smoker,
            campfire,
            Some(recipe),
            None,
        )?;
    }

    // Write cooking recipes
    for recipe in RECIPES_COOKING {
        let current_display_id = display_id;
        display_id += 1;
        if vanilla_visibility.is_some_and(|mask| {
            !mask
                .get(current_display_id as usize)
                .copied()
                .unwrap_or(false)
        }) {
            continue;
        }
        let (book_category, group) = match recipe {
            CookingRecipeType::Smelting(r) => (
                match r.category {
                    RecipeCategoryTypes::Food => CATEGORY_FURNACE_FOOD,
                    RecipeCategoryTypes::Blocks => CATEGORY_FURNACE_BLOCKS,
                    _ => CATEGORY_FURNACE_MISC,
                },
                r.group,
            ),
            CookingRecipeType::Blasting(r) => (
                match r.category {
                    RecipeCategoryTypes::Blocks => CATEGORY_BLAST_FURNACE_BLOCKS,
                    _ => CATEGORY_BLAST_FURNACE_MISC,
                },
                r.group,
            ),
            CookingRecipeType::Smoking(r) => (CATEGORY_SMOKER_FOOD, r.group),
            CookingRecipeType::CampfireCooking(r) => (CATEGORY_CAMPFIRE, r.group),
        };
        let group_id =
            resolve_group_id_owned(&mut group_ids, &mut next_group_id, group.map(Cow::Borrowed));
        let flags = entry_flags(replace, true, highlight);
        write_entry(
            &mut write,
            current_display_id,
            version,
            group_id,
            flags,
            crafting_table,
            furnace,
            blast_furnace,
            smoker,
            campfire,
            None,
            Some((recipe, book_category)),
        )?;
    }

    // Write dynamic recipes
    for (idx, recipe) in dynamic_recipes.iter().enumerate() {
        if !is_recipe_book_dynamic(recipe) {
            // Non-crafting/cooking recipes are not displayed in the recipe book
            continue;
        }
        let current_display_id = display_id;
        display_id += 1;
        if visibility.is_some_and(|mask| !mask.get(idx).copied().unwrap_or(false)) {
            continue;
        }
        match recipe {
            DynamicRecipe::Crafting(crafting) => {
                let (group, flags) = match crafting {
                    crate::codec::recipe::OwnedCraftingRecipe::Shaped {
                        group,
                        show_notification,
                        ..
                    }
                    | crate::codec::recipe::OwnedCraftingRecipe::Shapeless {
                        group,
                        show_notification,
                        ..
                    } => (
                        group.as_deref().map(Cow::Borrowed),
                        entry_flags(replace, *show_notification, highlight),
                    ),
                    crate::codec::recipe::OwnedCraftingRecipe::Transmute { group, .. } => (
                        group.as_deref().map(Cow::Borrowed),
                        entry_flags(replace, true, highlight),
                    ),
                };
                let group_id = resolve_group_id_owned(&mut group_ids, &mut next_group_id, group);
                write_dynamic_crafting_entry(
                    &mut write,
                    current_display_id,
                    version,
                    group_id,
                    flags,
                    crafting_table,
                    crafting,
                )?;
            }
            DynamicRecipe::Cooking(cooking) => {
                let (book_category, group, owned_cooking) = match cooking {
                    crate::codec::recipe::OwnedCookingRecipeType::Smelting(r) => (
                        match r.category {
                            RecipeCategoryTypes::Food => CATEGORY_FURNACE_FOOD,
                            RecipeCategoryTypes::Blocks => CATEGORY_FURNACE_BLOCKS,
                            _ => CATEGORY_FURNACE_MISC,
                        },
                        r.group.as_deref().map(Cow::Borrowed),
                        r,
                    ),
                    crate::codec::recipe::OwnedCookingRecipeType::Blasting(r) => (
                        match r.category {
                            RecipeCategoryTypes::Blocks => CATEGORY_BLAST_FURNACE_BLOCKS,
                            _ => CATEGORY_BLAST_FURNACE_MISC,
                        },
                        r.group.as_deref().map(Cow::Borrowed),
                        r,
                    ),
                    crate::codec::recipe::OwnedCookingRecipeType::Smoking(r) => (
                        CATEGORY_SMOKER_FOOD,
                        r.group.as_deref().map(Cow::Borrowed),
                        r,
                    ),
                    crate::codec::recipe::OwnedCookingRecipeType::CampfireCooking(r) => {
                        (CATEGORY_CAMPFIRE, r.group.as_deref().map(Cow::Borrowed), r)
                    }
                };
                let station = match cooking {
                    crate::codec::recipe::OwnedCookingRecipeType::Smelting(_) => furnace,
                    crate::codec::recipe::OwnedCookingRecipeType::Blasting(_) => blast_furnace,
                    crate::codec::recipe::OwnedCookingRecipeType::Smoking(_) => smoker,
                    crate::codec::recipe::OwnedCookingRecipeType::CampfireCooking(_) => campfire,
                };

                let group_id = resolve_group_id_owned(&mut group_ids, &mut next_group_id, group);
                let flags = entry_flags(replace, true, highlight);
                write_dynamic_cooking_entry(
                    &mut write,
                    current_display_id,
                    version,
                    group_id,
                    flags,
                    station,
                    owned_cooking,
                    book_category,
                )?;
            }
            DynamicRecipe::Brewing(_)
            | DynamicRecipe::Stonecutting(_)
            | DynamicRecipe::SmithingTransform(_)
            | DynamicRecipe::SmithingTrim(_)
            | DynamicRecipe::SpecialCrafting(_) => {}
        }
    }

    // replace flag
    write.write_bool(replace)?;
    Ok(())
}

fn resolve_group_id_owned<'a>(
    group_ids: &mut HashMap<Cow<'a, str>, i32>,
    next_group_id: &mut i32,
    group: Option<Cow<'a, str>>,
) -> Option<i32> {
    let key = group?;
    Some(*group_ids.entry(key).or_insert_with(|| {
        let id = *next_group_id;
        *next_group_id += 1;
        id
    }))
}

fn write_dynamic_ingredient_slot_display(
    write: &mut impl Write,
    ingredient: &crate::codec::recipe::OwnedRecipeIngredient,
    version: JavaMinecraftVersion,
) -> Result<(), WritingError> {
    match ingredient {
        crate::codec::recipe::OwnedRecipeIngredient::Simple(id)
        | crate::codec::recipe::OwnedRecipeIngredient::CustomData { item: id, .. } => {
            let key = id.strip_prefix("minecraft:").unwrap_or(id);
            if let Some(item) = Item::from_registry_key(key) {
                write_item_slot_display(write, item, version)?;
            } else {
                write_empty_slot_display(write, version)?;
            }
        }
        crate::codec::recipe::OwnedRecipeIngredient::Exact(stack) => {
            if stack.is_empty() {
                write_empty_slot_display(write, version)?;
            } else {
                write.write_var_int(&VarInt(SLOT_DISPLAY_ITEM_STACK as i32))?;
                ItemStackTemplateSerializer::from(stack.clone())
                    .write_with_version(write, &version)?;
            }
        }
        crate::codec::recipe::OwnedRecipeIngredient::ExactOneOf(stacks) => {
            let non_empty: Vec<&ItemStack> = stacks.iter().filter(|s| !s.is_empty()).collect();
            if non_empty.is_empty() {
                write_empty_slot_display(write, version)?;
            } else if non_empty.len() == 1 {
                write.write_var_int(&VarInt(SLOT_DISPLAY_ITEM_STACK as i32))?;
                ItemStackTemplateSerializer::from(non_empty[0].clone())
                    .write_with_version(write, &version)?;
            } else {
                write.write_var_int(&VarInt(SLOT_DISPLAY_COMPOSITE as i32))?;
                write.write_var_int(&VarInt(non_empty.len() as i32))?;
                for stack in non_empty {
                    write.write_var_int(&VarInt(SLOT_DISPLAY_ITEM_STACK as i32))?;
                    ItemStackTemplateSerializer::from(stack.clone())
                        .write_with_version(write, &version)?;
                }
            }
        }
        crate::codec::recipe::OwnedRecipeIngredient::Tagged(tag) => {
            if let Some(items) = resolve_item_tag(tag) {
                if items.len() == 1 {
                    write_item_slot_display(write, items[0], version)?;
                } else {
                    write.write_var_int(&VarInt(SLOT_DISPLAY_COMPOSITE as i32))?;
                    write.write_var_int(&VarInt(items.len() as i32))?;
                    for item in &items {
                        write_item_slot_display(write, item, version)?;
                    }
                }
            } else {
                write_empty_slot_display(write, version)?;
            }
        }
        crate::codec::recipe::OwnedRecipeIngredient::OneOf(ids) => {
            let items: Vec<&Item> = ids
                .iter()
                .filter_map(|id| {
                    let key = id.strip_prefix("minecraft:").unwrap_or(id);
                    Item::from_registry_key(key)
                })
                .collect();

            if items.is_empty() {
                write_empty_slot_display(write, version)?;
            } else if items.len() == 1 {
                write_item_slot_display(write, items[0], version)?;
            } else {
                write.write_var_int(&VarInt(SLOT_DISPLAY_COMPOSITE as i32))?;
                write.write_var_int(&VarInt(items.len() as i32))?;
                for item in &items {
                    write_item_slot_display(write, item, version)?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn write_dynamic_ingredient_holderset(
    write: &mut impl Write,
    ingredient: &crate::codec::recipe::OwnedRecipeIngredient,
) -> Result<(), WritingError> {
    match ingredient {
        crate::codec::recipe::OwnedRecipeIngredient::Simple(id)
        | crate::codec::recipe::OwnedRecipeIngredient::CustomData { item: id, .. } => {
            let key = id.strip_prefix("minecraft:").unwrap_or(id);
            write.write_var_int(&VarInt(2))?;
            if let Some(item) = Item::from_registry_key(key) {
                write.write_var_int(&VarInt(item.id as i32))?;
            } else {
                write.write_var_int(&VarInt(0))?;
            }
        }
        crate::codec::recipe::OwnedRecipeIngredient::Exact(stack) => {
            write.write_var_int(&VarInt(2))?;
            if stack.is_empty() {
                write.write_var_int(&VarInt(0))?;
            } else {
                write.write_var_int(&VarInt(stack.item.id as i32))?;
            }
        }
        crate::codec::recipe::OwnedRecipeIngredient::ExactOneOf(stacks) => {
            let mut ids: Vec<i32> = stacks
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| s.item.id as i32)
                .collect();
            ids.sort_unstable();
            ids.dedup();
            if ids.is_empty() {
                write.write_var_int(&VarInt(2))?;
                write.write_var_int(&VarInt(0))?;
            } else {
                write.write_var_int(&VarInt(ids.len() as i32 + 1))?;
                for id in &ids {
                    write.write_var_int(&VarInt(*id))?;
                }
            }
        }
        crate::codec::recipe::OwnedRecipeIngredient::Tagged(tag) => {
            if let Some(items) = resolve_item_tag(tag) {
                write.write_var_int(&VarInt(items.len() as i32 + 1))?;
                for item in &items {
                    write.write_var_int(&VarInt(item.id as i32))?;
                }
            } else {
                let tag = tag.strip_prefix('#').unwrap_or(tag);
                let full_tag = if tag.contains(':') {
                    tag.to_string()
                } else {
                    format!("minecraft:{tag}")
                };
                write.write_var_int(&VarInt(0))?;
                write.write_string(&full_tag)?;
            }
        }
        crate::codec::recipe::OwnedRecipeIngredient::OneOf(ids) => {
            let items: Vec<i32> = ids
                .iter()
                .filter_map(|id| {
                    let key = id.strip_prefix("minecraft:").unwrap_or(id);
                    Item::from_registry_key(key).map(|item| item.id as i32)
                })
                .collect();
            if items.is_empty() {
                write.write_var_int(&VarInt(2))?;
                write.write_var_int(&VarInt(0))?;
            } else {
                write.write_var_int(&VarInt(items.len() as i32 + 1))?;
                for id in &items {
                    write.write_var_int(&VarInt(*id))?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn write_dynamic_result_slot_display(
    write: &mut impl Write,
    result: &crate::codec::recipe::OwnedRecipeResult,
    version: JavaMinecraftVersion,
) -> Result<(), WritingError> {
    let stack = result.to_item_stack();
    if stack.is_empty() {
        return write_empty_slot_display(write, version);
    }
    write.write_var_int(&VarInt(SLOT_DISPLAY_ITEM_STACK as i32))?;
    ItemStackTemplateSerializer::from(stack).write_with_version(write, &version)
}

fn write_dynamic_crafting_entry(
    write: &mut impl Write,
    display_id: i32,
    version: JavaMinecraftVersion,
    group_id: Option<i32>,
    flags: u8,
    crafting_table: &Item,
    recipe: &crate::codec::recipe::OwnedCraftingRecipe,
) -> Result<(), WritingError> {
    match recipe {
        crate::codec::recipe::OwnedCraftingRecipe::Shaped {
            category,
            pattern,
            key,
            result,
            ..
        } => {
            let height = pattern.len() as i32;
            let width = pattern.first().map_or(0, |s| s.chars().count()) as i32;

            write.write_var_int(&VarInt(display_id))?;
            write.write_var_int(&VarInt(RECIPE_DISPLAY_SHAPED))?;
            write.write_var_int(&VarInt(width))?;
            write.write_var_int(&VarInt(height))?;
            write.write_var_int(&VarInt(width * height))?;
            for row in pattern {
                for ch in row.chars() {
                    if ch == ' ' {
                        write_empty_slot_display(write, version)?;
                    } else if let Some((_, ingredient)) = key.iter().find(|(k, _)| *k == ch) {
                        write_dynamic_ingredient_slot_display(write, ingredient, version)?;
                    } else {
                        write_empty_slot_display(write, version)?;
                    }
                }
            }
            write_dynamic_result_slot_display(write, result, version)?;
            write_item_slot_display(write, crafting_table, version)?;
            write_optional_var_int(write, group_id)?;
            write.write_var_int(&VarInt(crafting_category(category)))?;

            let mut slots: Vec<&crate::codec::recipe::OwnedRecipeIngredient> = Vec::new();
            for row in pattern {
                for ch in row.chars() {
                    if ch != ' '
                        && let Some((_, ing)) = key.iter().find(|(k, _)| *k == ch)
                    {
                        slots.push(ing);
                    }
                }
            }
            write.write_bool(true)?; // present
            write.write_var_int(&VarInt(slots.len() as i32))?;
            for ing in slots {
                write_dynamic_ingredient_holderset(write, ing)?;
            }
            write.write_u8(flags)?;
        }
        crate::codec::recipe::OwnedCraftingRecipe::Shapeless {
            category,
            ingredients,
            result,
            ..
        } => {
            write.write_var_int(&VarInt(display_id))?;
            write.write_var_int(&VarInt(RECIPE_DISPLAY_SHAPELESS))?;
            write.write_var_int(&VarInt(ingredients.len() as i32))?;
            for ing in ingredients {
                write_dynamic_ingredient_slot_display(write, ing, version)?;
            }
            write_dynamic_result_slot_display(write, result, version)?;
            write_item_slot_display(write, crafting_table, version)?;
            write_optional_var_int(write, group_id)?;
            write.write_var_int(&VarInt(crafting_category(category)))?;

            write.write_bool(true)?;
            write.write_var_int(&VarInt(ingredients.len() as i32))?;
            for ing in ingredients {
                write_dynamic_ingredient_holderset(write, ing)?;
            }
            write.write_u8(flags)?;
        }
        crate::codec::recipe::OwnedCraftingRecipe::Transmute {
            category,
            input,
            material,
            result,
            ..
        } => {
            write.write_var_int(&VarInt(display_id))?;
            write.write_var_int(&VarInt(RECIPE_DISPLAY_SHAPELESS))?;
            write.write_var_int(&VarInt(2))?;
            write_dynamic_ingredient_slot_display(write, input, version)?;
            write_dynamic_ingredient_slot_display(write, material, version)?;
            write_dynamic_result_slot_display(write, result, version)?;
            write_item_slot_display(write, crafting_table, version)?;
            write_optional_var_int(write, group_id)?;
            write.write_var_int(&VarInt(crafting_category(category)))?;

            write.write_bool(true)?;
            write.write_var_int(&VarInt(2))?;
            write_dynamic_ingredient_holderset(write, input)?;
            write_dynamic_ingredient_holderset(write, material)?;
            write.write_u8(flags)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_dynamic_cooking_entry(
    write: &mut impl Write,
    display_id: i32,
    version: JavaMinecraftVersion,
    group_id: Option<i32>,
    flags: u8,
    station: &Item,
    cooking: &crate::codec::recipe::OwnedCookingRecipe,
    book_category: i32,
) -> Result<(), WritingError> {
    write.write_var_int(&VarInt(display_id))?;
    write.write_var_int(&VarInt(RECIPE_DISPLAY_FURNACE))?;
    write_dynamic_ingredient_slot_display(write, &cooking.ingredient, version)?;
    write_any_fuel_slot_display(write, version)?;
    write_dynamic_result_slot_display(write, &cooking.result, version)?;
    write_item_slot_display(write, station, version)?;
    write.write_var_int(&VarInt(cooking.cooking_time))?;
    write.write_f32_be(cooking.experience)?;
    write_optional_var_int(write, group_id)?;
    write.write_var_int(&VarInt(book_category))?;
    write.write_bool(true)?;
    write.write_var_int(&VarInt(1))?;
    write_dynamic_ingredient_holderset(write, &cooking.ingredient)?;
    write.write_u8(flags)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn air_result_writes_the_empty_slot_display() {
        let result = RecipeResultStruct {
            id: "minecraft:air",
            count: 1,
            components: &[],
        };
        for version in [JavaMinecraftVersion::V_1_21_2, JavaMinecraftVersion::V_26_4] {
            let mut bytes = Vec::new();
            write_result_slot_display(&mut bytes, &result, version).unwrap();
            assert_eq!(bytes, [SLOT_DISPLAY_EMPTY as u8]);
        }
    }

    #[test]
    fn vanilla_recipes_serialize_for_every_recipe_book_version() {
        let packet = CRecipeBookAdd::new(true, &[]);
        for version in [JavaMinecraftVersion::V_1_21_2, JavaMinecraftVersion::V_26_4] {
            packet.write_packet_data(Vec::new(), &version).unwrap();
        }
    }

    #[test]
    fn mixed_dynamic_recipes_resolve_in_serialized_book_order() {
        use crate::codec::recipe::{
            OwnedBrewingRecipe, OwnedCookingRecipe, OwnedCookingRecipeType, OwnedCraftingRecipe,
            OwnedRecipeIngredient, OwnedRecipeResult, OwnedStonecutterRecipe,
        };

        let result = OwnedRecipeResult::from_id_count("minecraft:diamond".to_string(), 1);
        let recipes = vec![
            DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
                recipe_id: "test:stonecut".to_string(),
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:stone".to_string()),
                result: result.clone(),
                permission: None,
            }),
            DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
                recipe_id: Some("test:craft_first".to_string()),
                category: RecipeCategoryTypes::Misc,
                group: None,
                show_notification: true,
                ingredients: vec![OwnedRecipeIngredient::Simple("minecraft:stick".to_string())],
                result: result.clone(),
                remainders: Vec::new(),
                permission: None,
            }),
            DynamicRecipe::Brewing(OwnedBrewingRecipe {
                recipe_id: "test:brew".to_string(),
                input_item: "minecraft:potion".to_string(),
                input_potion: None,
                reagent: OwnedRecipeIngredient::Simple("minecraft:sugar".to_string()),
                output_item: "minecraft:potion".to_string(),
                output_potion: None,
                permission: None,
            }),
            DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(OwnedCookingRecipe {
                recipe_id: "test:smelt_second".to_string(),
                category: RecipeCategoryTypes::Misc,
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:cobblestone".to_string()),
                cooking_time: 200,
                experience: 0.1,
                result: result.clone(),
                permission: None,
            })),
            DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
                recipe_id: Some("test:craft_third".to_string()),
                category: RecipeCategoryTypes::Misc,
                group: None,
                show_notification: true,
                ingredients: vec![OwnedRecipeIngredient::Simple("minecraft:dirt".to_string())],
                result,
                remainders: Vec::new(),
                permission: None,
            }),
        ];

        assert_eq!(
            resolve_dynamic_recipe_by_display_offset(&recipes, 0)
                .and_then(DynamicRecipe::recipe_id),
            Some("test:craft_first")
        );
        assert_eq!(
            resolve_dynamic_recipe_by_display_offset(&recipes, 1)
                .and_then(DynamicRecipe::recipe_id),
            Some("test:smelt_second")
        );
        assert_eq!(
            resolve_dynamic_recipe_by_display_offset(&recipes, 2)
                .and_then(DynamicRecipe::recipe_id),
            Some("test:craft_third")
        );
        assert!(resolve_dynamic_recipe_by_display_offset(&recipes, 3).is_none());
    }

    #[test]
    fn filtered_recipe_book_add_encodes_expected_count_and_display_ids() {
        use crate::ClientPacket as _;
        use crate::codec::recipe::{OwnedCraftingRecipe, OwnedRecipeIngredient, OwnedRecipeResult};
        use crate::ser::NetworkReadExt;

        // Use a short vanilla visibility mask (hides all vanilla entries beyond index 0)
        // and a dynamic visibility mask that hides index 0 while retaining index 1.
        let result = OwnedRecipeResult::from_id_count("minecraft:diamond".to_string(), 1);
        let recipes = vec![
            DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
                recipe_id: Some("test:hidden".to_string()),
                category: RecipeCategoryTypes::Misc,
                group: None,
                show_notification: true,
                ingredients: vec![OwnedRecipeIngredient::Simple("minecraft:stick".to_string())],
                result: result.clone(),
                remainders: Vec::new(),
                permission: None,
            }),
            DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
                recipe_id: Some("test:visible".to_string()),
                category: RecipeCategoryTypes::Misc,
                group: None,
                show_notification: true,
                ingredients: vec![OwnedRecipeIngredient::Simple("minecraft:dirt".to_string())],
                result,
                remainders: Vec::new(),
                permission: None,
            }),
        ];

        let vanilla_mask = vec![false; 1];
        let dynamic_mask = vec![false, true];
        let packet = CRecipeBookAddFiltered::new(true, &recipes, &dynamic_mask)
            .with_vanilla_visibility(&vanilla_mask);

        let mut buf = Vec::new();
        packet
            .write_packet_data(&mut buf, &JavaMinecraftVersion::V_26_4)
            .expect("filtered packet should encode");
        let mut cursor: &[u8] = &buf;

        // Only the 1 visible dynamic recipe should be declared.
        let count = cursor.get_var_int().expect("entry count").0;
        assert_eq!(count, 1);

        // Its display ID must preserve its stable offset (all vanilla entries + dynamic index 1).
        let display_id = cursor.get_var_int().expect("display id").0 as usize;
        assert_eq!(display_id, vanilla_recipe_book_display_count() + 1);

        // Trailing replace flag must be `true` (last byte of packet).
        assert_eq!(buf.last().copied(), Some(1));
    }
}
