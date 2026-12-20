use crate::pumpkin::plugin::common::BlockPos as WitBlockPos;

impl From<pumpkin_util::math::position::BlockPos> for WitBlockPos {
    fn from(pos: pumpkin_util::math::position::BlockPos) -> Self {
        Self {
            x: pos.0.x,
            y: pos.0.y,
            z: pos.0.z,
        }
    }
}
