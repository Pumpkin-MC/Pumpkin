use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeMountainParamsData {
    pub steep_block: u32,
    pub north_slopes: bool,
    pub south_slopes: bool,
    pub west_slopes: bool,
    pub east_slopes: bool,
    pub top_slide_enabled: bool,
}

impl From<&generated::BiomeMountainParamsData> for BiomeMountainParamsData {
    fn from(data: &generated::BiomeMountainParamsData) -> Self {
        Self {
            steep_block: data.steep_block,
            north_slopes: data.north_slopes,
            south_slopes: data.south_slopes,
            west_slopes: data.west_slopes,
            east_slopes: data.east_slopes,
            top_slide_enabled: data.top_slide_enabled,
        }
    }
}
