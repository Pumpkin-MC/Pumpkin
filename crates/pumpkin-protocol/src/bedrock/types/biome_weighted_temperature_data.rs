use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeWeightedTemperatureData {
    #[serial(varint)]
    pub temperature: i32,
    pub weight: u32,
}

impl From<&generated::BiomeWeightedTemperatureData> for BiomeWeightedTemperatureData {
    fn from(data: &generated::BiomeWeightedTemperatureData) -> Self {
        Self {
            temperature: data.temperature,
            weight: data.weight,
        }
    }
}
