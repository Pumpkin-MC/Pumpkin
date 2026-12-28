use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::Inventory;

use std::{
    array::from_fn,
    collections::HashMap,
    sync::{
        Arc, Mutex as StdMutex, OnceLock, RwLock,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
};

use pumpkin_data::recipes::CookingRecipeKind;
use pumpkin_util::math::position::BlockPos;

use crate::{
    block::entities::furnace_like_block_entity::CookingBlockEntityBase,
    impl_block_entity_for_cooking, impl_clearable_for_cooking, impl_cooking_block_entity_base,
    impl_experience_container_for_cooking, impl_inventory_for_cooking,
    impl_property_delegate_for_cooking,
};

pub struct BlastingFurnaceBlockEntity {
    pub position: BlockPos,
    pub dirty: AtomicBool,
    pub comparator_dirty: AtomicBool,

    pub cooking_time_spent: AtomicU16,
    pub cooking_total_time: AtomicU16,
    pub lit_time_remaining: AtomicU16,
    pub lit_total_time: AtomicU16,

    pub items: RwLock<[ItemStack; Self::INVENTORY_SIZE]>,

    /// Tracks recipes used for XP calculation (vanilla `RecipesUsed` NBT format)
    /// Maps result item ID -> craft count
    pub recipes_used: StdMutex<HashMap<String, u32>>,
    /// Tracks XP values for dynamic cooking recipes crafted in this blast furnace
    pub dynamic_recipe_xp: StdMutex<HashMap<String, f32>>,
    /// Cached server recipe manager for dynamic cooking recipes and custom fuels
    pub recipe_manager: OnceLock<Arc<crate::server::RecipeManager>>,
    pub metadata: super::ContainerMetadata,
}

impl BlastingFurnaceBlockEntity {
    pub const INVENTORY_SIZE: usize = 3;
    pub const ID: &'static str = "minecraft:blast_furnace";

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

impl_cooking_block_entity_base!(BlastingFurnaceBlockEntity);
impl_block_entity_for_cooking!(BlastingFurnaceBlockEntity, CookingRecipeKind::Blasting);
impl_inventory_for_cooking!(BlastingFurnaceBlockEntity, CookingRecipeKind::Blasting);
impl_clearable_for_cooking!(BlastingFurnaceBlockEntity);
impl_property_delegate_for_cooking!(BlastingFurnaceBlockEntity);
impl_experience_container_for_cooking!(BlastingFurnaceBlockEntity);
