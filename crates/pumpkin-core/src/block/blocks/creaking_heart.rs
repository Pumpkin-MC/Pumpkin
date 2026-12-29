use std::sync::Arc;

use pumpkin_data::block_properties::{Axis, CreakingHeartLikeProperties, CreakingHeartState};
use pumpkin_data::damage::DamageType;

use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockDirection, BlockStateId, Property, PropertyKey};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::{gamemode::GameMode, math::position::BlockPos};
use pumpkin_world::{chunk::io::Dirtiable, tick::TickPriority, world::BlockFlags};
use rand::RngExt;

use crate::block::entities::{BlockEntity, creaking_heart::CreakingHeartBlockEntity};
use crate::block::{
    BlockBehaviour, ExplodeArgs, ExplosionRemoval, GetComparatorOutputArgs,
    GetStateForNeighborUpdateArgs, OnPlaceArgs, OnScheduledTickArgs, OnStateReplacedArgs,
};
use crate::entity::{EntityBase, experience_orb::ExperienceOrbEntity, player::Player};
use crate::world::{BlockEntityLookup, Explosion, World};

#[pumpkin_block("minecraft:creaking_heart")]
pub struct CreakingHeartBlock;

impl CreakingHeartBlock {
    const UNLOADED_LOG_RETRY_TICKS: u8 = 20;

    pub fn active_state(world: &World, pos: &BlockPos) -> CreakingHeartState {
        if world.creaking_active(pos) {
            CreakingHeartState::Awake
        } else {
            CreakingHeartState::Dormant
        }
    }

    /// A block without an axis, which a data pack can add to the tag, fits any.
    fn is_aligned_pale_oak_log(state_id: BlockStateId, axis: Axis) -> bool {
        let block = state_id.to_block();
        block.has_tag(&tag::Block::MINECRAFT_PALE_OAK_LOGS)
            && block
                .get_property(state_id, PropertyKey::Axis)
                .is_none_or(|own| own == Property::Axis(axis))
    }

    pub fn has_required_logs(world: &World, pos: &BlockPos, axis: Axis) -> Option<bool> {
        let (first, second) = match axis {
            Axis::X => (pos.west(), pos.east()),
            Axis::Y => (pos.down(), pos.up()),
            Axis::Z => (pos.north(), pos.south()),
        };
        let aligned = |position: &BlockPos| match world.get_block_state_id_if_loaded(position) {
            Some(state) => Some(Self::is_aligned_pale_oak_log(state, axis)),
            None if world.is_in_build_limit(*position) => None,
            None => Some(false),
        };
        match (aligned(&first), aligned(&second)) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        }
    }

    pub(crate) fn restore_support_check(world: &World, pos: BlockPos) {
        let Some(state) = world.get_block_state_id_if_loaded(&pos) else {
            return;
        };
        if state.to_block() != &Block::CREAKING_HEART {
            return;
        }
        let props = CreakingHeartLikeProperties::from_state_id(state);
        if props.creaking_heart_state == CreakingHeartState::Uprooted
            && Self::has_required_logs(world, &pos, props.axis) != Some(false)
        {
            world.level.schedule_persistent_block_tick(
                &Block::CREAKING_HEART,
                pos,
                1,
                TickPriority::Normal,
            );
        }
    }

    fn update_state(
        world: &World,
        pos: &BlockPos,
        mut props: CreakingHeartLikeProperties,
    ) -> Option<BlockStateId> {
        if props.creaking_heart_state == CreakingHeartState::Uprooted {
            match Self::has_required_logs(world, pos, props.axis) {
                Some(true) => props.creaking_heart_state = Self::active_state(world, pos),
                Some(false) => {}
                // Uprooted hearts have no block entity tick. Retry at the heart's maintenance
                // cadence while the neighboring chunk is unavailable.
                None => {
                    // A save between scheduler drain and dispatch can see an empty queue.
                    world.level.schedule_persistent_block_tick(
                        &Block::CREAKING_HEART,
                        *pos,
                        Self::UNLOADED_LOG_RETRY_TICKS,
                        TickPriority::Normal,
                    );
                    return None;
                }
            }
        }
        Some(props.to_state_id(&Block::CREAKING_HEART))
    }

    pub fn player_will_destroy(
        world: &Arc<World>,
        pos: &BlockPos,
        entity: &dyn BlockEntity,
        player: &Player,
        experience: u32,
    ) {
        if let Some(heart) = entity.as_any().downcast_ref::<CreakingHeartBlockEntity>()
            && heart.destroy_protector(
                world,
                Some(DamageType::PLAYER_ATTACK),
                Some(player),
                Some(player),
            )
            && experience > 0
        {
            ExperienceOrbEntity::spawn(world, pos.to_centered_f64(), experience);
        }
    }

    fn on_explosion_hit(
        world: &Arc<World>,
        pos: &BlockPos,
        state: BlockStateId,
        entity: &dyn BlockEntity,
        explosion: &Explosion<'_>,
    ) {
        if let Some(heart) = entity.as_any().downcast_ref::<CreakingHeartBlockEntity>()
            && heart.destroy_protector(
                world,
                Some(explosion.damage_type()),
                explosion.source(),
                explosion.indirect_source(),
            )
            && let Some(source) = explosion.source()
        {
            Self::award_explosion_experience(world, pos, state, source);
        }
    }

    fn award_explosion_experience(
        world: &Arc<World>,
        pos: &BlockPos,
        state: BlockStateId,
        source: &dyn EntityBase,
    ) {
        // Vanilla resolves the explosion's indirect source from the exploding entity itself.
        // A damage source can credit a player even for a crystal or TNT minecart.
        if let Some(player) = source.get_player() {
            Self::try_award_experience(world, pos, state, player);
        } else if let Some(owner) = Explosion::source_owner(source)
            && let Some(player) = owner.get_player()
        {
            Self::try_award_experience(world, pos, state, player);
        }
    }

    fn try_award_experience(
        world: &Arc<World>,
        pos: &BlockPos,
        state: BlockStateId,
        player: &Player,
    ) {
        let experience = Self::break_experience(world, state, player);
        if experience > 0 {
            ExperienceOrbEntity::spawn(world, pos.to_centered_f64(), experience);
        }
    }

    pub(crate) fn break_experience(world: &World, state: BlockStateId, player: &Player) -> u32 {
        if !matches!(
            player.gamemode.load(),
            GameMode::Creative | GameMode::Spectator
        ) && CreakingHeartLikeProperties::from_state_id(state).natural
            && world.level_info.load().game_rules.block_drops
        {
            rand::rng().random_range(20..=24)
        } else {
            0
        }
    }
}

impl BlockBehaviour for CreakingHeartBlock {
    fn remove_on_explosion(&self, args: &ExplodeArgs<'_>, state: BlockStateId) -> ExplosionRemoval {
        let world = args.world;
        let pos = args.position;
        let BlockEntityLookup::Loaded(heart) = world.get_block_entity_if_chunk_loaded(pos) else {
            return ExplosionRemoval::Skip;
        };
        if world
            .remove_creaking_heart(
                pos,
                state,
                BlockFlags::NOTIFY_ALL,
                heart.as_ref(),
                |entity| {
                    Self::on_explosion_hit(world, pos, state, entity, args.explosion);
                },
            )
            .is_some()
        {
            ExplosionRemoval::Removed
        } else {
            ExplosionRemoval::Skip
        }
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = CreakingHeartLikeProperties::from_state_id(args.block.default_state.id);
        props.axis = match args.direction {
            BlockDirection::North | BlockDirection::South => Axis::Z,
            BlockDirection::East | BlockDirection::West => Axis::X,
            BlockDirection::Up | BlockDirection::Down => Axis::Y,
        };
        Self::update_state(args.world, args.position, props)
            .unwrap_or_else(|| props.to_state_id(args.block))
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let props = CreakingHeartLikeProperties::from_state_id(args.state_id);
        if props.creaking_heart_state == CreakingHeartState::Uprooted {
            // Only uprooted hearts rely on this check for activation. The support
            // change can dirty only the adjacent chunk.
            args.world.level.schedule_persistent_block_tick(
                &Block::CREAKING_HEART,
                *args.position,
                1,
                TickPriority::Normal,
            );
        } else {
            args.world
                .schedule_block_tick(args.block, *args.position, 1, TickPriority::Normal);
        }
        args.state_id
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let current = args.world.get_block_state_id(args.position);
        if current.to_block() != &Block::CREAKING_HEART {
            return;
        }
        let props = CreakingHeartLikeProperties::from_state_id(current);
        if props.creaking_heart_state != CreakingHeartState::Uprooted {
            return;
        }
        let Some(next) = Self::update_state(args.world, args.position, props) else {
            // The retry already marked the chunk for saving.
            return;
        };
        if next == current {
            // Persist consumption of the saved tick even if the heart stayed uprooted.
            args.world
                .level
                .read_chunk_sync(&args.position.chunk_position(), |chunk| {
                    chunk.mark_dirty(true);
                });
        } else {
            args.world
                .set_block_state_if(args.position, next, BlockFlags::NOTIFY_ALL, |state| {
                    state == current
                });
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        args.world
            .update_neighbour_for_output_signal(args.position, args.block);
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        let props = CreakingHeartLikeProperties::from_state_id(args.state.id);
        if props.creaking_heart_state == CreakingHeartState::Uprooted {
            return Some(0);
        }
        Some(
            args.world
                .get_block_entity(args.position)
                .as_deref()
                .and_then(|entity| {
                    entity
                        .as_any()
                        .downcast_ref::<CreakingHeartBlockEntity>()
                        .map(CreakingHeartBlockEntity::output_signal)
                })
                .unwrap_or(0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ChangedTags, runs_alone};
    use pumpkin_data::tag::RegistryKey;

    #[test]
    fn a_tagged_block_without_an_axis_fits_any() {
        if !runs_alone() {
            return;
        }
        let ids = [Block::STONE.id.as_u16(), Block::PALE_OAK_LOG.id.as_u16()];
        let _tags = ChangedTags::load(
            RegistryKey::Block,
            &[(&tag::Block::MINECRAFT_PALE_OAK_LOGS, &ids)],
        );
        let fits = |block: &Block, axis| {
            CreakingHeartBlock::is_aligned_pale_oak_log(block.default_state.id, axis)
        };
        for axis in [Axis::X, Axis::Y, Axis::Z] {
            assert!(fits(&Block::STONE, axis));
            assert_eq!(fits(&Block::PALE_OAK_LOG, axis), axis == Axis::Y);
        }
    }
}
