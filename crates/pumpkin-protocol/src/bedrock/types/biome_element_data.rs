use crate::{bedrock::types::BiomeSurfaceMaterialData, serial::PacketWrite};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeElementData {
    pub noise_freq_scale: f32,
    pub noise_lower_bound: f32,
    pub noise_upper_bound: f32,
    #[serial(varint)]
    pub height_min_type: i32,
    pub height_min: u16,
    #[serial(varint)]
    pub height_max_type: i32,
    pub height_max: u16,
    pub adjusted_materials: BiomeSurfaceMaterialData,
}

impl From<&generated::BiomeElementData> for BiomeElementData {
    fn from(data: &generated::BiomeElementData) -> Self {
        Self {
            noise_freq_scale: data.noise_freq_scale,
            noise_lower_bound: data.noise_lower_bound,
            noise_upper_bound: data.noise_upper_bound,
            height_min_type: data.height_min_type,
            height_min: data.height_min,
            height_max_type: data.height_max_type,
            height_max: data.height_max,
            adjusted_materials: (&data.adjusted_materials).into(),
        }
    }
}
