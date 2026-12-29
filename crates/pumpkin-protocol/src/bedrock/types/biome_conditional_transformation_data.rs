use crate::{bedrock::types::BiomeWeightedData, serial::PacketWrite};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeConditionalTransformationData {
    pub transforms_into: Vec<BiomeWeightedData>,
    pub condition_json: u16,
    pub min_passing_neighbors: u32,
}

impl From<&generated::BiomeConditionalTransformationData> for BiomeConditionalTransformationData {
    fn from(data: &generated::BiomeConditionalTransformationData) -> Self {
        Self {
            transforms_into: data.transforms_into.iter().map(Into::into).collect(),
            condition_json: data.condition_json,
            min_passing_neighbors: data.min_passing_neighbors,
        }
    }
}
