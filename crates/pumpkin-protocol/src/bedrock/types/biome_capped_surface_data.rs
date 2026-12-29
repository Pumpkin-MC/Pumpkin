use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeCappedSurfaceData {
    pub floor_blocks: Vec<u32>,
    pub ceiling_blocks: Vec<u32>,
    pub sea_block: Option<u32>,
    pub foundation_block: Option<u32>,
    pub beach_block: Option<u32>,
}

impl From<&generated::BiomeCappedSurfaceData> for BiomeCappedSurfaceData {
    fn from(data: &generated::BiomeCappedSurfaceData) -> Self {
        Self {
            floor_blocks: data.floor_blocks.to_vec(),
            ceiling_blocks: data.ceiling_blocks.to_vec(),
            sea_block: data.sea_block,
            foundation_block: data.foundation_block,
            beach_block: data.beach_block,
        }
    }
}
