use std::sync::Arc;

use pumpkin_data::block_properties::NetherWartLikeProperties;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId};
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;
use rand::RngExt;

use crate::block::{
    BlockBehaviour, BlockMetadata, BrokenArgs, OnEntityStepArgs, OnNeighborUpdateArgs,
    OnScheduledTickArgs, PlacedArgs, RandomTickArgs,
};
use crate::enchantment::helper::EnchantmentHelper;
use crate::world::World;

const MAX_AGE: u8 = 3;
const NEIGHBORS_TO_AGE: usize = 4;
const NEIGHBORS_TO_MELT: usize = 2;
const MIN_TICK_DELAY: u8 = 20;
const MAX_TICK_DELAY: u8 = 40;
const BRITTLE_ICE_TICK_DELAY: u8 = 24;

fn melts_into(block: &Block) -> BlockStateId {
    if block == &Block::BRITTLE_ICE {
        Block::AIR.default_state.id
    } else {
        Block::WATER.default_state.id
    }
}

fn melt(world: &Arc<World>, block: &Block, position: &BlockPos) {
    if block == &Block::BRITTLE_ICE {
        world.break_block(
            position,
            None,
            BlockFlags::NOTIFY_ALL | BlockFlags::SKIP_DROPS,
        );
        return;
    }
    world.emit_game_event(GameEvent::BlockDestroy.name(), position.to_centered_f64());
    if world.water_evaporates(position) {
        world.set_block_state(position, BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
    } else {
        world.set_block_state(position, melts_into(block), BlockFlags::NOTIFY_ALL);
    }
}

fn player_destroy(args: &BrokenArgs<'_>) {
    if args.player.gamemode.load() == GameMode::Creative {
        return;
    }
    let held_item = args.player.inventory().held_item();
    if EnchantmentHelper::has_tag(
        &held_item,
        &tag::Enchantment::MINECRAFT_PREVENTS_ICE_MELTING,
    ) {
        return;
    }
    if args.world.water_evaporates(args.position) {
        args.world
            .set_block_state(args.position, BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
        return;
    }

    let (below_block, below_state) = args.world.get_block_and_state(&args.position.down());
    if below_block.has_tag(&tag::Block::MINECRAFT_ICE_MELTS_WHEN_DESTROYED_ABOVE)
        || below_state.is_liquid()
    {
        args.world.set_block_state(
            args.position,
            melts_into(args.block),
            BlockFlags::NOTIFY_ALL,
        );
    }
}

fn random_tick_melt(args: &RandomTickArgs<'_>) {
    let state = args.world.get_block_state(args.position);
    let block_light = args.world.get_block_light_level(args.position).unwrap_or(0);
    if block_light > (11u8.saturating_sub(state.opacity)) {
        melt(args.world, args.block, args.position);
    }
}

fn tick_delay(block: &Block) -> u8 {
    if block == &Block::BRITTLE_ICE {
        BRITTLE_ICE_TICK_DELAY
    } else {
        rand::rng().random_range(MIN_TICK_DELAY..=MAX_TICK_DELAY)
    }
}

fn slightly_melt(
    world: &Arc<World>,
    block: &Block,
    state_id: BlockStateId,
    pos: &BlockPos,
) -> bool {
    let age = NetherWartLikeProperties::from_state_id(state_id).age;
    if age >= MAX_AGE {
        melt(world, block, pos);
        return true;
    }

    let mut new_props = NetherWartLikeProperties::from_state_id(state_id);
    new_props.age = age + 1;
    world.set_block_state(
        pos,
        new_props.to_state_id(block),
        BlockFlags::NOTIFY_LISTENERS,
    );
    if block == &Block::BRITTLE_ICE {
        world.play_block_sound(Sound::BlockBrittleIceCrack, SoundCategory::Blocks, *pos);
        if age == 0 {
            world.sync_world_event(
                WorldEvent::ParticlesDestroyBlock,
                *pos,
                i32::from(state_id.as_u16()),
            );
        }
    }
    world.emit_game_event(GameEvent::BlockChange.name(), pos.to_centered_f64());
    false
}

fn propagate_melting(world: &Arc<World>, block: &Block, pos: &BlockPos) {
    for dir in BlockDirection::all() {
        let neighbor_pos = pos.offset(dir.to_offset());
        let (neighbor_block, neighbor_state) = world.get_block_and_state_id(&neighbor_pos);
        if neighbor_block == block && !slightly_melt(world, block, neighbor_state, &neighbor_pos) {
            world.schedule_block_tick(block, neighbor_pos, tick_delay(block), TickPriority::Normal);
        }
    }
}

fn fewer_neighbors_than(world: &World, block: &Block, pos: &BlockPos, limit: usize) -> bool {
    let mut count = 0;
    for dir in BlockDirection::all() {
        let neighbor_pos = pos.offset(dir.to_offset());
        if world.get_block(&neighbor_pos) == block {
            count += 1;
            if count >= limit {
                return false;
            }
        }
    }
    true
}

pub struct IceBlock;

impl BlockMetadata for IceBlock {
    fn ids() -> Box<[BlockId]> {
        [BlockId::ICE].into()
    }
}

impl BlockBehaviour for IceBlock {
    fn broken(&self, args: BrokenArgs<'_>) {
        player_destroy(&args);
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        random_tick_melt(&args);
    }
}

pub struct FrostedIceBlock;

impl BlockMetadata for FrostedIceBlock {
    fn ids() -> Box<[BlockId]> {
        [BlockId::FROSTED_ICE].into()
    }
}

impl FrostedIceBlock {
    fn should_environment_increase_cracking(
        world: &World,
        block: &Block,
        state_id: BlockStateId,
        pos: &BlockPos,
    ) -> bool {
        if rand::rng().random_range(0..3) != 0
            && !fewer_neighbors_than(world, block, pos, NEIGHBORS_TO_AGE)
        {
            return false;
        }

        let brightness = if world.dimension == Dimension::THE_END {
            world.get_block_light_level(pos).unwrap_or(0)
        } else {
            world.get_max_local_raw_brightness(pos)
        };
        let age = NetherWartLikeProperties::from_state_id(state_id).age;
        let opacity = world.get_block_state(pos).opacity;
        i32::from(brightness) > 11 - i32::from(age) - i32::from(opacity)
    }
}

impl BlockBehaviour for FrostedIceBlock {
    fn placed(&self, args: PlacedArgs<'_>) {
        let delay = rand::rng().random_range(60..=120);
        args.world
            .schedule_block_tick(args.block, *args.position, delay, TickPriority::Normal);
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        if Self::should_environment_increase_cracking(
            args.world,
            args.block,
            state_id,
            args.position,
        ) && slightly_melt(args.world, args.block, state_id, args.position)
        {
            propagate_melting(args.world, args.block, args.position);
        } else {
            args.world.schedule_block_tick(
                args.block,
                *args.position,
                tick_delay(args.block),
                TickPriority::Normal,
            );
        }
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        if args.source_block == args.block
            && fewer_neighbors_than(args.world, args.block, args.position, NEIGHBORS_TO_MELT)
        {
            melt(args.world, args.block, args.position);
        }
    }

    fn broken(&self, args: BrokenArgs<'_>) {
        player_destroy(&args);
    }
}

#[pumpkin_macros::pumpkin_block("minecraft:brittle_ice")]
pub struct BrittleIceBlock;

impl BrittleIceBlock {
    fn should_entity_increase_cracking(args: &OnEntityStepArgs<'_>) -> bool {
        let entity = args.entity.get_entity();
        if args.entity.get_living_entity().is_none()
            || entity
                .entity_type
                .has_tag(&tag::EntityType::MINECRAFT_DOES_NOT_BREAK_BRITTLE_ICE)
        {
            return false;
        }
        args.entity.get_player().map_or_else(
            || args.world.level_info.load().game_rules.mob_griefing,
            |player| !args.world.is_in_spawn_protection(player, args.position),
        )
    }
}

impl BlockBehaviour for BrittleIceBlock {
    fn on_entity_step(&self, args: OnEntityStepArgs<'_>) {
        if Self::should_entity_increase_cracking(&args)
            && !args
                .world
                .is_block_tick_scheduled(args.position, args.block)
        {
            if slightly_melt(args.world, args.block, args.state.id, args.position) {
                propagate_melting(args.world, args.block, args.position);
            }
            args.world.schedule_block_tick(
                args.block,
                *args.position,
                tick_delay(args.block),
                TickPriority::Normal,
            );
        }
    }

    fn broken(&self, args: BrokenArgs<'_>) {
        player_destroy(&args);
    }
}
