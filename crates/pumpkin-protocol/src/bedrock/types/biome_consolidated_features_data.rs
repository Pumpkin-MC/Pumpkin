use crate::{bedrock::types::BiomeConsolidatedFeature, serial::PacketWrite};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeConsolidatedFeaturesData {
    pub features: Vec<BiomeConsolidatedFeature>,
}

impl From<&[generated::BiomeConsolidatedFeature]> for BiomeConsolidatedFeaturesData {
    fn from(data: &[generated::BiomeConsolidatedFeature]) -> Self {
        Self {
            features: data.iter().map(Into::into).collect(),
        }
    }
}
