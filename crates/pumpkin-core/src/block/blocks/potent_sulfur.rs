use std::sync::atomic::Ordering;

use pumpkin_data::{
    Block, BlockState, BlockStateId,
    block_properties::{PotentSulfurLikeProperties, PotentSulfurState},
    fluid::Fluid,
    game_event::GameEvent,
    sound::{Sound, SoundCategory},
    tag::{self, Taggable},
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;

use crate::{
    block::{
        BlockBehaviour, GetStateForNeighborUpdateArgs, OnPlaceArgs, OnSyncedBlockEventArgs,
        PlacedArgs, entities::potent_sulfur::PotentSulfurBlockEntity,
    },
    world::{World, game_event::GameEventContext},
};

#[pumpkin_block("minecraft:potent_sulfur")]
pub struct PotentSulfurBlock;

impl PotentSulfurBlock {
    #[must_use]
    pub(crate) fn is_water_source_block(state: BlockStateId) -> bool {
        let (fluid, fluid_state) = Fluid::fluid_state_of(state);
        fluid.matches_type(&Fluid::WATER) && fluid_state.is_source
    }

    #[must_use]
    pub fn valid_block_state(
        world: &World,
        pos: &BlockPos,
        state_id: BlockStateId,
    ) -> BlockStateId {
        let mut props = PotentSulfurLikeProperties::from_state_id(state_id);
        if !Self::is_water_source_block(world.get_block_state_id(&pos.up())) {
            props.potent_sulfur_state = PotentSulfurState::Dry;
            return props.to_state_id(&Block::POTENT_SULFUR);
        }

        let (below_block, below_state) = world.get_block_and_state_id(&pos.down());
        let (_, below_fluid_state) = Fluid::fluid_state_of(below_state);
        let is_source_if_fluid = below_fluid_state.is_empty || below_fluid_state.is_source;

        if below_block.has_tag(&tag::Block::MINECRAFT_CAUSES_CONTINUOUS_GEYSER_ERUPTIONS)
            && is_source_if_fluid
        {
            props.potent_sulfur_state = PotentSulfurState::Continuous;
        } else if below_block.has_tag(&tag::Block::MINECRAFT_CAUSES_PERIODIC_GEYSER_ERUPTIONS)
            && is_source_if_fluid
        {
            let current_state = props.potent_sulfur_state;
            let is_geyser = matches!(
                current_state,
                PotentSulfurState::Erupting | PotentSulfurState::Dormant
            );
            if !is_geyser
                && let Some(entity) = world.get_block_entity(pos)
                && let Some(sulfur) = entity.as_any().downcast_ref::<PotentSulfurBlockEntity>()
            {
                sulfur.waiting_countdown.store(-1, Ordering::Relaxed);
            }
            props.potent_sulfur_state = if current_state == PotentSulfurState::Erupting {
                PotentSulfurState::Erupting
            } else {
                PotentSulfurState::Dormant
            };
        } else {
            props.potent_sulfur_state = PotentSulfurState::Wet;
        }

        props.to_state_id(&Block::POTENT_SULFUR)
    }
}

impl BlockBehaviour for PotentSulfurBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        Self::valid_block_state(args.world, args.position, args.block.default_state.id)
    }

    fn on_state_placed(&self, args: PlacedArgs<'_>) {
        let props = PotentSulfurLikeProperties::from_state_id(args.state_id);
        let sound = match props.potent_sulfur_state {
            PotentSulfurState::Continuous => Sound::BlockPotentSulfurGeyserContinuousEruption,
            PotentSulfurState::Erupting => Sound::BlockPotentSulfurGeyserEruption,
            _ => return,
        };
        let center = args.position.to_centered_f64();
        args.world
            .add_synced_block_event(*args.position, args.block, 0, 0);
        args.world.play_sound(sound, SoundCategory::Blocks, &center);
        args.world.emit_game_event_with_context(
            GameEvent::BlockActivate.name(),
            center,
            &GameEventContext::new(None, Some(BlockState::from_id(args.state_id))),
        );
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        Self::valid_block_state(args.world, args.position, args.state_id)
    }

    fn on_synced_block_event(&self, args: OnSyncedBlockEventArgs<'_>) -> bool {
        if let Some(entity) = args.world.get_block_entity(args.position)
            && let Some(sulfur) = entity.as_any().downcast_ref::<PotentSulfurBlockEntity>()
        {
            sulfur
                .eruption_tick
                .store(args.world.get_world_age(), Ordering::Relaxed);
        }
        true
    }
}
