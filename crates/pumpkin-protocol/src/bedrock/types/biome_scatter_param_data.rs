use crate::{
    bedrock::types::{BiomeCoordinateData, CoordinateEvaluationOrder},
    serial::PacketWrite,
};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct BiomeScatterParamData {
    pub coordinates: Vec<BiomeCoordinateData>,
    pub eval_order: CoordinateEvaluationOrder,
    #[serial(varint)]
    pub chance_percent_type: i32,
    pub chance_percent: u16,
    pub chance_numerator: i32,
    pub chance_denominator: i32,
    #[serial(varint)]
    pub iterations_type: i32,
    pub iterations: u16,
}

impl From<&generated::BiomeScatterParamData> for BiomeScatterParamData {
    fn from(data: &generated::BiomeScatterParamData) -> Self {
        Self {
            coordinates: data.coordinates.iter().map(Into::into).collect(),
            eval_order: (&data.eval_order).into(),
            chance_percent_type: data.chance_percent_type,
            chance_percent: data.chance_percent,
            chance_numerator: data.chance_numerator,
            chance_denominator: data.chance_denominator,
            iterations_type: data.iterations_type,
            iterations: data.iterations,
        }
    }
}
