use crate::{
    bedrock::types::{BiomeDefinitionChunkGenData, BiomeTagsData},
    serial::PacketWrite,
};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeDefinitionData {
    pub id: u16,
    pub temperature: f32,
    pub downfall: f32,
    pub foliage_snow: f32,
    pub depth: f32,
    pub scale: f32,
    pub map_water_color_argb: i32,
    pub rain: bool,
    pub tags: Option<BiomeTagsData>,
    pub chunk_gen_data: Option<BiomeDefinitionChunkGenData>,
}

impl From<&generated::BiomeDefinitionData> for BiomeDefinitionData {
    fn from(data: &generated::BiomeDefinitionData) -> Self {
        Self {
            id: data.id,
            temperature: data.temperature,
            downfall: data.downfall,
            foliage_snow: data.foliage_snow,
            depth: data.depth,
            scale: data.scale,
            map_water_color_argb: data.map_water_color_argb,
            rain: data.rain,
            tags: data.tags.map(Into::into),
            chunk_gen_data: data.chunk_gen_data.as_ref().map(Into::into),
        }
    }
}
