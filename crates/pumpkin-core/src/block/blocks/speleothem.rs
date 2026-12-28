use std::sync::Arc;

use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, BlockStateId,
    block_properties::{SpeleothemThickness, VerticalDirection},
    damage::DamageType,
    entity::EntityType,
    fluid::Fluid,
    game_event::GameEvent,
    speleothem::SpeleothemState,
    tag::{self, Taggable},
    world::WorldEvent,
};
use pumpkin_macros::pumpkin_block_from_tag;
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos};
use pumpkin_world::{
    tick::TickPriority,
    world::{BlockAccessor, BlockFlags},
};
use rand::RngExt;

use crate::{
    block::{
        BlockBehaviour, CanPlaceAtArgs, GetStateForNeighborUpdateArgs, OnLandedUponArgs,
        OnPlaceArgs, OnProjectileHitArgs, OnScheduledTickArgs, PathComputationType, RandomTickArgs,
        is_open_shulker_box_face,
    },
    entity::{
        EntityBase,
        falling::FallingEntity,
        player::Player,
        projectile::{may_break, may_interact},
    },
    world::World,
};

const MIN_TRIDENT_VELOCITY_TO_BREAK_SPELEOTHEM: f64 = 0.6;
const STALACTITE_DAMAGE_PER_FALL_DISTANCE_AND_SIZE: f32 = 1.0;
const STALACTITE_MAX_DAMAGE: i32 = 40;
const MAX_STALACTITE_HEIGHT_FOR_DAMAGE_CALCULATION: i32 = 6;
const GROWTH_PROBABILITY_PER_RANDOM_TICK: f32 = 0.011_377_778;
const MAX_GROWTH_LENGTH: i32 = 7;
const MAX_STALAGMITE_SEARCH_RANGE_WHEN_GROWING: i32 = 10;
const STALAGMITE_FALL_DISTANCE_OFFSET: f64 = 2.5;
const STALAGMITE_FALL_DAMAGE_MODIFIER: f32 = 2.0;

const ICICLE_MAX_GROWING_LENGTH: i32 = 4;
const ICICLE_BREAKS_IF_ABOVE_LIGHT_LEVEL: u8 = 4;
const SULFUR_SPIKE_MAX_GROWING_LENGTH: i32 = 2;
const MAX_SEARCH_LENGTH_WHEN_CHECKING_DRIP_TYPE: i32 = 11;
const MAX_SEARCH_LENGTH_BETWEEN_STALACTITE_TIP_AND_CAULDRON: i32 = 11;
const WATER_TRANSFER_PROBABILITY_PER_RANDOM_TICK: f32 = 0.175_781_25;
const LAVA_TRANSFER_PROBABILITY_PER_RANDOM_TICK: f32 = 0.058_593_75;
const REQUIRED_SPACE_TO_DRIP_THROUGH_NON_SOLID_BLOCK: BoundingBox =
    BoundingBox::new_array([0.375, 0.0, 0.375], [0.625, 1.0, 0.625]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CauldronDripFluid {
    Water,
    Lava,
}

impl CauldronDripFluid {
    const fn transfer_probability(self) -> f32 {
        match self {
            Self::Water => WATER_TRANSFER_PROBABILITY_PER_RANDOM_TICK,
            Self::Lava => LAVA_TRANSFER_PROBABILITY_PER_RANDOM_TICK,
        }
    }
}

#[derive(Clone, Copy)]
struct FluidAboveStalactite {
    pos: BlockPos,
    fluid: CauldronDripFluid,
    from_mud: bool,
}

#[pumpkin_block_from_tag("minecraft:speleothems")]
pub struct SpeleothemBlock;

const fn block_to_grow_on(block: &Block) -> &'static Block {
    match block.id {
        BlockId::ICICLE => &Block::PACKED_ICE,
        BlockId::SULFUR_SPIKE => &Block::SULFUR,
        _ => &Block::DRIPSTONE_BLOCK,
    }
}

const fn max_growth_length(block: &Block) -> i32 {
    match block.id {
        BlockId::ICICLE => ICICLE_MAX_GROWING_LENGTH,
        BlockId::SULFUR_SPIKE => SULFUR_SPIKE_MAX_GROWING_LENGTH,
        _ => MAX_GROWTH_LENGTH,
    }
}

#[must_use]
pub const fn stalactite_landing_sound(block: &Block) -> Option<WorldEvent> {
    match block.id {
        BlockId::POINTED_DRIPSTONE => Some(WorldEvent::SoundPointedDripstoneLand),
        BlockId::SULFUR_SPIKE => Some(WorldEvent::SoundSulfurSpikeLand),
        BlockId::ICICLE => Some(WorldEvent::SoundIcicleLand),
        _ => None,
    }
}

const fn opposite(dir: VerticalDirection) -> VerticalDirection {
    match dir {
        VerticalDirection::Up => VerticalDirection::Down,
        VerticalDirection::Down => VerticalDirection::Up,
    }
}

const fn to_block_direction(dir: VerticalDirection) -> BlockDirection {
    match dir {
        VerticalDirection::Up => BlockDirection::Up,
        VerticalDirection::Down => BlockDirection::Down,
    }
}

fn relative(pos: &BlockPos, dir: VerticalDirection) -> BlockPos {
    match dir {
        VerticalDirection::Up => pos.up(),
        VerticalDirection::Down => pos.down(),
    }
}

fn is_water_source(world: &World, pos: &BlockPos) -> bool {
    let (fluid, state) = world.get_fluid_and_fluid_state(pos);
    fluid.id == Fluid::WATER.id && state.is_source
}

/// Vanilla wants both the tag and a `SpeleothemBlock`.
fn is_speleothem(block: &Block) -> bool {
    block.has_tag(&tag::Block::MINECRAFT_SPELEOTHEMS)
        && block.has_built_in_tag(&tag::Block::MINECRAFT_SPELEOTHEMS)
}

fn is_speleothem_with_direction(
    block: &Block,
    state_id: BlockStateId,
    tip: VerticalDirection,
) -> bool {
    is_speleothem(block) && SpeleothemState::from_state(block, state_id).tip_direction == tip
}

fn is_stalagmite(block: &Block, state_id: BlockStateId) -> bool {
    is_speleothem_with_direction(block, state_id, VerticalDirection::Up)
}

fn is_stalactite(block: &Block, state_id: BlockStateId) -> bool {
    is_speleothem_with_direction(block, state_id, VerticalDirection::Down)
}

fn is_tip(block: &Block, state_id: BlockStateId, include_merged_tip: bool) -> bool {
    if !is_speleothem(block) {
        return false;
    }
    let thickness = SpeleothemState::from_state(block, state_id).thickness;
    thickness == SpeleothemThickness::Tip
        || include_merged_tip && thickness == SpeleothemThickness::TipMerge
}

fn is_free_hanging_stalactite(block: &Block, state_id: BlockStateId) -> bool {
    let props = SpeleothemState::from_state(block, state_id);
    is_stalactite(block, state_id)
        && props.thickness == SpeleothemThickness::Tip
        && !props.waterlogged
}

fn is_stalactite_start_pos(
    world: &dyn BlockAccessor,
    block: &Block,
    state_id: BlockStateId,
    pos: &BlockPos,
) -> bool {
    is_stalactite(block, state_id) && world.get_block(&pos.up()) != block
}

fn is_stalagmite_start_pos(
    world: &dyn BlockAccessor,
    block: &Block,
    state_id: BlockStateId,
    pos: &BlockPos,
) -> bool {
    is_stalagmite(block, state_id) && world.get_block(&pos.down()) != block
}

fn is_valid_speleothem_placement(
    world: &dyn BlockAccessor,
    block: &Block,
    pos: &BlockPos,
    tip: VerticalDirection,
) -> bool {
    let behind_pos = relative(pos, opposite(tip));
    let (behind_block, behind_state) = world.get_block_and_state(&behind_pos);
    behind_state.is_side_solid(to_block_direction(tip))
        && !is_open_shulker_box_face(world, &behind_pos, to_block_direction(tip))
        || is_speleothem_with_direction(behind_block, behind_state.id, tip) && behind_block == block
}

fn calculate_tip_direction(
    world: &dyn BlockAccessor,
    block: &Block,
    pos: &BlockPos,
    default_tip: VerticalDirection,
) -> Option<VerticalDirection> {
    if is_valid_speleothem_placement(world, block, pos, default_tip) {
        Some(default_tip)
    } else if is_valid_speleothem_placement(world, block, pos, opposite(default_tip)) {
        Some(opposite(default_tip))
    } else {
        None
    }
}

fn calculate_speleothem_thickness(
    world: &dyn BlockAccessor,
    block: &Block,
    pos: &BlockPos,
    tip: VerticalDirection,
    merge_opposing_tips: bool,
) -> SpeleothemThickness {
    let base = opposite(tip);
    let (in_front_block, in_front_state) = world.get_block_and_state(&relative(pos, tip));
    if is_speleothem_with_direction(in_front_block, in_front_state.id, base)
        && in_front_block == block
    {
        let in_front_thickness =
            SpeleothemState::from_state(in_front_block, in_front_state.id).thickness;
        if !merge_opposing_tips && in_front_thickness != SpeleothemThickness::TipMerge {
            SpeleothemThickness::Tip
        } else {
            SpeleothemThickness::TipMerge
        }
    } else if !is_speleothem_with_direction(in_front_block, in_front_state.id, tip) {
        SpeleothemThickness::Tip
    } else {
        let in_front_thickness =
            SpeleothemState::from_state(in_front_block, in_front_state.id).thickness;
        if in_front_thickness != SpeleothemThickness::Tip
            && in_front_thickness != SpeleothemThickness::TipMerge
        {
            let (behind_block, behind_state) = world.get_block_and_state(&relative(pos, base));
            if is_speleothem_with_direction(behind_block, behind_state.id, tip) {
                SpeleothemThickness::Middle
            } else {
                SpeleothemThickness::Base
            }
        } else {
            SpeleothemThickness::Frustum
        }
    }
}

fn nearest_looking_vertical_direction(player: &Player) -> VerticalDirection {
    let (_, pitch) = player.rotation();
    if pitch < 0.0 {
        VerticalDirection::Up
    } else {
        VerticalDirection::Down
    }
}

fn spawn_falling_stalactite(world: &Arc<World>, state_id: BlockStateId, pos: &BlockPos) {
    let mut fall_pos = *pos;
    let mut fall_state = state_id;
    let mut fall_block = Block::from_state_id(fall_state);

    while is_stalactite(fall_block, fall_state) {
        let entity = FallingEntity::replace_spawn(world, fall_pos, fall_state);
        if is_tip(fall_block, fall_state, true) {
            let size =
                (1 + pos.0.y - fall_pos.0.y).max(MAX_STALACTITE_HEIGHT_FOR_DAMAGE_CALCULATION);
            let damage_per_fall_distance =
                STALACTITE_DAMAGE_PER_FALL_DISTANCE_AND_SIZE * size as f32;
            if let Some(entity) = entity {
                entity.set_hurts_entities(damage_per_fall_distance, STALACTITE_MAX_DAMAGE);
            }
            break;
        }

        fall_pos = fall_pos.down();
        (fall_block, fall_state) = {
            let (block, state) = world.get_block_and_state(&fall_pos);
            (block, state.id)
        };
    }
}

fn find_tip(
    world: &World,
    block: &Block,
    state_id: BlockStateId,
    pos: &BlockPos,
    max_search_length: i32,
    include_merged_tip: bool,
) -> Option<BlockPos> {
    if is_tip(block, state_id, include_merged_tip) {
        return Some(*pos);
    }

    let search_direction = SpeleothemState::from_state(block, state_id).tip_direction;
    let mut mutable_pos = *pos;
    for _ in 1..max_search_length {
        mutable_pos = relative(&mutable_pos, search_direction);
        let (found_block, found_state) = world.get_block_and_state(&mutable_pos);
        if is_tip(found_block, found_state.id, include_merged_tip) {
            return Some(mutable_pos);
        }

        if !world.is_in_height_limit(mutable_pos.0.y)
            || found_block != block
            || SpeleothemState::from_state(found_block, found_state.id).tip_direction
                != search_direction
        {
            return None;
        }
    }
    None
}

impl SpeleothemBlock {
    fn icicle_would_melt(world: &World, pos: &BlockPos) -> bool {
        world.water_evaporates(pos)
            || world.get_block_light_level(pos).unwrap_or(0) > ICICLE_BREAKS_IF_ABOVE_LIGHT_LEVEL
            || world
                .get_block(&pos.down())
                .has_tag(&tag::Block::MINECRAFT_MELTS_ICICLE_ABOVE)
            || world
                .get_block(&pos.down_height(2))
                .has_tag(&tag::Block::MINECRAFT_MELTS_ICICLE_ABOVE)
    }

    fn can_grow(world: &World, block: &Block, pos: &BlockPos) -> bool {
        if world.get_block(&pos.up()) != block_to_grow_on(block) {
            return false;
        }
        match block.id {
            BlockId::POINTED_DRIPSTONE => is_water_source(world, &pos.up_height(2)),
            BlockId::ICICLE => {
                let (block_here, state_here) = world.get_block_and_state(pos);
                !Self::icicle_would_melt(world, pos) && is_stalactite(block_here, state_here.id)
            }
            _ => true,
        }
    }

    fn grow_stalactite_or_stalagmite_if_possible(
        world: &Arc<World>,
        block: &Block,
        start_state: BlockStateId,
        start_pos: &BlockPos,
    ) {
        if !Self::can_grow(world, block, start_pos) {
            return;
        }
        let Some(tip_pos) = find_tip(
            world,
            block,
            start_state,
            start_pos,
            max_growth_length(block),
            false,
        ) else {
            return;
        };
        let (tip_block, tip_state) = world.get_block_and_state(&tip_pos);
        if !is_free_hanging_stalactite(tip_block, tip_state.id)
            || !Self::can_tip_grow(world, block, tip_state.id, &tip_pos)
        {
            return;
        }

        let grow_down = block == &Block::ICICLE || rand::rng().random_bool(0.5);
        if grow_down {
            Self::grow(world, block, &tip_pos, VerticalDirection::Down);
        } else {
            Self::grow_stalagmite_below(world, block, &tip_pos);
        }
    }

    fn can_tip_grow(
        world: &World,
        block: &Block,
        tip_state: BlockStateId,
        tip_pos: &BlockPos,
    ) -> bool {
        let grow_direction = SpeleothemState::from_state(block, tip_state).tip_direction;
        let grow_pos = relative(tip_pos, grow_direction);
        let (grow_block, grow_state) = world.get_block_and_state(&grow_pos);
        if !world.get_fluid_and_fluid_state(&grow_pos).1.is_empty {
            return false;
        }
        grow_state.is_air()
            || Self::is_unmerged_tip_with_direction(
                block,
                grow_block,
                grow_state.id,
                opposite(grow_direction),
            )
    }

    fn is_unmerged_tip_with_direction(
        speleothem: &Block,
        block: &Block,
        state_id: BlockStateId,
        tip: VerticalDirection,
    ) -> bool {
        is_tip(block, state_id, false)
            && SpeleothemState::from_state(block, state_id).tip_direction == tip
            && block == speleothem
    }

    fn grow(world: &Arc<World>, block: &Block, grow_from: &BlockPos, grow_to: VerticalDirection) {
        let target_pos = relative(grow_from, grow_to);
        let (existing_block, existing_state) = world.get_block_and_state(&target_pos);
        if Self::is_unmerged_tip_with_direction(
            block,
            existing_block,
            existing_state.id,
            opposite(grow_to),
        ) && block != &Block::ICICLE
        {
            Self::create_merged_tips(world, block, existing_state.id, &target_pos);
        } else if existing_state.is_air() || existing_block == &Block::WATER {
            Self::create_speleothem(world, block, &target_pos, grow_to, SpeleothemThickness::Tip);
        }
    }

    fn create_speleothem(
        world: &Arc<World>,
        block: &Block,
        pos: &BlockPos,
        tip: VerticalDirection,
        thickness: SpeleothemThickness,
    ) {
        let mut props = SpeleothemState::default_for(block);
        props.tip_direction = tip;
        props.thickness = thickness;
        props.waterlogged = is_water_source(world.as_ref(), pos);
        world.set_block_state(pos, props.to_state(block), BlockFlags::NOTIFY_ALL);
    }

    fn create_merged_tips(
        world: &Arc<World>,
        block: &Block,
        tip_state: BlockStateId,
        tip_pos: &BlockPos,
    ) {
        let (stalactite_pos, stalagmite_pos) =
            if SpeleothemState::from_state(block, tip_state).tip_direction == VerticalDirection::Up
            {
                (tip_pos.up(), *tip_pos)
            } else {
                (*tip_pos, tip_pos.down())
            };
        Self::create_speleothem(
            world,
            block,
            &stalactite_pos,
            VerticalDirection::Down,
            SpeleothemThickness::TipMerge,
        );
        Self::create_speleothem(
            world,
            block,
            &stalagmite_pos,
            VerticalDirection::Up,
            SpeleothemThickness::TipMerge,
        );
    }

    fn grow_stalagmite_below(world: &Arc<World>, block: &Block, pos_above_stalagmite: &BlockPos) {
        let mut pos = *pos_above_stalagmite;
        for _ in 0..MAX_STALAGMITE_SEARCH_RANGE_WHEN_GROWING {
            pos = pos.down();
            let (found_block, found_state) = world.get_block_and_state(&pos);
            if !world.get_fluid_and_fluid_state(&pos).1.is_empty {
                return;
            }

            if Self::is_unmerged_tip_with_direction(
                block,
                found_block,
                found_state.id,
                VerticalDirection::Up,
            ) && Self::can_tip_grow(world, block, found_state.id, &pos)
            {
                Self::grow(world, block, &pos, VerticalDirection::Up);
                return;
            }

            if is_valid_speleothem_placement(world.as_ref(), block, &pos, VerticalDirection::Up)
                && world.get_fluid(&pos.down()).id != Fluid::WATER.id
            {
                Self::grow(world, block, &pos.down(), VerticalDirection::Up);
                return;
            }

            if block == &Block::POINTED_DRIPSTONE && !can_drip_through(world, &pos, found_state) {
                return;
            }
        }
    }
}

impl BlockBehaviour for SpeleothemBlock {
    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        if let Some(player) = args.player {
            let default_tip = opposite(nearest_looking_vertical_direction(player));
            return calculate_tip_direction(
                args.block_accessor,
                args.block,
                args.position,
                default_tip,
            )
            .is_some();
        }
        let tip = SpeleothemState::from_state(args.block, args.state.id).tip_direction;
        is_valid_speleothem_placement(args.block_accessor, args.block, args.position, tip)
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let default_tip = opposite(nearest_looking_vertical_direction(args.player));
        let Some(tip) = calculate_tip_direction(args.world, args.block, args.position, default_tip)
        else {
            return Block::AIR.default_state.id;
        };

        let merge_opposing_tips = !args.player.get_entity().is_sneaking();
        let mut props = SpeleothemState::default_for(args.block);
        props.tip_direction = tip;
        props.thickness = calculate_speleothem_thickness(
            args.world,
            args.block,
            args.position,
            tip,
            merge_opposing_tips,
        );
        props.waterlogged = args.replacing.water_source();
        if args.block == &Block::ICICLE {
            let state = props.to_state(args.block);
            props.attached = is_stalactite_start_pos(args.world, args.block, state, args.position)
                || is_stalagmite_start_pos(args.world, args.block, state, args.position);
        }
        props.to_state(args.block)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let mut props = SpeleothemState::from_state(args.block, args.state_id);
        if props.waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }

        if args.direction != BlockDirection::Up && args.direction != BlockDirection::Down {
            return args.state_id;
        }

        let tip = props.tip_direction;
        if tip == VerticalDirection::Down
            && args
                .world
                .is_block_tick_scheduled(args.position, args.block)
        {
            return args.state_id;
        }

        if args.direction == to_block_direction(opposite(tip))
            && !is_valid_speleothem_placement(args.world, args.block, args.position, tip)
        {
            let delay = if tip == VerticalDirection::Down { 2 } else { 1 };
            args.world
                .schedule_block_tick(args.block, *args.position, delay, TickPriority::Normal);
            return args.state_id;
        }

        let merge_opposing_tips = props.thickness == SpeleothemThickness::TipMerge;
        props.thickness = calculate_speleothem_thickness(
            args.world,
            args.block,
            args.position,
            tip,
            merge_opposing_tips,
        );
        props.to_state(args.block)
    }

    fn on_projectile_hit(&self, args: OnProjectileHitArgs<'_>) {
        let projectile = args.projectile.get_entity();
        if may_interact(args.projectile, args.world, args.position)
            && may_break(args.projectile, args.world, args.position)
            && projectile.entity_type == &EntityType::TRIDENT
            && projectile.velocity.load().length() > MIN_TRIDENT_VELOCITY_TO_BREAK_SPELEOTHEM
        {
            args.world
                .break_block(args.position, None, BlockFlags::NOTIFY_ALL);
        }
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let state = args.world.get_block_state_id(args.position);
        let tip = SpeleothemState::from_state(args.block, state).tip_direction;
        if is_stalagmite(args.block, state)
            && !is_valid_speleothem_placement(args.world.as_ref(), args.block, args.position, tip)
        {
            args.world
                .break_block(args.position, None, BlockFlags::NOTIFY_ALL);
        } else {
            spawn_falling_stalactite(args.world, state, args.position);
        }
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        let state = args.world.get_block_state_id(args.position);
        if args.block == &Block::ICICLE {
            let world = args.world.as_ref();
            let is_start_pos = is_stalactite_start_pos(world, args.block, state, args.position)
                || is_stalagmite_start_pos(world, args.block, state, args.position);
            if !is_start_pos && Self::icicle_would_melt(world, args.position) {
                if !is_stalagmite(args.block, state)
                    && (!is_tip(args.block, state, true)
                        || world.get_block_state(&args.position.down()).is_air())
                {
                    spawn_falling_stalactite(args.world, state, args.position);
                } else {
                    args.world
                        .break_block(args.position, None, BlockFlags::NOTIFY_ALL);
                }
                return;
            }
        } else if args.block == &Block::POINTED_DRIPSTONE {
            maybe_transfer_fluid(
                args.world,
                args.position,
                state,
                rand::rng().random::<f32>(),
            );
        }

        if rand::rng().random::<f32>() < GROWTH_PROBABILITY_PER_RANDOM_TICK
            && is_stalactite_start_pos(args.world.as_ref(), args.block, state, args.position)
        {
            Self::grow_stalactite_or_stalagmite_if_possible(
                args.world,
                args.block,
                state,
                args.position,
            );
        }
    }

    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        let entity_pos = args.entity.get_entity().pos.load();
        let pos = BlockPos::floored(entity_pos.x, entity_pos.y, entity_pos.z);
        let (block, state_id) = args.world.get_block_and_state_id(&pos);
        if (block == &Block::POINTED_DRIPSTONE || block == &Block::ICICLE)
            && let props = SpeleothemState::from_state(block, state_id)
            && props.tip_direction == VerticalDirection::Up
            && props.thickness == SpeleothemThickness::Tip
        {
            args.entity.cause_fall_damage_from(
                args.entity,
                args.fall_distance + STALAGMITE_FALL_DISTANCE_OFFSET,
                STALAGMITE_FALL_DAMAGE_MODIFIER,
                DamageType::STALAGMITE,
            );
            return;
        }
        args.entity
            .cause_fall_damage(args.entity, args.fall_distance, 1.0);
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}

pub(crate) fn cauldron_drip_fluid(
    world: &World,
    cauldron_pos: &BlockPos,
) -> Option<CauldronDripFluid> {
    let tip_pos = find_stalactite_tip_above_cauldron(world, cauldron_pos)?;
    let (tip_block, tip_state_id) = world.get_block_and_state_id(&tip_pos);
    get_fluid_above_stalactite(world, tip_block, &tip_pos, tip_state_id).map(|info| info.fluid)
}

fn maybe_transfer_fluid(
    world: &Arc<World>,
    pos: &BlockPos,
    state_id: BlockStateId,
    random_value: f32,
) {
    let block = &Block::POINTED_DRIPSTONE;
    if random_value > WATER_TRANSFER_PROBABILITY_PER_RANDOM_TICK
        || !is_stalactite_start_pos(world.as_ref(), block, state_id, pos)
    {
        return;
    }
    let Some(fluid_info) = get_fluid_above_stalactite(world, block, pos, state_id) else {
        return;
    };
    if random_value >= fluid_info.fluid.transfer_probability() {
        return;
    }
    let Some(tip_pos) = find_tip(
        world,
        block,
        state_id,
        pos,
        MAX_SEARCH_LENGTH_WHEN_CHECKING_DRIP_TYPE,
        false,
    ) else {
        return;
    };

    if fluid_info.from_mud && fluid_info.fluid == CauldronDripFluid::Water {
        let mud = world.get_block_state(&fluid_info.pos);
        world.set_block_state(
            &fluid_info.pos,
            Block::CLAY.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        crate::block::push_entities_up(
            world,
            mud,
            Block::CLAY.default_state.id.to_state(),
            &fluid_info.pos,
        );
        world.emit_game_event(
            GameEvent::BlockChange.name(),
            fluid_info.pos.to_centered_f64(),
        );
        world.sync_world_event(WorldEvent::DripstoneDrip, tip_pos, 0);
        return;
    }

    if let Some((cauldron_pos, cauldron_block)) =
        find_fillable_cauldron_below_stalactite_tip(world, &tip_pos, fluid_info.fluid)
    {
        world.sync_world_event(WorldEvent::DripstoneDrip, tip_pos, 0);
        let fall_distance = tip_pos.0.y - cauldron_pos.0.y;
        let delay = (50 + fall_distance).clamp(0, i32::from(u8::MAX)) as u8;
        world.schedule_block_tick(cauldron_block, cauldron_pos, delay, TickPriority::Normal);
    }
}

fn get_fluid_above_stalactite(
    world: &World,
    speleothem: &Block,
    stalactite_pos: &BlockPos,
    stalactite_state_id: BlockStateId,
) -> Option<FluidAboveStalactite> {
    if !is_stalactite(speleothem, stalactite_state_id) {
        return None;
    }
    let root_pos = find_root_block(
        world,
        speleothem,
        stalactite_pos,
        stalactite_state_id,
        MAX_SEARCH_LENGTH_WHEN_CHECKING_DRIP_TYPE,
    )?;
    let above_pos = root_pos.up();
    if world.get_block(&above_pos) == &Block::MUD && !world.water_evaporates(&above_pos) {
        return Some(FluidAboveStalactite {
            pos: above_pos,
            fluid: CauldronDripFluid::Water,
            from_mud: true,
        });
    }
    let (fluid, fluid_state) = world.get_fluid_and_fluid_state(&above_pos);
    if !fluid_state.is_source {
        return None;
    }
    let fluid = if fluid.matches_type(&Fluid::WATER) {
        CauldronDripFluid::Water
    } else if fluid.matches_type(&Fluid::LAVA) {
        CauldronDripFluid::Lava
    } else {
        return None;
    };
    Some(FluidAboveStalactite {
        pos: above_pos,
        fluid,
        from_mud: false,
    })
}

fn find_root_block(
    world: &World,
    speleothem: &Block,
    pos: &BlockPos,
    state_id: BlockStateId,
    max_search_length: i32,
) -> Option<BlockPos> {
    let tip_direction = SpeleothemState::from_state(speleothem, state_id).tip_direction;
    let mut current = *pos;
    for _ in 1..max_search_length {
        current = relative(&current, opposite(tip_direction));
        let (block, current_state) = world.get_block_and_state_id(&current);
        if block != speleothem {
            return Some(current);
        }
        if !world.is_in_height_limit(current.0.y)
            || SpeleothemState::from_state(block, current_state).tip_direction != tip_direction
        {
            return None;
        }
    }
    None
}

fn find_fillable_cauldron_below_stalactite_tip(
    world: &World,
    stalactite_tip_pos: &BlockPos,
    fluid: CauldronDripFluid,
) -> Option<(BlockPos, &'static Block)> {
    let mut current = *stalactite_tip_pos;
    for _ in 1..MAX_SEARCH_LENGTH_BETWEEN_STALACTITE_TIP_AND_CAULDRON {
        current = current.down();
        let (block, state) = world.get_block_and_state(&current);
        if can_receive_stalactite_drip(block, fluid) {
            return Some((current, block));
        }
        if !world.is_in_height_limit(current.0.y) || !can_drip_through(world, &current, state) {
            return None;
        }
    }
    None
}

fn find_stalactite_tip_above_cauldron(world: &World, cauldron_pos: &BlockPos) -> Option<BlockPos> {
    let mut current = *cauldron_pos;
    for _ in 1..MAX_SEARCH_LENGTH_BETWEEN_STALACTITE_TIP_AND_CAULDRON {
        current = current.up();
        let (block, state) = world.get_block_and_state(&current);
        if is_free_hanging_stalactite(block, state.id) {
            return Some(current);
        }
        if !world.is_in_height_limit(current.0.y) || !can_drip_through(world, &current, state) {
            return None;
        }
    }
    None
}

fn can_receive_stalactite_drip(block: &Block, fluid: CauldronDripFluid) -> bool {
    match block.id {
        BlockId::CAULDRON => true,
        BlockId::WATER_CAULDRON => fluid == CauldronDripFluid::Water,
        _ => false,
    }
}

fn can_drip_through(world: &World, pos: &BlockPos, state: &BlockState) -> bool {
    if state.is_air() {
        return true;
    }
    if state.is_solid_render() || !world.get_fluid_and_fluid_state(pos).1.is_empty {
        return false;
    }
    !state
        .get_block_collision_shapes()
        .any(|shape| shape.intersects(&REQUIRED_SPACE_TO_DRIP_THROUGH_NON_SOLID_BLOCK))
}
