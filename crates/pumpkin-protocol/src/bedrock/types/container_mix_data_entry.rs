use crate::serial::PacketWrite;
use pumpkin_data::bedrock_recipe as generated;

#[derive(Debug, PacketWrite)]
pub struct ContainerMixDataEntry {
    #[serial(varint)]
    pub from_item_id: i32,
    #[serial(varint)]
    pub reagent_item_id: i32,
    #[serial(varint)]
    pub to_item_id: i32,
}

impl From<&generated::ContainerMixDataEntry> for ContainerMixDataEntry {
    fn from(value: &generated::ContainerMixDataEntry) -> Self {
        Self {
            from_item_id: value.from_item_id,
            reagent_item_id: value.reagent_item_id,
            to_item_id: value.to_item_id,
        }
    }
}
