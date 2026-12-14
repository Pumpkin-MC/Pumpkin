use std::sync::Arc;

use crate::block::entities::jukebox::JukeboxBlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, EmitsRedstonePowerArgs, GetComparatorOutputArgs, GetRedstonePowerArgs,
    GetStateForNeighborUpdateArgs, NormalUseArgs, OnNeighborUpdateArgs, OnPlaceArgs,
    OnStateReplacedArgs, PlacedArgs, PlayerPlacedArgs, UseWithItemArgs,
};
use crate::world::World;
use pumpkin_data::data_component_impl::JukeboxPlayableImpl;
use pumpkin_data::{BlockStateId, block_properties::JukeboxLikeProperties};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;

#[pumpkin_block("minecraft:jukebox")]
pub struct JukeboxBlock;

impl JukeboxBlock {
    fn jukebox_entity<R>(
        world: &World,
        position: &BlockPos,
        f: impl FnOnce(&JukeboxBlockEntity) -> R,
    ) -> Option<R> {
        let block_entity = world.get_block_entity(position)?;
        let jukebox = block_entity.as_any().downcast_ref::<JukeboxBlockEntity>()?;
        Some(f(jukebox))
    }

    fn with_updated_playlist_mode(
        state_id: BlockStateId,
        world: &World,
        position: &BlockPos,
    ) -> BlockStateId {
        let mut props = JukeboxLikeProperties::from_state_id(state_id);
        let should_be_in_playlist_mode = JukeboxBlockEntity::is_in_playlist_mode(world, position);
        if props.playlist_mode == should_be_in_playlist_mode {
            return state_id;
        }
        props.playlist_mode = should_be_in_playlist_mode;
        props.to_state_id(&pumpkin_data::Block::JUKEBOX)
    }
}

impl BlockBehaviour for JukeboxBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = JukeboxLikeProperties::default(args.block);
        props.playlist_mode = JukeboxBlockEntity::is_in_playlist_mode(args.world, args.position);
        props.to_state_id(args.block)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if let Some(entity) = args.block_entity {
            entity.set_world(Arc::downgrade(args.world));
        }
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        if Self::jukebox_entity(args.world, args.position, |jukebox| {
            !jukebox.get_the_item().is_empty()
        })
        .unwrap_or(false)
        {
            let mut props = JukeboxLikeProperties::from_state_id(args.state_id);
            props.has_record = true;
            args.world.set_block_state(
                args.position,
                props.to_state_id(args.block),
                BlockFlags::NOTIFY_LISTENERS,
            );
        }
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        let updated =
            Self::with_updated_playlist_mode(state_id, args.world.as_ref(), args.position);
        if updated != state_id {
            args.world
                .set_block_state(args.position, updated, BlockFlags::NOTIFY_LISTENERS);
        }
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        Self::with_updated_playlist_mode(args.state_id, args.world, args.position)
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        if JukeboxLikeProperties::from_state_id(state_id).has_record
            && Self::jukebox_entity(args.world, args.position, |jukebox| {
                jukebox.pop_out_the_item(args.world);
            })
            .is_some()
        {
            return BlockActionResult::Success;
        }
        BlockActionResult::Pass
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let world = args.world;
        let state_id = world.get_block_state_id(args.position);
        if JukeboxLikeProperties::from_state_id(state_id).has_record {
            return BlockActionResult::PassToDefaultBlockAction;
        }

        let item_stack = &mut *args.item_stack;
        if item_stack
            .get_data_component::<JukeboxPlayableImpl>()
            .is_none()
        {
            return BlockActionResult::PassToDefaultBlockAction;
        }

        let inserted = item_stack.split_unless_creative(args.player.gamemode.load(), 1);
        if Self::jukebox_entity(world, args.position, |jukebox| {
            jukebox.set_the_item(world, inserted);
        })
        .is_some()
        {
            world.emit_game_event(
                pumpkin_data::game_event::GameEvent::BlockChange.name(),
                args.position.to_centered_f64(),
            );
        }

        args.player.increment_stat(
            pumpkin_data::statistic::StatisticCategory::Custom,
            pumpkin_data::statistic::CustomStatistic::PlayRecord as i32,
            1,
        );

        BlockActionResult::Success
    }

    /// Vanilla: `JukeboxBlock.affectNeighborsAfterRemoval()` -> `Containers.updateNeighboursAfterDestroy()`
    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        args.world
            .update_neighbour_for_output_signal(args.position, args.block);
    }

    /// Vanilla: `JukeboxBlock.emitsRedstonePower()` returns true
    fn emits_redstone_power(&self, _args: EmitsRedstonePowerArgs<'_>) -> bool {
        true
    }

    fn get_weak_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        if args
            .world
            .get_existing_block_entity(args.position)
            .is_some_and(|entity| {
                entity
                    .as_any()
                    .downcast_ref::<JukeboxBlockEntity>()
                    .is_some_and(JukeboxBlockEntity::is_playing)
            })
        {
            15
        } else {
            0
        }
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        let entity = args.world.get_existing_block_entity(args.position)?;
        entity
            .as_any()
            .downcast_ref::<JukeboxBlockEntity>()
            .map(JukeboxBlockEntity::get_comparator_output)
    }
}
