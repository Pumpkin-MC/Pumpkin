use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct BiomeTagsData {
    pub tags: Vec<u16>,
}
impl From<&[u16]> for BiomeTagsData {
    fn from(value: &[u16]) -> Self {
        Self {
            tags: value.to_vec(),
        }
    }
}
