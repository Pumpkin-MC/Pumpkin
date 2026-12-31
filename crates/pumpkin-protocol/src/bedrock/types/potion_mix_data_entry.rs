use crate::serial::PacketWrite;
use pumpkin_data::bedrock_recipe as generated;

#[derive(Debug, PacketWrite)]
pub struct PotionMixDataEntry {
    #[serial(varint)]
    pub from_potion_id: i32,
    #[serial(varint)]
    pub from_item_aux: i32,
    #[serial(varint)]
    pub reagent_item_id: i32,
    #[serial(varint)]
    pub reagent_item_aux: i32,
    #[serial(varint)]
    pub to_potion_id: i32,
    #[serial(varint)]
    pub to_item_aux: i32,
}

impl From<&generated::PotionMixDataEntry> for PotionMixDataEntry {
    fn from(value: &generated::PotionMixDataEntry) -> Self {
        Self {
            from_potion_id: value.from_potion_id,
            from_item_aux: value.from_item_aux,
            reagent_item_id: value.reagent_item_id,
            reagent_item_aux: value.reagent_item_aux,
            to_potion_id: value.to_potion_id,
            to_item_aux: value.to_item_aux,
        }
    }
}
