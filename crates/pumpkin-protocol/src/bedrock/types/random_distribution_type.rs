use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(Clone, Copy, PartialEq, Eq, PacketWrite)]
#[serial(varint)]
#[repr(i32)]
pub enum RandomDistributionType {
    SingleValued,
    Uniform,
    Gaussian,
    InverseGaussian,
    FixedGrid,
    JitteredGrid,
    Triangle,
}

impl From<&generated::RandomDistributionType> for RandomDistributionType {
    fn from(value: &generated::RandomDistributionType) -> Self {
        match value {
            generated::RandomDistributionType::SingleValued => Self::SingleValued,
            generated::RandomDistributionType::Uniform => Self::Uniform,
            generated::RandomDistributionType::Gaussian => Self::Gaussian,
            generated::RandomDistributionType::InverseGaussian => Self::InverseGaussian,
            generated::RandomDistributionType::FixedGrid => Self::FixedGrid,
            generated::RandomDistributionType::JitteredGrid => Self::JitteredGrid,
            generated::RandomDistributionType::Triangle => Self::Triangle,
        }
    }
}
