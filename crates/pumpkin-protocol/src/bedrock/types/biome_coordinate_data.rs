use crate::{bedrock::types::RandomDistributionType, serial::PacketWrite};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeCoordinateData {
    #[serial(varint)]
    pub min_value_type: i32,
    pub min_value: u16,
    #[serial(varint)]
    pub max_value_type: i32,
    pub max_value: u16,
    pub grid_offset: u32,
    pub grid_step_size: u32,
    pub distribution: RandomDistributionType,
}

impl From<&generated::BiomeCoordinateData> for BiomeCoordinateData {
    fn from(data: &generated::BiomeCoordinateData) -> Self {
        Self {
            min_value_type: data.min_value_type,
            min_value: data.min_value,
            max_value_type: data.max_value_type,
            max_value: data.max_value,
            grid_offset: data.grid_offset,
            grid_step_size: data.grid_step_size,
            distribution: (&data.distribution).into(),
        }
    }
}
