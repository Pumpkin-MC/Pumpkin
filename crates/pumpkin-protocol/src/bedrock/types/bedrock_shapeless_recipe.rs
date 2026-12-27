use crate::{
    bedrock::{
        network_item::NetworkItemDescriptor,
        types::{ItemDescriptorCount, RecipeUnlockRequirement},
    },
    serial::PacketWrite,
};
use uuid::Uuid;

#[derive(Clone, Debug, PacketWrite)]
pub struct BedrockShapelessRecipe {
    pub recipe_id: String,
    #[serial(max_items = 128)]
    pub input: Vec<ItemDescriptorCount>,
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
