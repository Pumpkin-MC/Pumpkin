use crate::serial::PacketWrite;
use pumpkin_data::bedrock_biome as generated;

#[derive(Clone, Copy, PartialEq, Eq, PacketWrite)]
#[serial(varint)]
#[repr(i32)]
pub enum CoordinateEvaluationOrder {
    XYZ,
    XZY,
    YXZ,
    YZX,
    ZXY,
    ZYX,
}

impl From<&generated::CoordinateEvaluationOrder> for CoordinateEvaluationOrder {
    fn from(value: &generated::CoordinateEvaluationOrder) -> Self {
        match value {
            generated::CoordinateEvaluationOrder::XYZ => Self::XYZ,
            generated::CoordinateEvaluationOrder::XZY => Self::XZY,
            generated::CoordinateEvaluationOrder::YXZ => Self::YXZ,
            generated::CoordinateEvaluationOrder::YZX => Self::YZX,
            generated::CoordinateEvaluationOrder::ZXY => Self::ZXY,
            generated::CoordinateEvaluationOrder::ZYX => Self::ZYX,
        }
    }
}
