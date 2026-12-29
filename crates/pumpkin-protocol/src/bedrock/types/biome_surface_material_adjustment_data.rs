use crate::{bedrock::types::BiomeElementData, serial::PacketWrite};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeSurfaceMaterialAdjustmentData {
    pub adjustments: Vec<BiomeElementData>,
}

impl From<&[generated::BiomeElementData]> for BiomeSurfaceMaterialAdjustmentData {
    fn from(data: &[generated::BiomeElementData]) -> Self {
        Self {
            adjustments: data.iter().map(Into::into).collect(),
        }
    }
}
