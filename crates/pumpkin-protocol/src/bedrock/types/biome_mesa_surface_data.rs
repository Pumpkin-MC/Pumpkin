use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeMesaSurfaceData {
    pub clay_material: u32,
    pub hard_clay_material: u32,
    pub bryce_pillars: bool,
    pub has_forest: bool,
}

impl From<&generated::BiomeMesaSurfaceData> for BiomeMesaSurfaceData {
    fn from(data: &generated::BiomeMesaSurfaceData) -> Self {
        Self {
            clay_material: data.clay_material,
            hard_clay_material: data.hard_clay_material,
            bryce_pillars: data.bryce_pillars,
            has_forest: data.has_forest,
        }
    }
}
