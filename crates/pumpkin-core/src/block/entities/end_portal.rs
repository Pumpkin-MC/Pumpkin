use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use super::BlockEntity;

pub struct EndPortalBlockEntity {
    pub position: BlockPos,
}

impl EndPortalBlockEntity {
    pub const ID: &'static str = "minecraft:end_portal";
    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self { position }
    }
}

impl BlockEntity for EndPortalBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(_nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self { position }
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        Some(super::bedrock::BedrockBlockActorBuilder::new("EndPortal", self.position).finish())
    }

    fn write_nbt(&self, _nbt: &mut NbtCompound) {}

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
