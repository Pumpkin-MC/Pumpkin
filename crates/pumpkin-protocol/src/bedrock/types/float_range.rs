use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct FloatRange {
    pub min: f32,
    pub max: f32,
}

impl From<(f32, f32)> for FloatRange {
    fn from(value: (f32, f32)) -> Self {
        Self {
            min: value.0,
            max: value.1,
        }
    }
}
