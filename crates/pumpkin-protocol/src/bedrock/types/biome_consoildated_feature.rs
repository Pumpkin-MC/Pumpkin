use crate::{bedrock::types::BiomeScatterParamData, serial::PacketWrite};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeConsolidatedFeature {
    pub scatter: BiomeScatterParamData,
    pub feature: u16,
    pub identifier: u16,
    pub pass: u16,
    pub can_use_internal_feature: bool,
}

impl From<&generated::BiomeConsolidatedFeature> for BiomeConsolidatedFeature {
    fn from(data: &generated::BiomeConsolidatedFeature) -> Self {
        Self {
            scatter: (&data.scatter).into(),
            feature: data.feature,
            identifier: data.identifier,
            pass: data.pass,
            can_use_internal_feature: data.can_use_internal_feature,
        }
    }
}
