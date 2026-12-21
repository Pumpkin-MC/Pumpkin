use crate::{
    bedrock::{
        network_item::NetworkItemDescriptor,
        types::{ItemDescriptorCount, RecipeUnlockRequirement, bedrock_recipe::write_bedrock_uuid},
    },
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::PacketWrite,
};
use uuid::Uuid;

#[derive(Clone, Debug, PacketWrite)]
pub struct BedrockShapedRecipe {
    pub recipe_id: String,
    pub width: VarInt,
    pub height: VarInt,
    #[serial(max_items = 128)]
    pub input: Vec<ItemDescriptorCount>,
    #[serial(write_with = NetworkItemDescriptor::write_item_instance)]
    pub output: Vec<NetworkItemDescriptor>,
    #[serial(write_with = write_bedrock_uuid)]
    pub uuid: Uuid,
    pub block: String,
    pub priority: VarInt,
    pub assume_symmetry: bool,
    pub unlock_requirement: Option<RecipeUnlockRequirement>,
    pub recipe_network_id: VarUInt,
}
