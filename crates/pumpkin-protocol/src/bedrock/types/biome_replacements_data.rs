use crate::{bedrock::types::BiomeReplacementData, serial::PacketWrite};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeReplacementsData {
    pub replacements: Vec<BiomeReplacementData>,
}

impl From<&[generated::BiomeReplacementData]> for BiomeReplacementsData {
    fn from(data: &[generated::BiomeReplacementData]) -> Self {
        Self {
            replacements: data.iter().map(Into::into).collect(),
        }
    }
}
