use crate::{bedrock::types::BiomeConditionalTransformationData, serial::PacketWrite};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeLegacyWorldGenRulesData {
    pub legacy_pre_hills_edge: Vec<BiomeConditionalTransformationData>,
}

impl From<&generated::BiomeLegacyWorldGenRulesData> for BiomeLegacyWorldGenRulesData {
    fn from(data: &generated::BiomeLegacyWorldGenRulesData) -> Self {
        Self {
            legacy_pre_hills_edge: data.legacy_pre_hills_edge.iter().map(Into::into).collect(),
        }
    }
}
