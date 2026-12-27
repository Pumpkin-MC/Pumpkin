use std::sync::Arc;

use crate::block::{
    CanPlaceAtArgs, EmitsRedstonePowerArgs, ExplodeArgs, GetRedstonePowerArgs,
    GetStateForNeighborUpdateArgs, OnPlaceArgs, OnStateReplacedArgs,
    blocks::abstract_wall_mounting::WallMountedBlock,
};
use pumpkin_data::{
    Block, BlockDirection, BlockStateId, HorizontalFacingExt,
    block_properties::{AttachFace, LeverLikeProperties},
    game_event::GameEvent,
    sound::{Sound, SoundCategory},
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;

use crate::{
    block::{
        registry::BlockActionResult,
        {BlockBehaviour, NormalUseArgs},
    },
    world::World,
};

fn play_lever_sound(world: &Arc<World>, block_pos: &BlockPos, powered: bool) {
    world.play_sound_fine(
        Sound::BlockLeverClick,
        SoundCategory::Blocks,
        &block_pos.to_centered_f64(),
        0.3,
        if powered { 0.6 } else { 0.5 },
    );
}

#[pumpkin_block("minecraft:lever")]
pub struct LeverBlock;

impl BlockBehaviour for LeverBlock {
    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        Self::pull(args.world, args.position, Some(args.player.as_ref()));
        BlockActionResult::Success
    }

    fn explode(&self, args: ExplodeArgs<'_>) {
        if args.explosion.can_trigger_blocks(args.world) {
            Self::pull(args.world, args.position, None);
        }
    }

    fn emits_redstone_power(&self, _args: EmitsRedstonePowerArgs<'_>) -> bool {
        true
    }

    fn get_weak_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        let props = LeverLikeProperties::from_state_id(args.state.id);
        if props.powered { 15 } else { 0 }
    }

    fn get_strong_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        let props = LeverLikeProperties::from_state_id(args.state.id);
        if props.powered && props.get_direction() == args.direction {
            15
        } else {
            0
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        if !args.moved {
            let lever_props = LeverLikeProperties::from_state_id(args.old_state_id);

            if lever_props.powered {
                Self::update_neighbors(args.world, args.position, lever_props);
            }
        }
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = LeverLikeProperties::default(args.block);
        (props.face, props.facing) = WallMountedBlock::get_placement_face_for_args(self, &args);

        props.to_state_id(args.block)
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        WallMountedBlock::can_place_at_args(self, &args)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        WallMountedBlock::get_state_for_neighbor_update(self, args)
    }
}

impl WallMountedBlock for LeverBlock {
    fn get_direction(&self, state_id: BlockStateId, _block: &Block) -> BlockDirection {
        let props = LeverLikeProperties::from_state_id(state_id);
        match props.face {
            AttachFace::Floor => BlockDirection::Up,
            AttachFace::Ceiling => BlockDirection::Down,
            AttachFace::Wall => props.facing.to_block_direction(),
        }
    }
}

impl LeverBlock {
    pub(crate) fn pull(
        world: &Arc<World>,
        block_pos: &BlockPos,
        source: Option<&dyn crate::entity::EntityBase>,
    ) {
        let (block, state) = world.get_block_and_state_id(block_pos);
        if block != &Block::LEVER {
            return;
        }

        let mut lever_props = LeverLikeProperties::from_state_id(state);
        lever_props.powered = !lever_props.powered;
        if world
            .set_block_state_if(
                block_pos,
                lever_props.to_state_id(block),
                BlockFlags::NOTIFY_ALL,
                |current| current == state,
            )
            .is_none()
        {
            return;
        }

        Self::update_neighbors(world, block_pos, lever_props);

        play_lever_sound(world, block_pos, lever_props.powered);

        let game_event = if lever_props.powered {
            GameEvent::BlockActivate
        } else {
            GameEvent::BlockDeactivate
        };
        world.game_event(source, game_event, block_pos.to_centered_f64());
    }

    fn update_neighbors(
        world: &Arc<World>,
        block_pos: &BlockPos,
        lever_props: LeverLikeProperties,
    ) {
        let direction = lever_props.get_direction().opposite();
        world.update_neighbors(block_pos, None);
        world.update_neighbors(&block_pos.offset(direction.to_offset()), None);
    }
}

pub trait LeverLikePropertiesExt {
    fn get_direction(&self) -> BlockDirection;
}

impl LeverLikePropertiesExt for LeverLikeProperties {
    fn get_direction(&self) -> BlockDirection {
        match self.face {
            AttachFace::Ceiling => BlockDirection::Down,
            AttachFace::Floor => BlockDirection::Up,
            AttachFace::Wall => self.facing.to_block_direction(),
        }
    }
}
