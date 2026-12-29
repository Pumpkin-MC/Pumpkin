use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeWeightedData {
    pub biome_identifier: u16,
    pub weight: u32,
}

impl From<&generated::BiomeWeightedData> for BiomeWeightedData {
    fn from(data: &generated::BiomeWeightedData) -> Self {
        Self {
            biome_identifier: data.biome_identifier,
            weight: data.weight,
        }
    }
}
