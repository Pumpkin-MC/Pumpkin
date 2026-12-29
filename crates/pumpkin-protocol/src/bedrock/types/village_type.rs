use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(Clone, Copy, PartialEq, Eq, PacketWrite)]
#[repr(u8)]
pub enum VillageType {
    Desert,
    Ice,
    Savanna,
    Taiga,
    Default,
}

impl From<&generated::VillageType> for VillageType {
    fn from(value: &generated::VillageType) -> Self {
        match value {
            generated::VillageType::Desert => Self::Desert,
            generated::VillageType::Ice => Self::Ice,
            generated::VillageType::Savanna => Self::Savanna,
            generated::VillageType::Taiga => Self::Taiga,
            generated::VillageType::Default => Self::Default,
        }
    }
}
