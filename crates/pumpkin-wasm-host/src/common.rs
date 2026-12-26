use crate::pumpkin;
pub use pumpkin::plugin::common::{
    NbtEntry as WitNbtEntry, NbtTag as WitNbtTag, NbtTree as WitNbtTree,
};

use pumpkin::plugin::common::BlockPos as WitBlockPos;
use pumpkin_plugin_host::common::BlockPos as HostBlockPos;
use pumpkin_util::math::position::BlockPos;

impl From<BlockPos> for WitBlockPos {
    fn from(pos: BlockPos) -> Self {
        HostBlockPos::from(pos).into()
    }
}

impl From<WitBlockPos> for BlockPos {
    fn from(pos: WitBlockPos) -> Self {
        HostBlockPos::from(pos).into()
    }
}
