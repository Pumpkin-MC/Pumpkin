use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeMultinoiseGenRulesData {
    pub temperature: f32,
    pub humidity: f32,
    pub altitude: f32,
    pub weirdness: f32,
    pub weight: f32,
}

impl From<&generated::BiomeMultinoiseGenRulesData> for BiomeMultinoiseGenRulesData {
    fn from(data: &generated::BiomeMultinoiseGenRulesData) -> Self {
        Self {
            temperature: data.temperature,
            humidity: data.humidity,
            altitude: data.altitude,
            weirdness: data.weirdness,
            weight: data.weight,
        }
    }
}
