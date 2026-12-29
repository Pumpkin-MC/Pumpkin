use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeClimateData {
    pub temperature: f32,
    pub downfall: f32,
    pub snow_accumulation_min: f32,
    pub snow_accumulation_max: f32,
}

impl From<&generated::BiomeClimateData> for BiomeClimateData {
    fn from(data: &generated::BiomeClimateData) -> Self {
        Self {
            temperature: data.temperature,
            downfall: data.downfall,
            snow_accumulation_min: data.snow_accumulation_min,
            snow_accumulation_max: data.snow_accumulation_max,
        }
    }
}
