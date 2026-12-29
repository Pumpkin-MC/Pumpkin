use crate::{
    bedrock::types::{
        BiomeConditionalTransformationData, BiomeWeightedData, BiomeWeightedTemperatureData,
    },
    serial::PacketWrite,
};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeOverworldGenRulesData {
    pub hills_transformations: Vec<BiomeWeightedData>,
    pub mutate_transformations: Vec<BiomeWeightedData>,
    pub river_transformations: Vec<BiomeWeightedData>,
    pub shore_transformations: Vec<BiomeWeightedData>,
    pub pre_hills_edge: Vec<BiomeConditionalTransformationData>,
    pub post_shore_edge: Vec<BiomeConditionalTransformationData>,
    pub climate: Vec<BiomeWeightedTemperatureData>,
}

impl From<&generated::BiomeOverworldGenRulesData> for BiomeOverworldGenRulesData {
    fn from(data: &generated::BiomeOverworldGenRulesData) -> Self {
        Self {
            hills_transformations: data.hills_transformations.iter().map(Into::into).collect(),
            mutate_transformations: data.mutate_transformations.iter().map(Into::into).collect(),
            river_transformations: data.river_transformations.iter().map(Into::into).collect(),
            shore_transformations: data.shore_transformations.iter().map(Into::into).collect(),
            pre_hills_edge: data.pre_hills_edge.iter().map(Into::into).collect(),
            post_shore_edge: data.post_shore_edge.iter().map(Into::into).collect(),
            climate: data.climate.iter().map(Into::into).collect(),
        }
    }
}
