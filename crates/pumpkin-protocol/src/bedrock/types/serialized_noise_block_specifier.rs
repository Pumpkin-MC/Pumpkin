use crate::{bedrock::types::FloatRange, serial::PacketWrite};
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct SerializedNoiseBlockSpecifier {
    pub noise: String,
    pub threshold: f32,
    pub range: FloatRange,
    pub block: u32,
}
impl From<&generated::SerializedNoiseBlockSpecifier> for SerializedNoiseBlockSpecifier {
    fn from(data: &generated::SerializedNoiseBlockSpecifier) -> Self {
        Self {
            noise: data.noise.into(),
            threshold: data.threshold,
            range: data.range.into(),
            block: data.block,
        }
    }
}
