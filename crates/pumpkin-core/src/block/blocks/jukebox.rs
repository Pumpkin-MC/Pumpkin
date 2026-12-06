use std::sync::Arc;

use crate::block::entities::BlockEntity;
use crate::block::entities::jukebox::JukeboxBlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, EmitsRedstonePowerArgs, GetComparatorOutputArgs, GetRedstonePowerArgs,
    NormalUseArgs, OnStateReplacedArgs, PlacedArgs, PlayerPlacedArgs, UseWithItemArgs,
};
use crate::entity::Entity;
use crate::entity::item::ItemEntity;
use crate::world::World;
use pumpkin_data::data_component_impl::JukeboxPlayableImpl;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::jukebox_song::JukeboxSong;
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{Block, BlockStateId, block_properties::JukeboxLikeProperties};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;
use rand::{RngExt, rng};

use tracing::error;

#[pumpkin_block("minecraft:jukebox")]
pub struct JukeboxBlock;

impl JukeboxBlock {
    fn has_record_state(_block: &Block, state_id: BlockStateId) -> bool {
        JukeboxLikeProperties::from_state_id(state_id).has_record
    }

    fn set_record_state(has_record: bool, block: &Block, position: &BlockPos, world: &Arc<World>) {
        let new_state = JukeboxLikeProperties { has_record };
        world.set_block_state(
            position,
            new_state.to_state_id(block),
            BlockFlags::NOTIFY_ALL,
        );
    }

    /// Drops the record from the jukebox - matches vanilla's `JukeboxBlockEntity.dropRecord()`
    /// Spawns item at (pos + 0.5, pos + 1.01, pos + 0.5) with horizontal random offset
    fn drop_record(position: &BlockPos, world: &Arc<World>) {
        if let Some(block_entity) = world.get_block_entity(position)
            && let Some(jukebox_entity) = block_entity.as_any().downcast_ref::<JukeboxBlockEntity>()
        {
            let record = jukebox_entity.clear_record();
            if !record.is_empty() {
                // Vanilla: Vec3d.add(pos, 0.5, 1.01, 0.5).addHorizontalRandom(random, 0.7F)
                // addHorizontalRandom adds random in range [-0.35, 0.35] to x and z
                let spawn_pos = Vector3::new(
                    f64::from(position.0.x) + 0.5 + rng().random_range(-0.35..0.35),
                    f64::from(position.0.y) + 1.01,
                    f64::from(position.0.z) + 0.5 + rng().random_range(-0.35..0.35),
                );

                let entity = Entity::new(world.clone(), spawn_pos, &EntityType::ITEM);
                // Vanilla: setToDefaultPickupDelay() = 10 ticks
                let item_entity = Arc::new(ItemEntity::new(entity, record));
                world.spawn_entity(item_entity);
            }
        }
    }

    /// Stops the music and updates block state
    fn stop_playing(block: &Block, position: &BlockPos, world: &Arc<World>) {
        Self::set_record_state(false, block, position, world);
        world.emit_game_event(GameEvent::BlockChange.name(), position.to_centered_f64());
        world.sync_world_event(WorldEvent::SoundStopJukeboxSong, *position, 0);
        world.update_neighbors(position, None);
    }

    /// Starts playing music
    fn start_playing(position: &BlockPos, world: &Arc<World>, song_id: u32) {
        world.sync_world_event(WorldEvent::SoundPlayJukeboxSong, *position, song_id as i32);
    }

    fn insert_from_hand(
        args: &mut UseWithItemArgs<'_>,
        source_slot: Option<usize>,
    ) -> BlockActionResult {
        let world = args.world;
        let (block, state_id) = world.get_block_and_state_id(args.position);
        if block != args.block {
            return BlockActionResult::Pass;
        }
        if Self::has_record_state(block, state_id) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        let Some(song_name) = args
            .item_stack
            .get_data_component::<JukeboxPlayableImpl>()
            .and_then(|playable| playable.song.rsplit(':').next())
        else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(song) = JukeboxSong::from_name(song_name) else {
            error!("Jukebox playable song not registered: {song_name}");
            return BlockActionResult::PassToDefaultBlockAction;
        };

        let gamemode = args.player.gamemode.load();
        let length_in_ticks = song.length_in_ticks() + JukeboxBlockEntity::SONG_END_PADDING_TICKS;
        let entity = world.get_block_entity(args.position);
        let jukebox = entity
            .as_ref()
            .and_then(|entity| entity.as_any().downcast_ref::<JukeboxBlockEntity>());
        let committed_record = if let Some(slot) = source_slot {
            let Some(jukebox) = jukebox else {
                return BlockActionResult::Fail;
            };
            let mut remaining = args.item_stack.clone();
            let record = remaining.split_unless_creative(gamemode, 1);
            if remaining.is_empty() {
                remaining.clear();
            }
            let uid = record.uid;
            jukebox.set_world(Arc::downgrade(world));
            let inventory = args.player.inventory();
            if !jukebox.try_insert_record_from_slot(world, record, length_in_ticks, || {
                gamemode != GameMode::Spectator
                    && args.player.gamemode.load() == gamemode
                    && Arc::ptr_eq(world, &args.player.world())
                    && inventory.equipment_slot_index(args.equipment_slot) == Some(slot)
                    && inventory.replace_slot_if_same(slot, args.item_stack, remaining)
            }) {
                return BlockActionResult::Fail;
            }
            Some((jukebox, uid))
        } else {
            let record = args.item_stack.split_unless_creative(gamemode, 1);
            if let Some(jukebox) = jukebox {
                jukebox.set_world(Arc::downgrade(world));
                jukebox.set_record(record);
                jukebox.start_playing(length_in_ticks);
            }
            None
        };

        let still_current =
            || committed_record.is_none_or(|(jukebox, uid)| jukebox.has_live_record(world, uid));
        let publish = if committed_record.is_some() {
            let state = JukeboxLikeProperties { has_record: true }.to_state_id(block);
            world
                .set_block_state_if(args.position, state, BlockFlags::NOTIFY_ALL, |current| {
                    // A concurrent state update may already have set has_record after the
                    // inventory commit. Only publish while this entity still holds our record.
                    (current == state_id || current == state) && still_current()
                })
                .is_some()
        } else {
            Self::set_record_state(true, block, args.position, world);
            true
        };
        if publish && still_current() {
            world.emit_game_event(
                GameEvent::BlockChange.name(),
                args.position.to_centered_f64(),
            );
            if still_current() {
                Self::start_playing(args.position, world, song.get_id());
                world.update_neighbors(args.position, None);
            }
        }

        args.player.increment_stat(
            pumpkin_data::statistic::StatisticCategory::Custom,
            pumpkin_data::statistic::CustomStatistic::PlayRecord as i32,
            1,
        );
        if let Some(slot) = source_slot {
            args.player
                .sync_hand_slot(slot, args.player.inventory().get_slot(slot));
        }
        BlockActionResult::Success
    }
}

impl BlockBehaviour for JukeboxBlock {
    /// Called when the jukebox is placed - creates the block entity
    fn placed(&self, args: PlacedArgs<'_>) {
        let block_entity = JukeboxBlockEntity::new(*args.position);
        block_entity.set_world(Arc::downgrade(args.world));
        args.world.add_block_entity(Arc::new(block_entity));
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        if let Some(block_entity) = args.world.get_block_entity(args.position)
            && let Some(jukebox_entity) = block_entity.as_any().downcast_ref::<JukeboxBlockEntity>()
            && !jukebox_entity.get_record().is_empty()
        {
            Self::set_record_state(true, args.block, args.position, args.world);
        }
    }

    /// Called when player right-clicks with empty hand or non-disc item
    /// Vanilla: `JukeboxBlock.onUse()` - drops record if present
    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state(args.position).id;

        // Vanilla: if (state.get(HAS_RECORD) && world.getBlockEntity(pos) instanceof JukeboxBlockEntity lv)
        if Self::has_record_state(args.block, state_id) {
            // Drop the record
            Self::drop_record(args.position, args.world);
            // Stop the music and update block state
            Self::stop_playing(args.block, args.position, args.world);
            return BlockActionResult::Success;
        }

        BlockActionResult::Pass
    }

    /// Called when player right-clicks with an item
    /// Vanilla: `JukeboxBlock.useItemOn()` -> `JukeboxPlayable.tryInsertIntoJukebox()`
    fn use_with_item(&self, mut args: UseWithItemArgs<'_>) -> BlockActionResult {
        Self::insert_from_hand(&mut args, None)
    }

    fn requires_physical_item_source(&self) -> bool {
        true
    }

    fn use_with_item_from_slot(
        &self,
        mut args: UseWithItemArgs<'_>,
        source_slot: usize,
    ) -> BlockActionResult {
        Self::insert_from_hand(&mut args, Some(source_slot))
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

    /// Vanilla: Returns 15 if playing, 0 otherwise
    fn get_weak_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        // Vanilla: return world.getBlockEntity(pos) instanceof JukeboxBlockEntity lv && lv.getManager().isPlaying() ? 15 : 0
        if let Some(block_entity) = args.world.get_block_entity(args.position)
            && let Some(jukebox_entity) = block_entity.as_any().downcast_ref::<JukeboxBlockEntity>()
            && jukebox_entity.is_playing()
        {
            15
        } else {
            0
        }
    }

    /// Vanilla: Returns the song's comparator output (0-15)
    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        // Vanilla: return world.getBlockEntity(pos) instanceof JukeboxBlockEntity lv ? lv.getComparatorOutput() : 0
        if let Some(block_entity) = args.world.get_block_entity(args.position)
            && let Some(jukebox_entity) = block_entity.as_any().downcast_ref::<JukeboxBlockEntity>()
        {
            let record = jukebox_entity.get_record();
            // Get the song from the record's jukebox_playable component
            if let Some(playable) = record.get_data_component::<JukeboxPlayableImpl>()
                && let Some(song_name) = playable.song.rsplit(':').next()
                && let Some(song) = JukeboxSong::from_name(song_name)
            {
                return Some(song.comparator_output());
            }
        }
        Some(0)
    }
}
