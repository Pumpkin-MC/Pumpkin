use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::Inventory;

use std::{
    array::from_fn,
    collections::HashMap,
    sync::{
        Arc, Mutex as StdMutex, RwLock,
        atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering},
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
    pub speed_multiplier_bits: AtomicU32,

    pub items: RwLock<[ItemStack; Self::INVENTORY_SIZE]>,

    /// Tracks recipes used for XP calculation (vanilla `RecipesUsed` NBT format)
    /// Maps result item ID -> craft count
    pub recipes_used: StdMutex<HashMap<String, u32>>,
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
            speed_multiplier_bits: AtomicU32::new(1.0f32.to_bits()),
            recipes_used: StdMutex::new(HashMap::new()),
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
