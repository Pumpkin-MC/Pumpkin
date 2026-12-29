use pumpkin_inventory::Inventory;

use std::{
    array::from_fn,
    collections::HashMap,
    sync::{
        Arc, Mutex as StdMutex, OnceLock, RwLock,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
};

use pumpkin_data::{item_stack::ItemStack, recipes::CookingRecipeKind};
use pumpkin_util::math::position::BlockPos;

use crate::{
    block::entities::furnace_like_block_entity::CookingBlockEntityBase,
    impl_block_entity_for_cooking, impl_clearable_for_cooking, impl_cooking_block_entity_base,
    impl_experience_container_for_cooking, impl_inventory_for_cooking,
    impl_property_delegate_for_cooking,
};

pub struct FurnaceBlockEntity {
    pub position: BlockPos,
    pub dirty: AtomicBool,
    pub comparator_dirty: AtomicBool,

    pub cooking_time_spent: AtomicU16,
    pub cooking_total_time: AtomicU16,
    pub lit_time_remaining: AtomicU16,
    pub lit_total_time: AtomicU16,

    pub items: RwLock<[ItemStack; Self::INVENTORY_SIZE]>,

    /// Tracks recipes used for XP calculation (vanilla `RecipesUsed` NBT format)
    /// Maps recipe ID -> craft count
    pub recipes_used: StdMutex<HashMap<String, u32>>,
    /// Tracks XP values for dynamic cooking recipes crafted in this furnace
    pub dynamic_recipe_xp: StdMutex<HashMap<String, f32>>,
    /// Cached server recipe manager for dynamic cooking recipes and custom fuels
    pub recipe_manager: OnceLock<Arc<crate::server::RecipeManager>>,
    pub metadata: super::ContainerMetadata,
}

impl FurnaceBlockEntity {
    pub const INVENTORY_SIZE: usize = 3;
    pub const ID: &'static str = "minecraft:furnace";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
            items: RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
            cooking_total_time: AtomicU16::new(0),
            cooking_time_spent: AtomicU16::new(0),
            lit_total_time: AtomicU16::new(0),
            lit_time_remaining: AtomicU16::new(0),
            recipes_used: StdMutex::new(HashMap::new()),
            dynamic_recipe_xp: StdMutex::new(HashMap::new()),
            recipe_manager: OnceLock::new(),
            metadata: super::ContainerMetadata::default(),
        }
    }
}

impl_cooking_block_entity_base!(FurnaceBlockEntity);
impl_block_entity_for_cooking!(FurnaceBlockEntity, CookingRecipeKind::Smelting);
impl_inventory_for_cooking!(FurnaceBlockEntity, CookingRecipeKind::Smelting);
impl_clearable_for_cooking!(FurnaceBlockEntity);
impl_property_delegate_for_cooking!(FurnaceBlockEntity);
impl_experience_container_for_cooking!(FurnaceBlockEntity);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::RecipeManager;
    use pumpkin_data::{
        data_component_impl::CustomNameImpl, item::Item, recipes::RecipeCategoryTypes,
    };
    use pumpkin_protocol::codec::recipe::{
        DynamicFuel, DynamicRecipe, OwnedCookingRecipe, OwnedCookingRecipeType,
        OwnedRecipeIngredient, OwnedRecipeResult,
    };

    #[test]
    fn furnace_crafts_dynamic_recipe_preserving_components_xp_and_accepts_custom_fuel() {
        let manager = Arc::new(RecipeManager::new());
        let mut custom_output = ItemStack::new(2, &Item::GOLD_INGOT);
        let custom_name = CustomNameImpl {
            name: pumpkin_util::text::TextComponent::text("Smelted Relic"),
        };
        custom_output.set_data_component(custom_name.clone());

        manager.add_plugin_recipe(
            Some("test_plugin".to_string()),
            DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(OwnedCookingRecipe {
                recipe_id: "test_plugin:smelt_dirt".to_string(),
                category: RecipeCategoryTypes::Misc,
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:dirt".to_string()),
                cooking_time: 60,
                experience: 1.5,
                result: OwnedRecipeResult::from_stack(custom_output),
                permission: None,
            })),
        );
        manager.add_plugin_fuel(
            Some("test_plugin".to_string()),
            DynamicFuel {
                id: "test_plugin:emerald_fuel".to_string(),
                ingredient: OwnedRecipeIngredient::Simple("minecraft:emerald".to_string()),
                burn_ticks: 2000,
            },
        );

        let furnace = FurnaceBlockEntity::new(BlockPos::new(0, 64, 0));
        let _ = furnace.recipe_manager.set(manager.clone());

        // Custom fuel is accepted in fuel slot (1), non-fuel dirt is rejected.
        assert!(furnace.is_valid_slot_for(1, &ItemStack::new(1, &Item::EMERALD)));
        assert!(!furnace.is_valid_slot_for(1, &ItemStack::new(1, &Item::DIRT)));

        // Setting dynamic smeltable input updates cooking_total_time from dynamic recipe.
        furnace.set_stack(0, ItemStack::new(2, &Item::DIRT));
        assert_eq!(furnace.get_cooking_total_time(), 60);

        let resolved = manager
            .find_cooking_recipe(&Item::DIRT, &CookingRecipeKind::Smelting)
            .expect("dynamic recipe should resolve");
        let input = furnace.get_input_item();
        let mut replacement = input.clone();
        replacement.set_data_component(custom_name.clone());
        furnace.set_stack(0, replacement.clone());
        assert!(!furnace.craft_recipe(&resolved, &input));
        assert!(furnace.get_input_item().is_same_stack(&replacement));
        assert!(furnace.get_output_item().is_empty());

        furnace.set_stack(0, input.clone());
        furnace.set_stack(2, resolved.result.copy_with_count(63));
        assert!(!furnace.craft_recipe(&resolved, &input));
        assert!(furnace.get_input_item().is_same_stack(&input));
        furnace.set_stack(2, ItemStack::EMPTY.clone());
        assert!(furnace.craft_recipe(&resolved, &input));
        assert!(furnace.craft_recipe(&resolved, &input));

        let out = furnace.get_output_item();
        assert_eq!(out.item.id, Item::GOLD_INGOT.id);
        assert_eq!(out.item_count, 4);
        assert_eq!(
            out.get_data_component::<CustomNameImpl>()
                .map(|c| c.name.clone()),
            Some(custom_name.name)
        );
        assert!(furnace.get_input_item().is_empty());

        // 2 crafts * 1.5 XP = 3 XP extracted and cleared.
        let (experience, recipes) = furnace.extract_experience_from_recipes();
        assert_eq!(experience, 3);
        assert_eq!(recipes, ["test_plugin:smelt_dirt"]);
        assert_eq!(furnace.extract_experience_from_recipes(), (0, Vec::new()));
    }
}
