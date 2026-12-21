use crate::{bedrock::types::ItemDescriptorCount, serial::PacketWrite};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
#[repr(i32)]
#[serial(varint)]
pub enum UnlockingContext {
    None,
    AlwaysUnlocked,
    PlayerInWater,
    PlayerHasManyItems,
}

#[derive(Clone, Debug, PacketWrite)]
pub struct RecipeUnlockRequirement {
    pub context: UnlockingContext,
    #[serial(max_items = 128)]
    pub ingredients: Option<Vec<ItemDescriptorCount>>,
}

impl RecipeUnlockRequirement {
    pub const ALWAYS_UNLOCKED: Self = Self {
        context: UnlockingContext::AlwaysUnlocked,
        ingredients: None,
    };
}
