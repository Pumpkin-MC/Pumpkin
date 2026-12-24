//! `UPDATE_RECIPES` for the clients before 1.21.2, which get every recipe of the server: their
//! menus and recipe screens read them. The engine only writes the later packet.

use super::{MODULE, Object, constant, living, menus, reclaimable, together, values, warn};
use crate::multiversion::client_id;
use pumpkin_core::{entity::player::Player, server::Server};
use pumpkin_data::{
    item::Item,
    item_stack::ItemStack,
    recipes::{
        CRAFTING_RECIPE_IDS, CookingRecipe, CookingRecipeType, CraftingRecipeTypes, RECIPES_COOKING, RECIPES_CRAFTING,
        RECIPES_SMITHING_TRANSFORM, RECIPES_SMITHING_TRIM, RECIPES_STONECUTTING, RecipeCategoryTypes, RecipeIngredientTypes,
        RecipeResultStruct,
    },
    tag::Taggable,
};
use pumpkin_hybrid_compat::aot::general_runtime::{read_array, read_byte_array, read_string};
use pumpkin_java_multiversion::translate::item::write_item_for_version;
use pumpkin_protocol::{
    codec::{
        recipe::{DynamicRecipe, OwnedCookingRecipeType, OwnedCraftingRecipe, OwnedRecipeIngredient},
        var_int::VarInt,
    },
    ser::NetworkWriteExt,
};
use pumpkin_util::version::JavaMinecraftVersion;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

const VERSION: JavaMinecraftVersion = JavaMinecraftVersion::V_1_21;

/// Those the client works out itself, in the game's data all with the category `misc`.
const SPECIAL: [(&str, &str); 14] = [
    ("armor_dye", "crafting_special_armordye"),
    ("banner_duplicate", "crafting_special_bannerduplicate"),
    ("book_cloning", "crafting_special_bookcloning"),
    ("decorated_pot", "crafting_decorated_pot"),
    ("firework_rocket", "crafting_special_firework_rocket"),
    ("firework_star", "crafting_special_firework_star"),
    ("firework_star_fade", "crafting_special_firework_star_fade"),
    ("map_cloning", "crafting_special_mapcloning"),
    ("map_extending", "crafting_special_mapextending"),
    ("repair_item", "crafting_special_repairitem"),
    ("shield_decoration", "crafting_special_shielddecoration"),
    ("shulker_box_coloring", "crafting_special_shulkerboxcoloring"),
    ("suspicious_stew", "crafting_special_suspiciousstew"),
    ("tipped_arrow", "crafting_special_tippedarrow"),
];

enum Ingredient<'a> {
    Tag(&'a str),
    Items(Vec<&'a str>),
}

impl<'a> From<&'a RecipeIngredientTypes> for Ingredient<'a> {
    fn from(ingredient: &'a RecipeIngredientTypes) -> Self {
        match ingredient {
            RecipeIngredientTypes::Simple(id) => Self::Items(vec![id]),
            RecipeIngredientTypes::Tagged(tag) => Self::Tag(tag),
            RecipeIngredientTypes::OneOf(ids) => Self::Items(ids.to_vec()),
        }
    }
}

impl<'a> From<&'a OwnedRecipeIngredient> for Ingredient<'a> {
    fn from(ingredient: &'a OwnedRecipeIngredient) -> Self {
        match ingredient {
            OwnedRecipeIngredient::Simple(id) => Self::Items(vec![id]),
            OwnedRecipeIngredient::Tagged(tag) => Self::Tag(tag),
            OwnedRecipeIngredient::OneOf(ids) => Self::Items(ids.iter().map(String::as_str).collect()),
        }
    }
}

fn item(id: &str) -> Option<&'static Item> {
    Item::from_registry_key(id.strip_prefix("minecraft:").unwrap_or(id))
}

/// Whether the client has the item: 26.3's later ones it does not.
fn known(item: &Item) -> bool {
    let key = match item.registry_key {
        // The name 1.21.9 gave `chain`.
        "iron_chain" => Cow::Borrowed("minecraft:chain"),
        key if key.contains(':') => Cow::Borrowed(key),
        key => Cow::Owned(format!("minecraft:{key}")),
    };
    client_id("minecraft:item", &key).is_some()
}

fn result_of(result: &RecipeResultStruct) -> Option<ItemStack> {
    let mut stack = ItemStack::new(result.count, item(result.id)?);
    for (component, value) in result.components {
        stack.patch.push((*component, Some(value.clone_dyn())));
    }
    Some(stack)
}

/// One recipe's body; `None` as soon as the client has no item for a part of it.
struct Body<'a> {
    out: Vec<u8>,
    tags: &'a mut HashMap<String, Vec<&'static Item>>,
}

impl Body<'_> {
    fn number(&mut self, value: usize) -> Option<()> {
        self.out.write_var_int(&VarInt(i32::try_from(value).ok()?)).ok()
    }

    fn text(&mut self, text: Option<&str>) -> Option<()> {
        self.out.write_string(text.unwrap_or_default()).ok()
    }

    fn stack(&mut self, stack: &ItemStack) -> Option<()> {
        // The instance's version leaves the stack of a later item empty.
        (!stack.is_empty() && known(stack.item)).then_some(())?;
        write_item_for_version(stack, VERSION, &mut self.out).ok()
    }

    fn ingredient<'i>(&mut self, ingredient: impl Into<Ingredient<'i>>) -> Option<()> {
        let items = match ingredient.into() {
            Ingredient::Items(ids) => ids.into_iter().filter_map(item).filter(|item| known(item)).collect(),
            Ingredient::Tag(tag) => self
                .tags
                .entry(tag.to_owned())
                .or_insert_with(|| {
                    (0..=u16::MAX)
                        .map_while(Item::from_id)
                        .filter(|item| item.is_tagged_with(tag).unwrap_or(false) && known(item))
                        .collect()
                })
                .clone(),
        };
        (!items.is_empty()).then_some(())?;
        self.number(items.len())?;
        items.into_iter().try_for_each(|item| self.stack(&ItemStack::new(1, item)))
    }

    fn shaped<'i, I: 'i>(
        &mut self,
        (group, category, notify): (Option<&str>, &RecipeCategoryTypes, bool),
        (key, pattern): (&'i [(char, I)], Vec<&str>),
        result: &ItemStack,
    ) -> Option<()>
    where
        &'i I: Into<Ingredient<'i>>,
    {
        self.text(group)?;
        self.number(crafting_category(category))?;
        let width = pattern.iter().map(|row| row.chars().count()).max()?;
        self.number(width)?;
        self.number(pattern.len())?;
        for row in &pattern {
            for place in row.chars().chain(std::iter::repeat(' ')).take(width) {
                match key.iter().find(|(name, _)| *name == place) {
                    Some((_, ingredient)) => self.ingredient(ingredient)?,
                    None => self.number(0)?,
                }
            }
        }
        self.stack(result)?;
        self.out.write_bool(notify).ok()
    }

    fn shapeless<'i, I: 'i>(
        &mut self,
        (group, category): (Option<&str>, &RecipeCategoryTypes),
        ingredients: &'i [I],
        result: &ItemStack,
    ) -> Option<()>
    where
        &'i I: Into<Ingredient<'i>>,
    {
        self.text(group)?;
        self.number(crafting_category(category))?;
        self.number(ingredients.len())?;
        ingredients.iter().try_for_each(|ingredient| self.ingredient(ingredient))?;
        self.stack(result)
    }

    fn cooking<'i>(
        &mut self,
        (group, category): (Option<&str>, &RecipeCategoryTypes),
        ingredient: impl Into<Ingredient<'i>>,
        result: &ItemStack,
        (experience, time): (f32, i32),
    ) -> Option<()> {
        self.text(group)?;
        self.number(match category {
            RecipeCategoryTypes::Food => 0,
            RecipeCategoryTypes::Blocks => 1,
            _ => 2,
        })?;
        self.ingredient(ingredient)?;
        self.stack(result)?;
        self.out.write_f32_be(experience).ok()?;
        self.number(usize::try_from(time).ok()?)
    }
}

const fn crafting_category(category: &RecipeCategoryTypes) -> usize {
    match category {
        RecipeCategoryTypes::Building => 0,
        RecipeCategoryTypes::Restone => 1,
        RecipeCategoryTypes::Equipment => 2,
        _ => 3,
    }
}

const fn cooking_of(recipe: &CookingRecipeType) -> (&'static str, &CookingRecipe) {
    match recipe {
        CookingRecipeType::Blasting(recipe) => ("blasting", recipe),
        CookingRecipeType::Smelting(recipe) => ("smelting", recipe),
        CookingRecipeType::Smoking(recipe) => ("smoking", recipe),
        CookingRecipeType::CampfireCooking(recipe) => ("campfire_cooking", recipe),
    }
}

/// By name, each recipe's serializer and body; a data pack's replaces vanilla's.
#[derive(Default)]
struct Recipes {
    written: BTreeMap<String, (String, Vec<u8>)>,
    tags: HashMap<String, Vec<&'static Item>>,
}

impl Recipes {
    fn add(&mut self, id: &str, serializer: &str, write: impl FnOnce(&mut Body<'_>) -> Option<()>) {
        let mut body = Body { out: Vec::new(), tags: &mut self.tags };
        // One vanilla's client has no items for is one its server does not have either.
        if write(&mut body).is_some() {
            let id = if id.contains(':') { id.to_owned() } else { format!("minecraft:{id}") };
            self.written.insert(id, (format!("minecraft:{serializer}"), body.out));
        }
    }

    fn vanilla(&mut self) {
        for (id, serializer) in SPECIAL {
            self.add(id, serializer, |body| body.number(3));
        }
        for (id, recipe) in CRAFTING_RECIPE_IDS.iter().zip(RECIPES_CRAFTING) {
            match recipe {
                CraftingRecipeTypes::CraftingShaped { category, group, show_notification, key, pattern, result } => {
                    self.add(id, "crafting_shaped", |body| {
                        body.shaped((*group, category, *show_notification), (key, pattern.to_vec()), &result_of(result)?)
                    });
                }
                CraftingRecipeTypes::CraftingShapeless { category, group, ingredients, result } => {
                    self.add(id, "crafting_shapeless", |body| {
                        body.shapeless((*group, category), ingredients, &result_of(result)?)
                    });
                }
                // `SPECIAL` has what 1.21.1 did for them.
                CraftingRecipeTypes::CraftingTransmute { .. }
                | CraftingRecipeTypes::CraftingDecoratedPot { .. }
                | CraftingRecipeTypes::CraftingSpecial(_) => {}
            }
        }
        for recipe in RECIPES_COOKING {
            let (serializer, recipe) = cooking_of(recipe);
            self.add(recipe.recipe_id, serializer, |body| {
                body.cooking(
                    (recipe.group, &recipe.category),
                    &recipe.ingredient,
                    &result_of(&recipe.result)?,
                    (recipe.experience, recipe.cookingtime),
                )
            });
        }
        for recipe in RECIPES_STONECUTTING {
            self.add(recipe.recipe_id, "stonecutting", |body| {
                body.text(recipe.group)?;
                body.ingredient(&recipe.ingredient)?;
                body.stack(&result_of(&recipe.result)?)
            });
        }
        for recipe in RECIPES_SMITHING_TRANSFORM {
            self.add(&format!("{}_smithing", recipe.result.id), "smithing_transform", |body| {
                [&recipe.template, &recipe.base, &recipe.addition].into_iter().try_for_each(|part| body.ingredient(part))?;
                body.stack(&result_of(&recipe.result)?)
            });
        }
        for recipe in RECIPES_SMITHING_TRIM {
            let RecipeIngredientTypes::Simple(template) = recipe.template else { continue };
            self.add(&format!("{template}_smithing_trim"), "smithing_trim", |body| {
                [&recipe.template, &recipe.base, &recipe.addition].into_iter().try_for_each(|part| body.ingredient(part))
            });
        }
    }

    fn data_packs(&mut self, recipes: &[DynamicRecipe]) {
        for recipe in recipes {
            let Some(id) = recipe.recipe_id() else { continue };
            match recipe {
                DynamicRecipe::Crafting(OwnedCraftingRecipe::Shaped {
                    category, group, show_notification, key, pattern, result, ..
                }) => self.add(id, "crafting_shaped", |body| {
                    let pattern = pattern.iter().map(String::as_str).collect();
                    body.shaped((group.as_deref(), category, *show_notification), (key, pattern), &result.to_item_stack()?)
                }),
                DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless { category, group, ingredients, result, .. }) => {
                    self.add(id, "crafting_shapeless", |body| {
                        body.shapeless((group.as_deref(), category), ingredients, &result.to_item_stack()?)
                    });
                }
                DynamicRecipe::Cooking(kind) => {
                    let recipe = kind.recipe();
                    let serializer = match kind {
                        OwnedCookingRecipeType::Blasting(_) => "blasting",
                        OwnedCookingRecipeType::Smelting(_) => "smelting",
                        OwnedCookingRecipeType::Smoking(_) => "smoking",
                        OwnedCookingRecipeType::CampfireCooking(_) => "campfire_cooking",
                    };
                    self.add(id, serializer, |body| {
                        body.cooking(
                            (recipe.group.as_deref(), &recipe.category),
                            &recipe.ingredient,
                            &recipe.result.to_item_stack()?,
                            (recipe.experience, recipe.cooking_time),
                        )
                    });
                }
                DynamicRecipe::Stonecutting(recipe) => self.add(id, "stonecutting", |body| {
                    body.text(recipe.group.as_deref())?;
                    body.ingredient(&recipe.ingredient)?;
                    body.stack(&recipe.result.to_item_stack()?)
                }),
                DynamicRecipe::SmithingTransform(recipe) => self.add(id, "smithing_transform", |body| {
                    [&recipe.template, &recipe.base, &recipe.addition].into_iter().try_for_each(|part| body.ingredient(part))?;
                    body.stack(&recipe.result.to_item_stack()?)
                }),
                DynamicRecipe::SmithingTrim(recipe) => self.add(id, "smithing_trim", |body| {
                    [&recipe.template, &recipe.base, &recipe.addition].into_iter().try_for_each(|part| body.ingredient(part))
                }),
                // 1.21.1 has no brewing recipes in its data, and its special ones are above.
                DynamicRecipe::Brewing(_) | DynamicRecipe::SpecialCrafting(_) => {}
            }
        }
    }

    /// The mods' own, which their serializers write.
    fn mods(&mut self) {
        const SYNC: &str = "(ILnet/minecraft/core/RegistryAccess;)[Ljava/lang/Object;";
        let kinds = menus::recipe_kinds();
        if kinds.is_empty() {
            return;
        }
        let Some(module) = MODULE.get() else { return };
        let written = reclaimable(module, || {
            together(|| {
                let registries = constant(Object::RegistryAccess, |known| matches!(known, Object::RegistryAccess));
                let read = |index: usize| {
                    let word = values::helper_of(menus::RECIPES, "sync", SYNC, &[index as i64, registries])?;
                    let [id, bytes] = read_array(word)?[..] else { return None };
                    Some((read_string(id)?, read_byte_array(bytes)?))
                };
                kinds.iter().enumerate().filter_map(|(index, kind)| Some((read(index)?, kind))).collect::<Vec<_>>()
            })
        });
        match written {
            Ok(written) => {
                let all = written.into_iter().map(|((id, bytes), kind)| (id, (kind.clone(), bytes)));
                self.written.extend(all);
            }
            Err(error) => warn(&format!("Recetas del mod: {error}")),
        }
    }

    fn packet(self) -> Option<Vec<u8>> {
        let recipes: Vec<_> = self
            .written
            .into_iter()
            .filter_map(|(id, (kind, body))| Some((id, client_id("minecraft:recipe_serializer", &kind)?, body)))
            .collect();
        let mut out = Vec::new();
        out.write_var_int(&VarInt(i32::try_from(recipes.len()).ok()?)).ok()?;
        for (id, kind, body) in recipes {
            out.write_string(&id).ok()?;
            out.write_var_int(&VarInt(kind)).ok()?;
            out.extend(body);
        }
        Some(out)
    }
}

/// Sends a client before 1.21.2 the server's recipes, as vanilla does when a player joins and
/// after a reload.
pub(super) fn send(server: &Server, player: &Arc<Player>) {
    use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
    if player.client.java().is_none_or(|client| client.version.load() != VERSION) {
        return;
    }
    let mut recipes = Recipes::default();
    recipes.vanilla();
    recipes.data_packs(server.recipe_manager.recipe_catalog().dynamic_recipes());
    recipes.mods();
    let names: Vec<String> = recipes.written.keys().cloned().collect();
    if let Some(packet) = recipes.packet() {
        living::send_raw(player, "update_recipes", &packet);
        super::recipe_book::send(player, names.iter().map(String::as_str));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_protocol::ser::{NetworkReadExt, NetworkReadSliceExt};

    fn number(read: &mut &[u8]) -> i32 {
        read.get_var_int().unwrap().0
    }

    fn stack(read: &mut &[u8]) -> i32 {
        assert!(number(read) > 0);
        let item = number(read);
        assert_eq!((number(read), number(read)), (0, 0), "sin componentes");
        item
    }

    #[test]
    fn writes_a_shaped_recipe_as_1_21_1() {
        let mut recipes = Recipes::default();
        recipes.vanilla();
        // One with an item of a later version is left out.
        assert!(!recipes.written.contains_key("minecraft:copper_chest"));
        assert!(recipes.written.contains_key("minecraft:netherite_axe_smithing"));
        assert!(recipes.written.contains_key("minecraft:coast_armor_trim_smithing_template_smithing_trim"));
        let (kind, body) = &recipes.written["minecraft:oak_boat"];
        assert_eq!(kind, "minecraft:crafting_shaped");
        let read = &mut &body[..];
        assert_eq!(read.get_str_borrowed().unwrap(), "boat");
        assert_eq!((number(read), number(read), number(read)), (3, 3, 2));
        let planks = client_id("minecraft:item", "minecraft:oak_planks").unwrap();
        for filled in [true, false, true, true, true, true] {
            assert_eq!(number(read), i32::from(filled));
            if filled {
                assert_eq!(stack(read), planks);
            }
        }
        assert_eq!(stack(read), client_id("minecraft:item", "minecraft:oak_boat").unwrap());
        assert_eq!(*read, [1]);
        let count = recipes.written.len();
        assert!(count > 1200, "{count}");
        assert_eq!(number(&mut &recipes.packet().unwrap()[..]), count as i32);
    }
}
