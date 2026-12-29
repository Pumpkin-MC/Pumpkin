use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(PacketWrite)]
pub struct NoiseDescriptor {
    pub name: String,
    pub first_octave: i32,
    #[serial(min_items = 1, max_items = 100)]
    pub amplitudes: Vec<f32>,
}
impl From<&generated::NoiseDescriptor> for NoiseDescriptor {
    fn from(data: &generated::NoiseDescriptor) -> Self {
        Self {
            name: data.name.into(),
            first_octave: data.first_octave,
            amplitudes: data.amplitudes.to_vec(),
        }
    }
}
