use crate::{bedrock::types::RecipeIngredient_Legacy, serial::PacketWrite};
use pumpkin_data::bedrock_recipe as generated;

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
    pub ingredients: Option<Vec<RecipeIngredient_Legacy>>,
}

impl RecipeUnlockRequirement {
    pub const ALWAYS_UNLOCKED: Self = Self {
        context: UnlockingContext::AlwaysUnlocked,
        ingredients: None,
    };
}

impl From<&generated::UnlockingContext> for UnlockingContext {
    fn from(value: &generated::UnlockingContext) -> Self {
        match value {
            generated::UnlockingContext::None => Self::None,
            generated::UnlockingContext::AlwaysUnlocked => Self::AlwaysUnlocked,
            generated::UnlockingContext::PlayerInWater => Self::PlayerInWater,
            generated::UnlockingContext::PlayerHasManyItems => Self::PlayerHasManyItems,
        }
    }
}

impl From<&generated::RecipeUnlockRequirement> for RecipeUnlockRequirement {
    fn from(value: &generated::RecipeUnlockRequirement) -> Self {
        Self {
            context: (&value.context).into(),
            ingredients: None,
        }
    }
}
