use uuid::Uuid;

use crate::serial::PacketWrite;
use pumpkin_data::bedrock_recipe as generated;

#[derive(Clone, Debug, PacketWrite)]
pub struct MultiRecipePayload {
    pub multi_recipe_uuid: Uuid,
    #[serial(varint)]
    pub net_id: u32,
}

impl From<&generated::MultiRecipePayload> for MultiRecipePayload {
    fn from(value: &generated::MultiRecipePayload) -> Self {
        Self {
            multi_recipe_uuid: value.multi_recipe_uuid,
            net_id: value.net_id,
        }
    }
}
