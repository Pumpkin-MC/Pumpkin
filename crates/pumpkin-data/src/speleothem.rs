use crate::block_properties::{
    IcicleLikeProperties, PointedDripstoneLikeProperties, SpeleothemThickness, VerticalDirection,
};
use crate::{Block, BlockStateId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeleothemState {
    pub tip_direction: VerticalDirection,
    pub thickness: SpeleothemThickness,
    pub waterlogged: bool,
    pub attached: bool,
}

impl SpeleothemState {
    #[must_use]
    pub fn from_state(block: &Block, state_id: BlockStateId) -> Self {
        if block == &Block::ICICLE {
            let props = IcicleLikeProperties::from_state_id(state_id);
            Self {
                tip_direction: props.vertical_direction,
                thickness: props.thickness,
                waterlogged: props.waterlogged,
                attached: props.attached,
            }
        } else {
            let props = PointedDripstoneLikeProperties::from_state_id(state_id);
            Self {
                tip_direction: props.vertical_direction,
                thickness: props.thickness,
                waterlogged: props.waterlogged,
                attached: false,
            }
        }
    }

    #[must_use]
    pub fn default_for(block: &Block) -> Self {
        Self::from_state(block, block.default_state.id)
    }

    #[must_use]
    pub fn to_state(self, block: &Block) -> BlockStateId {
        if block == &Block::ICICLE {
            let mut props = IcicleLikeProperties::default(block);
            props.vertical_direction = self.tip_direction;
            props.thickness = self.thickness;
            props.waterlogged = self.waterlogged;
            props.attached = self.attached;
            props.to_state_id(block)
        } else {
            let mut props = PointedDripstoneLikeProperties::default(block);
            props.vertical_direction = self.tip_direction;
            props.thickness = self.thickness;
            props.waterlogged = self.waterlogged;
            props.to_state_id(block)
        }
    }
}
