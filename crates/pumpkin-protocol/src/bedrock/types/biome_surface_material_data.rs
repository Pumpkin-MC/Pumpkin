use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeSurfaceMaterialData {
    pub top_block: u32,
    pub mid_block: u32,
    pub sea_floor_block: u32,
    pub foundation_block: u32,
    pub sea_block: u32,
    pub sea_floor_depth: i32,
}

impl From<&generated::BiomeSurfaceMaterialData> for BiomeSurfaceMaterialData {
    fn from(data: &generated::BiomeSurfaceMaterialData) -> Self {
        Self {
            top_block: data.top_block,
            mid_block: data.mid_block,
            sea_floor_block: data.sea_floor_block,
            foundation_block: data.foundation_block,
            sea_block: data.sea_block,
            sea_floor_depth: data.sea_floor_depth,
        }
    }
}
