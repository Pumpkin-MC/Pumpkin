use crate::{
    bedrock::{
        network_item::NetworkItemDescriptor,
        types::{RecipeIngredient_Legacy, RecipeUnlockRequirement},
    },
    serial::PacketWrite,
};
use pumpkin_data::bedrock_recipe as generated;
use uuid::Uuid;

#[derive(Clone, Debug, PacketWrite)]
pub struct ShapelessRecipePayload {
    pub recipe_id: String,
    #[serial(max_items = 128)]
    pub input: Vec<RecipeIngredient_Legacy>,
    #[serial(write_with = NetworkItemDescriptor::write_item_instance)]
    pub output: Vec<NetworkItemDescriptor>,
    pub uuid: Uuid,
    pub block: String,
    #[serial(varint)]
    pub priority: i32,
    pub unlock_requirement: Option<RecipeUnlockRequirement>,
    #[serial(varint)]
    pub recipe_network_id: u32,
}

impl From<&generated::ShapelessRecipePayload> for ShapelessRecipePayload {
    fn from(value: &generated::ShapelessRecipePayload) -> Self {
        Self {
            recipe_id: value.recipe_id.to_owned(),
            input: value.input.iter().map(Into::into).collect(),
            output: value.output.iter().map(Into::into).collect(),
            uuid: value.uuid,
            block: value.block.to_owned(),
            priority: value.priority,
            unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS_UNLOCKED), // rigged to ALWAYS_UNLOCKED for our purposes
            //unlock_requirement: value.unlock_requirement.as_ref().map(Into::into),
            recipe_network_id: value.recipe_network_id,
        }
    }
}
