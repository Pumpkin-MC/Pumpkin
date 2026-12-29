#![allow(async_fn_in_trait)]

//! Plugin recipe registration and builder utilities.
//!
//! This module provides a fluent, type-safe API for defining and registering custom
//! crafting recipes (shaped and shapeless) as well as cooking recipes (smelting, blasting,
//! smoking, and campfire).
//!
//! # Examples
//!
//! ## Registering a Shaped Recipe
//! ```rust,ignore
//! use pumpkin_plugin_api::{
//!     recipe::{Ingredient, RecipeCategory, ShapedRecipeBuilder},
//!     ItemStack, Server,
//! };
//!
//! async fn register_recipes(server: &Server) {
//!     let manager = server.get_recipe_manager();
//!
//!     manager.register_recipe(
//!         ShapedRecipeBuilder::new("my_plugin:super_sword", ItemStack::new("minecraft:diamond_sword", 1))
//!             .pattern([
//!                 " D ",
//!                 " D ",
//!                 " S ",
//!             ])
//!             .key('D', "minecraft:diamond_block")
//!             .key('S', "minecraft:stick")
//!             .category(RecipeCategory::Equipment)
//!             .group("swords")
//!             .show_notification(true)
//!     ).await.expect("failed to register shaped recipe");
//! }
//! ```
//!
//! ## Registering a Shapeless Recipe
//! ```rust,ignore
//! use pumpkin_plugin_api::{
//!     recipe::{Ingredient, RecipeCategory, ShapelessRecipeBuilder},
//!     ItemStack, Server,
//! };
//!
//! async fn register_recipes(server: &Server) {
//!     let manager = server.get_recipe_manager();
//!
//!     manager.register_recipe(
//!         ShapelessRecipeBuilder::new("my_plugin:flint_from_gravel", ItemStack::new("minecraft:flint", 1))
//!             .ingredient_count("minecraft:gravel", 3)
//!             .category(RecipeCategory::Misc)
//!     ).await.expect("failed to register shapeless recipe");
//! }
//! ```
//!
//! ## Registering a Smelting / Cooking Recipe
//! ```rust,ignore
//! use pumpkin_plugin_api::{
//!     recipe::{CookingRecipeBuilder, RecipeCategory},
//!     ItemStack, Server,
//! };
//!
//! async fn register_recipes(server: &Server) {
//!     let manager = server.get_recipe_manager();
//!
//!     manager.register_recipe(
//!         CookingRecipeBuilder::smelting(
//!             "my_plugin:fast_iron",
//!             "minecraft:raw_iron",
//!             ItemStack::new("minecraft:iron_ingot", 1),
//!         )
//!         .cooking_time(100)
//!         .experience(0.7)
//!         .category(RecipeCategory::Misc)
//!     ).await.expect("failed to register smelting recipe");
//! }
//! ```

use std::collections::HashMap;

pub use crate::wit::pumpkin::plugin::recipe::{
    BrewingRecipe, CookingRecipe, CookingRecipeEntry, CookingType, CraftingIngredient,
    CraftingRemainder, CustomDataIngredient, Ingredient as WitIngredient, Recipe, RecipeCategory,
    RecipeError as WitRecipeError, RecipeInfo, RecipeIngredient as WitRecipeIngredient, RecipeKind,
    RecipeManager, ShapedCraftingRecipe, ShapedRecipe, ShapelessCraftingRecipe, ShapelessRecipe,
    SmithingTransformRecipe, SmithingTrimRecipe, StonecuttingRecipe, TransmuteRecipe,
};
use crate::{Context, ItemStack, Server};

/// Represents an ingredient in a recipe.
///
/// Ingredients can be:
/// - A specific item ID (e.g. `"minecraft:diamond"` or `"diamond"`).
/// - A tag representing a group of items (e.g. `"#minecraft:logs"` or `"#logs"`).
/// - One of multiple specific items.
/// - An exact `ItemStack` (matching item + all data components).
/// - One of multiple exact `ItemStack`s.
/// - An item ID plus a required `custom_data` NBT entry (ignoring enchantments, rename, durability).
#[derive(Debug)]
pub enum Ingredient {
    /// A specific item by registry key (e.g., `"minecraft:diamond"`).
    Item(String),
    /// A tag representing multiple items (e.g., `"minecraft:logs"`).
    Tag(String),
    /// One of multiple specific items.
    OneOf(Vec<String>),
    /// Exact item and data-component match (Paper `ExactChoice` parity).
    Exact(ItemStack),
    /// Matches any of the provided stacks by exact item and data components.
    ExactOneOf(Vec<ItemStack>),
    /// Matches item ID plus a required `custom_data` key/value, ignoring unrelated components.
    CustomData {
        /// Item registry key (e.g. `"minecraft:diamond"`).
        item: String,
        /// Key in `minecraft:custom_data` (supports `"namespace:key"` or flat key).
        key: String,
        /// Optional required stringified value (`None` checks key presence only).
        value: Option<String>,
    },
}

impl Ingredient {
    /// Clones this ingredient when it does not contain a non-cloneable [`ItemStack`] handle.
    #[must_use]
    pub fn try_clone(&self) -> Option<Self> {
        match self {
            Self::Item(s) => Some(Self::Item(s.clone())),
            Self::Tag(s) => Some(Self::Tag(s.clone())),
            Self::OneOf(v) => Some(Self::OneOf(v.clone())),
            Self::CustomData { item, key, value } => Some(Self::CustomData {
                item: item.clone(),
                key: key.clone(),
                value: value.clone(),
            }),
            Self::Exact(_) | Self::ExactOneOf(_) => None,
        }
    }

    /// Creates an ingredient matching a specific item ID.
    ///
    /// If no namespace is provided (e.g., `"diamond"`), `"minecraft:"` is prepended.
    #[must_use]
    pub fn item(id: impl AsRef<str>) -> Self {
        Self::Item(crate::keys::qualify(id.as_ref()))
    }

    /// Creates an ingredient matching a tag group of items.
    ///
    /// If no namespace is provided (e.g., `"logs"`), `"minecraft:"` is prepended.
    /// Any leading `#` character is automatically stripped.
    #[must_use]
    pub fn tag(tag: impl AsRef<str>) -> Self {
        let mut s = tag.as_ref();
        if let Some(stripped) = s.strip_prefix('#') {
            s = stripped;
        }
        Self::Tag(crate::keys::qualify(s))
    }

    /// Creates an ingredient matching any of the provided item IDs.
    pub fn one_of<I, S>(items: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let list: Vec<String> = items
            .into_iter()
            .map(|s| {
                let s = s.as_ref();
                if s.contains(':') {
                    s.to_string()
                } else {
                    format!("minecraft:{s}")
                }
            })
            .collect();
        Self::OneOf(list)
    }

    /// Alias for [`Ingredient::one_of`].
    pub fn items<I, S>(items: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self::one_of(items)
    }

    /// Creates an ingredient matching an exact [`ItemStack`] (item + all data components).
    #[must_use]
    pub const fn exact(stack: ItemStack) -> Self {
        Self::Exact(stack)
    }

    /// Creates an ingredient matching any of the provided exact [`ItemStack`]s.
    pub fn exact_one_of<I>(stacks: I) -> Self
    where
        I: IntoIterator<Item = ItemStack>,
    {
        Self::ExactOneOf(stacks.into_iter().collect())
    }

    /// Creates an ingredient matching an item ID plus a `custom_data` key (and optional value),
    /// ignoring enchantments, custom names, and durability.
    #[must_use]
    pub fn custom_data(
        item: impl AsRef<str>,
        key: impl Into<String>,
        value: Option<String>,
    ) -> Self {
        Self::CustomData {
            item: crate::keys::qualify(item.as_ref()),
            key: key.into(),
            value,
        }
    }
}

impl From<ItemStack> for Ingredient {
    fn from(stack: ItemStack) -> Self {
        Self::Exact(stack)
    }
}

impl From<&str> for Ingredient {
    fn from(s: &str) -> Self {
        s.strip_prefix('#').map_or_else(|| Self::item(s), Self::tag)
    }
}

impl From<String> for Ingredient {
    fn from(s: String) -> Self {
        s.as_str().into()
    }
}

impl From<&String> for Ingredient {
    fn from(s: &String) -> Self {
        s.as_str().into()
    }
}

impl<const N: usize> From<[&str; N]> for Ingredient {
    fn from(arr: [&str; N]) -> Self {
        Self::one_of(arr)
    }
}

impl<const N: usize> From<[String; N]> for Ingredient {
    fn from(arr: [String; N]) -> Self {
        Self::one_of(arr)
    }
}

impl From<Vec<String>> for Ingredient {
    fn from(vec: Vec<String>) -> Self {
        Self::one_of(vec)
    }
}

impl From<Vec<&str>> for Ingredient {
    fn from(vec: Vec<&str>) -> Self {
        Self::one_of(vec)
    }
}

impl From<&[String]> for Ingredient {
    fn from(slice: &[String]) -> Self {
        Self::one_of(slice)
    }
}

impl From<&[&str]> for Ingredient {
    fn from(slice: &[&str]) -> Self {
        Self::one_of(slice)
    }
}

impl From<Ingredient> for WitRecipeIngredient {
    fn from(ing: Ingredient) -> Self {
        match ing {
            Ingredient::Item(id) => Self::Item(id),
            Ingredient::Tag(tag) => Self::Tag(tag),
            Ingredient::OneOf(items) => Self::OneOf(items),
            Ingredient::Exact(stack) => Self::Exact(stack),
            Ingredient::ExactOneOf(stacks) => Self::ExactOneOf(stacks),
            Ingredient::CustomData { item, key, value } => {
                Self::CustomData(CustomDataIngredient { item, key, value })
            }
        }
    }
}

impl From<WitIngredient> for Ingredient {
    fn from(ing: WitIngredient) -> Self {
        match ing {
            WitIngredient::Item(id) => Self::Item(id),
            WitIngredient::Tag(tag) => Self::Tag(tag),
            WitIngredient::OneOf(items) => Self::OneOf(items),
        }
    }
}

impl From<WitRecipeIngredient> for Ingredient {
    fn from(ing: WitRecipeIngredient) -> Self {
        match ing {
            WitRecipeIngredient::Item(id) => Self::Item(id),
            WitRecipeIngredient::Tag(tag) => Self::Tag(tag),
            WitRecipeIngredient::OneOf(items) => Self::OneOf(items),
            WitRecipeIngredient::Exact(stack) => Self::Exact(stack),
            WitRecipeIngredient::ExactOneOf(stacks) => Self::ExactOneOf(stacks),
            WitRecipeIngredient::CustomData(cd) => Self::CustomData {
                item: cd.item,
                key: cd.key,
                value: cd.value,
            },
        }
    }
}

/// Errors that can occur when building or validating a recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecipeError {
    /// The recipe identifier is empty.
    EmptyId,
    /// The pattern contains no ingredients.
    EmptyPattern,
    /// Pattern dimensions exceed the crafting grid (maximum 3x3).
    PatternTooLarge {
        /// Width of the pattern.
        width: usize,
        /// Height of the pattern.
        height: usize,
    },
    /// Rows in pattern have inconsistent lengths.
    InconsistentRowWidth {
        /// Expected width based on the first row.
        expected: usize,
        /// Width of the offending row.
        found: usize,
    },
    /// A character in the pattern has no matching ingredient key.
    MissingKey(char),
    /// No ingredients provided in a shapeless recipe.
    NoIngredients,
    /// Too many ingredients in a shapeless recipe (maximum 9).
    TooManyIngredients(usize),
    /// The recipe or fuel identifier is malformed.
    InvalidId(String),
    /// A shaped recipe pattern is invalid.
    InvalidPattern(String),
    /// An ingredient is empty or references an unknown item or malformed tag key.
    InvalidIngredient(String),
    /// The output item stack is empty or invalid.
    InvalidOutput(String),
    /// The recipe book category is incompatible with the recipe type.
    InvalidCategory(String),
    /// Another recipe parameter (such as burn ticks, cooking time, experience, or trim pattern) is invalid.
    InvalidParameter(String),
}

impl From<WitRecipeError> for RecipeError {
    fn from(err: WitRecipeError) -> Self {
        match err {
            WitRecipeError::InvalidId(msg) => Self::InvalidId(msg),
            WitRecipeError::InvalidPattern(msg) => Self::InvalidPattern(msg),
            WitRecipeError::InvalidIngredient(msg) => Self::InvalidIngredient(msg),
            WitRecipeError::InvalidOutput(msg) => Self::InvalidOutput(msg),
            WitRecipeError::InvalidCategory(msg) => Self::InvalidCategory(msg),
            WitRecipeError::InvalidParameter(msg) => Self::InvalidParameter(msg),
        }
    }
}

impl std::fmt::Display for RecipeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyId => write!(f, "recipe identifier cannot be empty"),
            Self::EmptyPattern => write!(
                f,
                "shaped recipe pattern must contain at least one ingredient"
            ),
            Self::PatternTooLarge { width, height } => {
                write!(
                    f,
                    "shaped recipe pattern is too large ({width}x{height}, max 3x3)"
                )
            }
            Self::InconsistentRowWidth { expected, found } => {
                write!(
                    f,
                    "inconsistent row width in shaped recipe pattern (expected {expected}, found {found})"
                )
            }
            Self::MissingKey(ch) => write!(
                f,
                "pattern contains character '{ch}' with no corresponding ingredient key"
            ),
            Self::NoIngredients => write!(f, "shapeless recipe requires at least one ingredient"),
            Self::TooManyIngredients(count) => {
                write!(
                    f,
                    "shapeless recipe has too many ingredients ({count}, max 9)"
                )
            }
            Self::InvalidId(msg)
            | Self::InvalidPattern(msg)
            | Self::InvalidIngredient(msg)
            | Self::InvalidOutput(msg)
            | Self::InvalidCategory(msg)
            | Self::InvalidParameter(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for RecipeError {}

/// Builder for constructing and registering shaped crafting recipes.
pub struct ShapedRecipeBuilder {
    id: String,
    pattern: Vec<String>,
    keys: HashMap<char, Ingredient>,
    remainders: HashMap<char, CraftingRemainder>,
    output: ItemStack,
    group: Option<String>,
    category: Option<RecipeCategory>,
    show_notification: Option<bool>,
    permission: Option<String>,
}

impl ShapedRecipeBuilder {
    /// Creates a new shaped recipe builder with a unique recipe ID and output item stack.
    #[must_use]
    pub fn new(id: impl Into<String>, output: ItemStack) -> Self {
        Self {
            id: id.into(),
            pattern: Vec::new(),
            keys: HashMap::new(),
            remainders: HashMap::new(),
            output,
            group: None,
            category: None,
            show_notification: None,
            permission: None,
        }
    }

    /// Sets the entire pattern for the shaped recipe.
    ///
    /// Each string in the iterator represents a row in the crafting grid (e.g. `["# #", " s ", "# #"]`).
    #[must_use]
    pub fn pattern<I, S>(mut self, pattern: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.pattern = pattern
            .into_iter()
            .map(|s| s.as_ref().to_string())
            .collect();
        self
    }

    /// Alias for [`ShapedRecipeBuilder::pattern`].
    #[must_use]
    pub fn shape<I, S>(self, pattern: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.pattern(pattern)
    }

    /// Adds a single row to the shaped recipe pattern.
    #[must_use]
    pub fn row(mut self, row: impl AsRef<str>) -> Self {
        self.pattern.push(row.as_ref().to_string());
        self
    }

    /// Defines an ingredient for a character symbol used in the pattern.
    #[must_use]
    pub fn key(mut self, symbol: char, ingredient: impl Into<Ingredient>) -> Self {
        self.keys.insert(symbol, ingredient.into());
        self
    }

    /// Defines an ingredient with a custom remainder left in the grid slot after crafting.
    #[must_use]
    pub fn key_with_remainder(
        mut self,
        symbol: char,
        ingredient: impl Into<Ingredient>,
        remainder: ItemStack,
    ) -> Self {
        self.keys.insert(symbol, ingredient.into());
        self.remainders
            .insert(symbol, CraftingRemainder::Item(remainder));
        self
    }

    /// Defines a tool ingredient that takes `damage` durability per craft (breaking at max damage).
    #[must_use]
    pub fn key_with_damage(
        mut self,
        symbol: char,
        ingredient: impl Into<Ingredient>,
        damage: u32,
    ) -> Self {
        self.keys.insert(symbol, ingredient.into());
        self.remainders
            .insert(symbol, CraftingRemainder::Damage(damage));
        self
    }

    /// Defines an ingredient that is consumed completely (suppressing any vanilla remainder).
    #[must_use]
    pub fn key_consume(mut self, symbol: char, ingredient: impl Into<Ingredient>) -> Self {
        self.keys.insert(symbol, ingredient.into());
        self.remainders.insert(symbol, CraftingRemainder::Consume);
        self
    }

    /// Sets the recipe group.
    #[must_use]
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// Sets the recipe category in the recipe book.
    #[must_use]
    pub const fn category(mut self, category: RecipeCategory) -> Self {
        self.category = Some(category);
        self
    }

    /// Sets whether to show a toast notification when the player unlocks this recipe.
    #[must_use]
    pub const fn show_notification(mut self, show: bool) -> Self {
        self.show_notification = Some(show);
        self
    }

    /// Sets an optional permission node required to see and craft this recipe.
    #[must_use]
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Validates the recipe configuration.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if the ID or pattern is empty, rows are mismatched,
    /// dimensions exceed 3x3, or characters lack ingredient keys.
    pub fn validate(&self) -> Result<(), RecipeError> {
        if self.id.is_empty() {
            return Err(RecipeError::EmptyId);
        }
        if self.pattern.is_empty() {
            return Err(RecipeError::EmptyPattern);
        }
        let height = self.pattern.len();
        let width = self.pattern[0].chars().count();
        if height > 3 || width > 3 || width == 0 {
            return Err(RecipeError::PatternTooLarge { width, height });
        }
        for row in &self.pattern {
            let row_width = row.chars().count();
            if row_width != width {
                return Err(RecipeError::InconsistentRowWidth {
                    expected: width,
                    found: row_width,
                });
            }
            for ch in row.chars() {
                if ch != ' ' && !self.keys.contains_key(&ch) {
                    return Err(RecipeError::MissingKey(ch));
                }
            }
        }
        if self
            .pattern
            .iter()
            .all(|row| row.trim_matches(' ').is_empty())
        {
            return Err(RecipeError::EmptyPattern);
        }
        Ok(())
    }

    /// Builds the v0.3 shaped crafting recipe after validating and trimming empty outer rows/columns.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub fn build(mut self) -> Result<(String, ShapedCraftingRecipe), RecipeError> {
        self.validate()?;
        let pattern = trim_shaped_pattern(&self.pattern)?;
        let key_list: Vec<(String, CraftingIngredient)> = self
            .keys
            .into_iter()
            .map(|(k, v)| {
                let remainder = self.remainders.remove(&k);
                (
                    k.to_string(),
                    CraftingIngredient {
                        ingredient: v.into(),
                        remainder,
                    },
                )
            })
            .collect();

        let recipe = ShapedCraftingRecipe {
            pattern,
            key: key_list,
            output: self.output,
            group: self.group,
            category: self.category,
            show_notification: self.show_notification,
            permission: self.permission,
        };
        Ok((self.id, recipe))
    }

    /// Registers this shaped recipe directly with the provided [`RecipeManager`].
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        manager.register_recipe(self).await
    }

    /// Registers this shaped recipe with the server.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_to_server(self, server: &Server) -> Result<(), RecipeError> {
        let manager = server.get_recipe_manager();
        self.register(&manager).await
    }

    /// Registers this shaped recipe with the plugin context.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_to_context(self, context: &Context) -> Result<(), RecipeError> {
        let manager = context.get_recipe_manager();
        self.register(&manager).await
    }
}

fn trim_shaped_pattern(pattern: &[String]) -> Result<Vec<String>, RecipeError> {
    let mut occupied_rows = pattern.iter().enumerate().filter_map(|(index, row)| {
        let left = row.chars().position(|symbol| symbol != ' ')?;
        let right = row.trim_end_matches(' ').chars().count();
        Some((index, left, right))
    });
    let (top, mut left, mut right) = occupied_rows.next().ok_or(RecipeError::EmptyPattern)?;
    let mut bottom = top;
    for (index, row_left, row_right) in occupied_rows {
        bottom = index;
        left = left.min(row_left);
        right = right.max(row_right);
    }

    Ok(pattern[top..=bottom]
        .iter()
        .map(|row| row.chars().skip(left).take(right - left).collect())
        .collect())
}

/// Builder for constructing and registering shapeless crafting recipes.
pub struct ShapelessRecipeBuilder {
    id: String,
    ingredients: Vec<(Ingredient, Option<CraftingRemainder>)>,
    output: ItemStack,
    group: Option<String>,
    category: Option<RecipeCategory>,
    show_notification: Option<bool>,
    permission: Option<String>,
    non_cloneable_repeat: bool,
}

impl ShapelessRecipeBuilder {
    /// Creates a new shapeless recipe builder with a unique recipe ID and output item stack.
    #[must_use]
    pub fn new(id: impl Into<String>, output: ItemStack) -> Self {
        Self {
            id: id.into(),
            ingredients: Vec::new(),
            output,
            group: None,
            category: None,
            show_notification: None,
            permission: None,
            non_cloneable_repeat: false,
        }
    }

    /// Adds an ingredient to the recipe.
    #[must_use]
    pub fn ingredient(mut self, ingredient: impl Into<Ingredient>) -> Self {
        self.ingredients.push((ingredient.into(), None));
        self
    }

    /// Adds an ingredient with a custom remainder left in the grid slot after crafting.
    #[must_use]
    pub fn ingredient_with_remainder(
        mut self,
        ingredient: impl Into<Ingredient>,
        remainder: ItemStack,
    ) -> Self {
        self.ingredients
            .push((ingredient.into(), Some(CraftingRemainder::Item(remainder))));
        self
    }

    /// Adds a tool ingredient that takes `damage` durability per craft (breaking at max damage).
    #[must_use]
    pub fn ingredient_with_damage(
        mut self,
        ingredient: impl Into<Ingredient>,
        damage: u32,
    ) -> Self {
        self.ingredients
            .push((ingredient.into(), Some(CraftingRemainder::Damage(damage))));
        self
    }

    /// Adds an ingredient that is consumed completely (suppressing any vanilla remainder).
    #[must_use]
    pub fn ingredient_consume(mut self, ingredient: impl Into<Ingredient>) -> Self {
        self.ingredients
            .push((ingredient.into(), Some(CraftingRemainder::Consume)));
        self
    }

    /// Alias for [`ShapelessRecipeBuilder::ingredient`].
    #[must_use]
    pub fn add_ingredient(self, ingredient: impl Into<Ingredient>) -> Self {
        self.ingredient(ingredient)
    }

    /// Adds multiple copies of an ingredient to the recipe.
    ///
    /// Supports item IDs, tags, `OneOf`, and `CustomData` ingredients. For `Exact` / `ExactOneOf`
    /// ingredients with `count > 1`, call [`ShapelessRecipeBuilder::ingredient`] for each slot.
    #[must_use]
    pub fn ingredient_count(mut self, ingredient: impl Into<Ingredient>, count: usize) -> Self {
        if let Some(last) = count.checked_sub(1) {
            let ing = ingredient.into();
            if last > 0 {
                if let Some(first_copy) = ing.try_clone() {
                    self.ingredients.push((first_copy, None));
                    for _ in 1..last {
                        if let Some(copy) = ing.try_clone() {
                            self.ingredients.push((copy, None));
                        }
                    }
                } else {
                    self.non_cloneable_repeat = true;
                }
            }
            self.ingredients.push((ing, None));
        }
        self
    }

    /// Adds multiple ingredients to the recipe.
    #[must_use]
    pub fn ingredients<I, T>(mut self, ingredients: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<Ingredient>,
    {
        for ing in ingredients {
            self.ingredients.push((ing.into(), None));
        }
        self
    }

    /// Sets the recipe group.
    #[must_use]
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// Sets the recipe category in the recipe book.
    #[must_use]
    pub const fn category(mut self, category: RecipeCategory) -> Self {
        self.category = Some(category);
        self
    }

    /// Sets whether to show a toast notification when the player unlocks this recipe.
    #[must_use]
    pub const fn show_notification(mut self, show: bool) -> Self {
        self.show_notification = Some(show);
        self
    }

    /// Sets an optional permission node required to see and craft this recipe.
    #[must_use]
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Validates the recipe configuration.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if the ID is empty, ingredients list is empty, or exceeds 9 items.
    pub fn validate(&self) -> Result<(), RecipeError> {
        if self.id.is_empty() {
            return Err(RecipeError::EmptyId);
        }
        if self.non_cloneable_repeat {
            return Err(RecipeError::InvalidIngredient(
                "exact ItemStack ingredients cannot be repeated with ingredient_count; call .ingredient(...) for each slot".to_string(),
            ));
        }
        if self.ingredients.is_empty() {
            return Err(RecipeError::NoIngredients);
        }
        if self.ingredients.len() > 9 {
            return Err(RecipeError::TooManyIngredients(self.ingredients.len()));
        }
        Ok(())
    }

    /// Builds the v0.3 shapeless crafting recipe structure.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub fn build(self) -> Result<(String, ShapelessCraftingRecipe), RecipeError> {
        self.validate()?;
        let ingredients: Vec<CraftingIngredient> = self
            .ingredients
            .into_iter()
            .map(|(ing, remainder)| CraftingIngredient {
                ingredient: ing.into(),
                remainder,
            })
            .collect();

        let recipe = ShapelessCraftingRecipe {
            ingredients,
            output: self.output,
            group: self.group,
            category: self.category,
            show_notification: self.show_notification,
            permission: self.permission,
        };
        Ok((self.id, recipe))
    }

    /// Registers this shapeless recipe directly with the provided [`RecipeManager`].
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        manager.register_recipe(self).await
    }

    /// Registers this shapeless recipe with the server.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_to_server(self, server: &Server) -> Result<(), RecipeError> {
        let manager = server.get_recipe_manager();
        self.register(&manager).await
    }

    /// Registers this shapeless recipe with the plugin context.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_to_context(self, context: &Context) -> Result<(), RecipeError> {
        let manager = context.get_recipe_manager();
        self.register(&manager).await
    }
}

/// Builder for constructing and registering cooking recipes (furnace smelting, blast furnace, smoker, campfire).
pub struct CookingRecipeBuilder {
    id: String,
    cooking_type: CookingType,
    ingredient: Ingredient,
    output: ItemStack,
    cooking_time: u32,
    experience: f32,
    group: Option<String>,
    category: Option<RecipeCategory>,
    permission: Option<String>,
}

impl CookingRecipeBuilder {
    /// Creates a new generic cooking recipe builder.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        cooking_type: CookingType,
        ingredient: impl Into<Ingredient>,
        output: ItemStack,
    ) -> Self {
        let cooking_time = match cooking_type {
            CookingType::Smelting => 200,
            CookingType::Blasting | CookingType::Smoking => 100,
            CookingType::Campfire => 600,
        };
        Self {
            id: id.into(),
            cooking_type,
            ingredient: ingredient.into(),
            output,
            cooking_time,
            experience: 0.0,
            group: None,
            category: None,
            permission: None,
        }
    }

    /// Creates a smelting (furnace) recipe builder.
    ///
    /// Default cooking time is 200 ticks (10 seconds).
    #[must_use]
    pub fn smelting(
        id: impl Into<String>,
        ingredient: impl Into<Ingredient>,
        output: ItemStack,
    ) -> Self {
        Self::new(id, CookingType::Smelting, ingredient, output)
    }

    /// Creates a blasting (blast furnace) recipe builder.
    ///
    /// Default cooking time is 100 ticks (5 seconds).
    #[must_use]
    pub fn blasting(
        id: impl Into<String>,
        ingredient: impl Into<Ingredient>,
        output: ItemStack,
    ) -> Self {
        Self::new(id, CookingType::Blasting, ingredient, output)
    }

    /// Creates a smoking (smoker) recipe builder.
    ///
    /// Default cooking time is 100 ticks (5 seconds).
    #[must_use]
    pub fn smoking(
        id: impl Into<String>,
        ingredient: impl Into<Ingredient>,
        output: ItemStack,
    ) -> Self {
        Self::new(id, CookingType::Smoking, ingredient, output)
    }

    /// Creates a campfire cooking recipe builder.
    ///
    /// Default cooking time is 600 ticks (30 seconds).
    #[must_use]
    pub fn campfire(
        id: impl Into<String>,
        ingredient: impl Into<Ingredient>,
        output: ItemStack,
    ) -> Self {
        Self::new(id, CookingType::Campfire, ingredient, output)
    }

    /// Sets the cooking station type.
    #[must_use]
    pub const fn cooking_type(mut self, cooking_type: CookingType) -> Self {
        self.cooking_type = cooking_type;
        self
    }

    /// Sets the input ingredient.
    #[must_use]
    pub fn ingredient(mut self, ingredient: impl Into<Ingredient>) -> Self {
        self.ingredient = ingredient.into();
        self
    }

    /// Alias for [`CookingRecipeBuilder::ingredient`].
    #[must_use]
    pub fn input(self, ingredient: impl Into<Ingredient>) -> Self {
        self.ingredient(ingredient)
    }

    /// Sets the cooking time in ticks (20 ticks = 1 second).
    #[must_use]
    pub const fn cooking_time(mut self, ticks: u32) -> Self {
        self.cooking_time = ticks;
        self
    }

    /// Sets the experience points awarded when taking the cooked item out.
    #[must_use]
    pub const fn experience(mut self, exp: f32) -> Self {
        self.experience = exp;
        self
    }

    /// Sets the recipe group.
    #[must_use]
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// Sets the recipe category in the recipe book.
    #[must_use]
    pub const fn category(mut self, category: RecipeCategory) -> Self {
        self.category = Some(category);
        self
    }

    /// Sets an optional permission node required to view this recipe in the recipe book.
    #[must_use]
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Validates the recipe configuration.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if the ID is empty.
    pub const fn validate(&self) -> Result<(), RecipeError> {
        if self.id.is_empty() {
            return Err(RecipeError::EmptyId);
        }
        Ok(())
    }

    /// Builds the cooking recipe entry structure after validating.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub fn build(self) -> Result<(String, CookingRecipeEntry), RecipeError> {
        self.validate()?;
        let entry = CookingRecipeEntry {
            station: self.cooking_type,
            ingredient: self.ingredient.into(),
            output: self.output,
            experience: self.experience,
            cooking_time: self.cooking_time,
            group: self.group,
            category: self.category,
            permission: self.permission,
        };
        Ok((self.id, entry))
    }

    /// Registers this cooking recipe directly with the provided [`RecipeManager`].
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        manager.register_recipe(self).await
    }

    /// Registers this cooking recipe with the server.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_to_server(self, server: &Server) -> Result<(), RecipeError> {
        let manager = server.get_recipe_manager();
        self.register(&manager).await
    }

    /// Registers this cooking recipe with the plugin context.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_to_context(self, context: &Context) -> Result<(), RecipeError> {
        let manager = context.get_recipe_manager();
        self.register(&manager).await
    }
}

/// Builder for stonecutting recipes.
pub struct StonecuttingRecipeBuilder {
    id: String,
    ingredient: Ingredient,
    output: ItemStack,
    group: Option<String>,
    permission: Option<String>,
}

impl StonecuttingRecipeBuilder {
    /// Creates a new stonecutting recipe builder.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        ingredient: impl Into<Ingredient>,
        output: ItemStack,
    ) -> Self {
        Self {
            id: id.into(),
            ingredient: ingredient.into(),
            output,
            group: None,
            permission: None,
        }
    }

    /// Sets the recipe group.
    #[must_use]
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// Sets an optional permission node required to use this recipe.
    #[must_use]
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Validates the recipe configuration.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if the ID is empty.
    pub const fn validate(&self) -> Result<(), RecipeError> {
        if self.id.is_empty() {
            return Err(RecipeError::EmptyId);
        }
        Ok(())
    }

    /// Builds the stonecutting recipe structure after validating.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub fn build(self) -> Result<(String, StonecuttingRecipe), RecipeError> {
        self.validate()?;
        let recipe = StonecuttingRecipe {
            ingredient: self.ingredient.into(),
            output: self.output,
            group: self.group,
            permission: self.permission,
        };
        Ok((self.id, recipe))
    }

    /// Registers this stonecutting recipe directly with the provided [`RecipeManager`].
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        manager.register_recipe(self).await
    }
}

/// Builder for smithing transform recipes.
pub struct SmithingTransformRecipeBuilder {
    id: String,
    template: Ingredient,
    base: Ingredient,
    addition: Ingredient,
    output: ItemStack,
    permission: Option<String>,
}

impl SmithingTransformRecipeBuilder {
    /// Creates a new smithing transform recipe builder.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        template: impl Into<Ingredient>,
        base: impl Into<Ingredient>,
        addition: impl Into<Ingredient>,
        output: ItemStack,
    ) -> Self {
        Self {
            id: id.into(),
            template: template.into(),
            base: base.into(),
            addition: addition.into(),
            output,
            permission: None,
        }
    }

    /// Sets an optional permission node required to use this recipe.
    #[must_use]
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Builds the smithing transform recipe after validating.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if the ID is empty.
    pub fn build(self) -> Result<(String, SmithingTransformRecipe), RecipeError> {
        if self.id.is_empty() {
            return Err(RecipeError::EmptyId);
        }
        Ok((
            self.id,
            SmithingTransformRecipe {
                template: self.template.into(),
                base: self.base.into(),
                addition: self.addition.into(),
                output: self.output,
                permission: self.permission,
            },
        ))
    }

    /// Registers this smithing transform recipe with the provided [`RecipeManager`].
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        manager.register_recipe(self).await
    }
}

/// Builder for smithing armor trim recipes.
pub struct SmithingTrimRecipeBuilder {
    id: String,
    template: Ingredient,
    base: Ingredient,
    addition: Ingredient,
    pattern: String,
    permission: Option<String>,
}

impl SmithingTrimRecipeBuilder {
    /// Creates a new smithing trim recipe builder.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        template: impl Into<Ingredient>,
        base: impl Into<Ingredient>,
        addition: impl Into<Ingredient>,
        pattern: impl AsRef<str>,
    ) -> Self {
        Self {
            id: id.into(),
            template: template.into(),
            base: base.into(),
            addition: addition.into(),
            pattern: crate::keys::qualify(pattern.as_ref()),
            permission: None,
        }
    }

    /// Sets an optional permission node required to use this recipe.
    #[must_use]
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Builds the smithing trim recipe after validating.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if the ID is empty.
    pub fn build(self) -> Result<(String, SmithingTrimRecipe), RecipeError> {
        if self.id.is_empty() {
            return Err(RecipeError::EmptyId);
        }
        Ok((
            self.id,
            SmithingTrimRecipe {
                template: self.template.into(),
                base: self.base.into(),
                addition: self.addition.into(),
                pattern: self.pattern,
                permission: self.permission,
            },
        ))
    }

    /// Registers this smithing trim recipe with the provided [`RecipeManager`].
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        manager.register_recipe(self).await
    }
}

/// Builder for brewing stand recipes.
pub struct BrewingRecipeBuilder {
    id: String,
    input_item: String,
    input_potion: Option<String>,
    reagent: Ingredient,
    output_item: String,
    output_potion: Option<String>,
    permission: Option<String>,
}

impl BrewingRecipeBuilder {
    /// Creates a new brewing recipe builder.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        input_item: impl AsRef<str>,
        reagent: impl Into<Ingredient>,
        output_item: impl AsRef<str>,
    ) -> Self {
        Self {
            id: id.into(),
            input_item: crate::keys::qualify(input_item.as_ref()),
            input_potion: None,
            reagent: reagent.into(),
            output_item: crate::keys::qualify(output_item.as_ref()),
            output_potion: None,
            permission: None,
        }
    }

    /// Sets the required input potion key (e.g. `"minecraft:awkward"`).
    #[must_use]
    pub fn input_potion(mut self, potion: impl AsRef<str>) -> Self {
        self.input_potion = Some(crate::keys::qualify(potion.as_ref()));
        self
    }

    /// Sets the output potion key (e.g. `"minecraft:swiftness"`).
    #[must_use]
    pub fn output_potion(mut self, potion: impl AsRef<str>) -> Self {
        self.output_potion = Some(crate::keys::qualify(potion.as_ref()));
        self
    }

    /// Sets an optional permission node.
    #[must_use]
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Builds the brewing recipe after validating.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if the ID is empty.
    pub fn build(self) -> Result<(String, BrewingRecipe), RecipeError> {
        if self.id.is_empty() {
            return Err(RecipeError::EmptyId);
        }
        Ok((
            self.id,
            BrewingRecipe {
                input_item: self.input_item,
                input_potion: self.input_potion,
                reagent: self.reagent.into(),
                output_item: self.output_item,
                output_potion: self.output_potion,
                permission: self.permission,
            },
        ))
    }

    /// Registers this brewing recipe with the provided [`RecipeManager`].
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        manager.register_recipe(self).await
    }
}

/// Builder for crafting transmute recipes (preserving input item components onto a new item type).
pub struct TransmuteRecipeBuilder {
    id: String,
    input: Ingredient,
    material: Ingredient,
    output: ItemStack,
    group: Option<String>,
    category: Option<RecipeCategory>,
    permission: Option<String>,
}

impl TransmuteRecipeBuilder {
    /// Creates a new transmute recipe builder.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        input: impl Into<Ingredient>,
        material: impl Into<Ingredient>,
        output: ItemStack,
    ) -> Self {
        Self {
            id: id.into(),
            input: input.into(),
            material: material.into(),
            output,
            group: None,
            category: None,
            permission: None,
        }
    }

    /// Sets the recipe group.
    #[must_use]
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// Sets the recipe category in the recipe book.
    #[must_use]
    pub const fn category(mut self, category: RecipeCategory) -> Self {
        self.category = Some(category);
        self
    }

    /// Sets an optional permission node required to see and craft this recipe.
    #[must_use]
    pub fn permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Builds the transmute recipe after validating.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if the ID is empty.
    pub fn build(self) -> Result<(String, TransmuteRecipe), RecipeError> {
        if self.id.is_empty() {
            return Err(RecipeError::EmptyId);
        }
        Ok((
            self.id,
            TransmuteRecipe {
                input: self.input.into(),
                material: self.material.into(),
                output: self.output,
                group: self.group,
                category: self.category,
                permission: self.permission,
            },
        ))
    }

    /// Registers this transmute recipe with the provided [`RecipeManager`].
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        manager.register_recipe(self).await
    }
}

/// Trait for recipe types that can be registered with a [`RecipeManager`].
pub trait RegistrableRecipe {
    /// Registers this recipe with the provided recipe manager.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation or registration fails.
    async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError>;
}

impl RegistrableRecipe for ShapedRecipeBuilder {
    async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        let (id, recipe) = self.build()?;
        manager.register(id, Recipe::Shaped(recipe)).await?;
        Ok(())
    }
}

impl RegistrableRecipe for ShapelessRecipeBuilder {
    async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        let (id, recipe) = self.build()?;
        manager.register(id, Recipe::Shapeless(recipe)).await?;
        Ok(())
    }
}

impl RegistrableRecipe for CookingRecipeBuilder {
    async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        let (id, entry) = self.build()?;
        manager.register(id, Recipe::Cooking(entry)).await?;
        Ok(())
    }
}

impl RegistrableRecipe for StonecuttingRecipeBuilder {
    async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        let (id, recipe) = self.build()?;
        manager.register(id, Recipe::Stonecutting(recipe)).await?;
        Ok(())
    }
}

impl RegistrableRecipe for SmithingTransformRecipeBuilder {
    async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        let (id, recipe) = self.build()?;
        manager
            .register(id, Recipe::SmithingTransform(recipe))
            .await?;
        Ok(())
    }
}

impl RegistrableRecipe for SmithingTrimRecipeBuilder {
    async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        let (id, recipe) = self.build()?;
        manager.register(id, Recipe::SmithingTrim(recipe)).await?;
        Ok(())
    }
}

impl RegistrableRecipe for BrewingRecipeBuilder {
    async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        let (id, recipe) = self.build()?;
        manager.register(id, Recipe::Brewing(recipe)).await?;
        Ok(())
    }
}

impl RegistrableRecipe for TransmuteRecipeBuilder {
    async fn register(self, manager: &RecipeManager) -> Result<(), RecipeError> {
        let (id, recipe) = self.build()?;
        manager.register(id, Recipe::Transmute(recipe)).await?;
        Ok(())
    }
}

impl Context {
    /// Returns the global recipe manager for registering custom recipes.
    #[must_use]
    pub fn get_recipe_manager(&self) -> RecipeManager {
        self.get_server().get_recipe_manager()
    }

    /// Registers a custom recipe with the server.
    ///
    /// Accepts any recipe builder ([`ShapedRecipeBuilder`], [`ShapelessRecipeBuilder`], [`CookingRecipeBuilder`]).
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_recipe(&self, recipe: impl RegistrableRecipe) -> Result<(), RecipeError> {
        self.get_recipe_manager().register_recipe(recipe).await
    }

    /// Registers a shaped crafting recipe.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_shaped_recipe(
        &self,
        builder: ShapedRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a shapeless crafting recipe.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_shapeless_recipe(
        &self,
        builder: ShapelessRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a cooking recipe.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_cooking_recipe(
        &self,
        builder: CookingRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a stonecutting recipe.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_stonecutting_recipe(
        &self,
        builder: StonecuttingRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }
}

impl Server {
    /// Registers a custom recipe with the server.
    ///
    /// Accepts any recipe builder ([`ShapedRecipeBuilder`], [`ShapelessRecipeBuilder`], [`CookingRecipeBuilder`]).
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_recipe(&self, recipe: impl RegistrableRecipe) -> Result<(), RecipeError> {
        self.get_recipe_manager().register_recipe(recipe).await
    }

    /// Registers a shaped crafting recipe.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_shaped_recipe(
        &self,
        builder: ShapedRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a shapeless crafting recipe.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_shapeless_recipe(
        &self,
        builder: ShapelessRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a cooking recipe.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_cooking_recipe(
        &self,
        builder: CookingRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a stonecutting recipe.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_stonecutting_recipe(
        &self,
        builder: StonecuttingRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }
}

impl RecipeManager {
    /// Registers a custom recipe with the server using any recipe builder.
    ///
    /// # Examples
    /// ```rust,ignore
    /// manager.register_recipe(
    ///     ShapedRecipeBuilder::new("my:sword", output)
    ///         .pattern([" D ", " D ", " S "])
    ///         .key('D', "diamond")
    ///         .key('S', "stick")
    /// ).await?;
    /// ```
    ///
    /// # Errors
    /// Returns [`RecipeError`] if recipe validation fails.
    pub async fn register_recipe(&self, recipe: impl RegistrableRecipe) -> Result<(), RecipeError> {
        recipe.register(self).await
    }

    /// Registers a custom furnace fuel using an ergonomic [`Ingredient`] value.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_custom_fuel(
        &self,
        id: impl AsRef<str>,
        ingredient: impl Into<Ingredient>,
        burn_ticks: u32,
    ) -> Result<(), RecipeError> {
        let wit_ingredient: WitRecipeIngredient = ingredient.into().into();
        self.register_fuel(id.as_ref().to_string(), wit_ingredient, burn_ticks)
            .await?;
        Ok(())
    }

    /// Registers a shaped crafting recipe from a builder.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_shaped_recipe(
        &self,
        builder: ShapedRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a shapeless crafting recipe from a builder.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_shapeless_recipe(
        &self,
        builder: ShapelessRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a cooking recipe from a builder.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_cooking_recipe(
        &self,
        builder: CookingRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a stonecutting recipe from a builder.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_stonecutting_recipe(
        &self,
        builder: StonecuttingRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a smithing transform recipe from a builder.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_smithing_transform_recipe(
        &self,
        builder: SmithingTransformRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a smithing trim recipe from a builder.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_smithing_trim_recipe(
        &self,
        builder: SmithingTrimRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a brewing stand recipe from a builder.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_brewing_recipe(
        &self,
        builder: BrewingRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }

    /// Registers a crafting transmute recipe from a builder.
    ///
    /// # Errors
    /// Returns [`RecipeError`] if validation fails.
    pub async fn register_transmute_recipe(
        &self,
        builder: TransmuteRecipeBuilder,
    ) -> Result<(), RecipeError> {
        self.register_recipe(builder).await
    }
}

#[cfg(test)]
mod tests {
    use super::trim_shaped_pattern;

    #[test]
    fn trimming_preserves_empty_rows_and_columns_between_ingredients() {
        let empty_row = [" DD", "   ", " DD"].map(String::from);
        let empty_column = ["   ", "D D", "D D"].map(String::from);

        assert_eq!(
            trim_shaped_pattern(&empty_row).as_deref(),
            Ok(&["DD".into(), "  ".into(), "DD".into()][..])
        );
        assert_eq!(
            trim_shaped_pattern(&empty_column).as_deref(),
            Ok(&["D D".into(), "D D".into()][..])
        );
    }
}
