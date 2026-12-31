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
pub struct ShapedRecipePayload {
    pub recipe_id: String,
    #[serial(varint)]
    pub width: i32,
    #[serial(varint)]
    pub height: i32,
    #[serial(max_items = 128)]
    pub input: Vec<RecipeIngredient_Legacy>,
    #[serial(write_with = NetworkItemDescriptor::write_item_instance)]
    pub output: Vec<NetworkItemDescriptor>,
    pub uuid: Uuid,
    pub block: String,
    #[serial(varint)]
    pub priority: i32,
    pub assume_symmetry: bool,
    pub unlock_requirement: Option<RecipeUnlockRequirement>,
    #[serial(varint)]
    pub recipe_network_id: u32,
}

impl From<&generated::ShapedRecipePayload> for ShapedRecipePayload {
    fn from(value: &generated::ShapedRecipePayload) -> Self {
        Self {
            recipe_id: value.recipe_id.to_owned(),
            width: value.width,
            height: value.height,
            input: value.input.iter().map(Into::into).collect(),
            output: value.output.iter().map(Into::into).collect(),
            uuid: value.uuid,
            block: value.block.to_owned(),
            priority: value.priority,
            assume_symmetry: value.assume_symmetry,
            unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS_UNLOCKED), // rigged to ALWAYS_UNLOCKED for our purposes
            //unlock_requirement: value.unlock_requirement.as_ref().map(Into::into),
            recipe_network_id: value.recipe_network_id,
        }
    }
}
