use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeReplacementData {
    pub biome: u16,
    pub dimension: u16,
    pub target_biomes: Vec<u16>,
    pub amount: f32,
    pub noise_frequency_scale: f32,
    pub replacement_index: u32,
}

impl From<&generated::BiomeReplacementData> for BiomeReplacementData {
    fn from(data: &generated::BiomeReplacementData) -> Self {
        Self {
            biome: data.biome,
            dimension: data.dimension,
            target_biomes: data.target_biomes.to_vec(),
            amount: data.amount,
            noise_frequency_scale: data.noise_frequency_scale,
            replacement_index: data.replacement_index,
        }
    }
}
