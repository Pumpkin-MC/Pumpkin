use crate::{
    bedrock::types::{NoiseDescriptor, SerializedNoiseBlockSpecifier},
    serial::PacketWrite,
};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeNoiseGradientSurfaceData {
    pub non_replaceable_blocks: Vec<u32>,
    pub gradient_blocks: Vec<SerializedNoiseBlockSpecifier>,
    pub noise: NoiseDescriptor,
}

impl From<&generated::BiomeNoiseGradientSurfaceData> for BiomeNoiseGradientSurfaceData {
    fn from(data: &generated::BiomeNoiseGradientSurfaceData) -> Self {
        Self {
            non_replaceable_blocks: data.non_replaceable_blocks.to_vec(),
            gradient_blocks: data.gradient_blocks.iter().map(Into::into).collect(),
            noise: (&data.noise).into(),
        }
    }
}
