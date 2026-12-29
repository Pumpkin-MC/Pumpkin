use std::sync::{Arc, Mutex as StdMutex, RwLock, atomic::AtomicBool};

use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::transaction::TransactionGate;
use pumpkin_util::math::position::BlockPos;

use crate::{
    block::viewer::ViewerCountTracker, impl_block_entity_for_chest, impl_chest_helper_methods,
    impl_clearable_for_chest, impl_inventory_for_chest, impl_viewer_count_listener_for_chest,
};

pub struct TrappedChestBlockEntity {
    pub position: BlockPos,
    pub items: RwLock<[ItemStack; Self::INVENTORY_SIZE]>,
    pub dirty: AtomicBool,
    pub comparator_dirty: AtomicBool,
    pub gate: TransactionGate,

    // Viewer
    viewers: ViewerCountTracker,

    /// Pending loot-table key. Set during generation; cleared on first open.
    pub loot_table: StdMutex<Option<String>>,
    /// Seed used for deterministic loot generation.
    pub loot_table_seed: i64,
    pub metadata: crate::block::entities::ContainerMetadata,
}

impl TrappedChestBlockEntity {
    pub const INVENTORY_SIZE: usize = 27;
    pub const LID_ANIMATION_EVENT_TYPE: u8 = 1;
    pub const ID: &'static str = "minecraft:trapped_chest";
    pub const EMITS_REDSTONE: bool = true;
}

// Apply macros to generate trait implementations
impl_block_entity_for_chest!(TrappedChestBlockEntity);
impl_inventory_for_chest!(TrappedChestBlockEntity);
impl_clearable_for_chest!(TrappedChestBlockEntity);
impl_viewer_count_listener_for_chest!(TrappedChestBlockEntity);
impl_chest_helper_methods!(TrappedChestBlockEntity, pumpkin_data::Block::TRAPPED_CHEST);
