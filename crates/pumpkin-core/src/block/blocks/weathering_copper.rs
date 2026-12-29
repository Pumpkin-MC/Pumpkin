use std::sync::Arc;

use pumpkin_data::block_properties::{
    ChestLikeProperties, ChestType, CopperGolemPose, CopperGolemStatueLikeProperties,
    DoubleBlockHalf, EnumVariants, HorizontalFacing, MangroveRootsLikeProperties,
    OakDoorLikeProperties,
};
use pumpkin_data::block_transformer::{get_next_weathering, get_previous_weathering};
use pumpkin_data::entity::EntityType;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::item::Item;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockId, BlockState, BlockStateId, Mirror, Rotation};
use pumpkin_macros::pumpkin_block_from_tag;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;
use uuid::Uuid;

use crate::block::entities::copper_golem_statue::CopperGolemStatueBlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, BlockMetadata, GetComparatorOutputArgs, GetStateForNeighborUpdateArgs,
    NormalUseArgs, OnPlaceArgs, OnStateReplacedArgs, PathComputationType, RandomTickArgs,
    UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::passive::copper_golem::CopperGolemEntity;
use crate::entity::r#type::from_type;
use crate::world::World;

/// Base chance per random tick to attempt degradation (~5.69%).
pub const BASE_DEGRADATION_CHANCE: f32 = 0.056_888_89;

/// Scan distance in Manhattan metric for neighboring copper blocks.
pub const SCAN_DISTANCE: i32 = 4;

/// Weathering states for oxidizable copper blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WeatherState {
    Unaffected = 0,
    Exposed = 1,
    Weathered = 2,
    Oxidized = 3,
}

impl WeatherState {
    #[must_use]
    pub const fn ordinal(&self) -> usize {
        *self as usize
    }

    #[must_use]
    pub const fn from_ordinal(ordinal: usize) -> Option<Self> {
        match ordinal {
            0 => Some(Self::Unaffected),
            1 => Some(Self::Exposed),
            2 => Some(Self::Weathered),
            3 => Some(Self::Oxidized),
            _ => None,
        }
    }

    #[must_use]
    pub const fn next(&self) -> Option<Self> {
        match self {
            Self::Unaffected => Some(Self::Exposed),
            Self::Exposed => Some(Self::Weathered),
            Self::Weathered => Some(Self::Oxidized),
            Self::Oxidized => None,
        }
    }

    #[must_use]
    pub const fn previous(&self) -> Option<Self> {
        match self {
            Self::Unaffected => None,
            Self::Exposed => Some(Self::Unaffected),
            Self::Weathered => Some(Self::Exposed),
            Self::Oxidized => Some(Self::Weathered),
        }
    }

    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Unaffected => "unaffected",
            Self::Exposed => "exposed",
            Self::Weathered => "weathered",
            Self::Oxidized => "oxidized",
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "unaffected" => Some(Self::Unaffected),
            "exposed" => Some(Self::Exposed),
            "weathered" => Some(Self::Weathered),
            "oxidized" => Some(Self::Oxidized),
            _ => None,
        }
    }
}

/// Generic interface for blocks that change over time based on random ticks.
pub trait ChangeOverTimeBlock<T> {
    const SCAN_DISTANCE: i32 = SCAN_DISTANCE;
    const BASE_DEGRADATION_CHANCE: f32 = BASE_DEGRADATION_CHANCE;

    fn get_age(&self, block: &Block) -> Option<T>;
    fn get_chance_modifier(&self, age: T) -> f32;
    fn get_next(&self, block: &Block) -> Option<&'static Block>;
    fn get_previous(&self, block: &Block) -> Option<&'static Block>;
    fn get_first(&self, block: &Block) -> Option<&'static Block>;
}

/// Trait implemented by all weathering copper blocks.
pub trait WeatheringCopper: ChangeOverTimeBlock<WeatherState> {
    fn get_age(&self, block: &Block) -> Option<WeatherState> {
        get_weather_state(block)
    }

    fn get_chance_modifier(&self, age: WeatherState) -> f32 {
        get_chance_modifier(age)
    }

    fn get_next(&self, block: &Block) -> Option<&'static Block> {
        get_next(block)
    }

    fn get_previous(&self, block: &Block) -> Option<&'static Block> {
        get_previous(block)
    }

    fn get_first(&self, block: &Block) -> Option<&'static Block> {
        get_first(block)
    }
}

/// Returns the next oxidized block in sequence, or `None` if already oxidized or not a weathering copper block.
#[must_use]
pub fn get_next(block: &Block) -> Option<&'static Block> {
    get_next_weathering(block.id).map(BlockId::to_block)
}

/// Returns the previous deoxidized block in sequence, or `None` if unaffected or not a weathering copper block.
#[must_use]
pub fn get_previous(block: &Block) -> Option<&'static Block> {
    get_previous_weathering(block.id).map(BlockId::to_block)
}

/// Returns the first unaffected block in this copper family, or `None` if not a weathering copper block.
#[must_use]
pub fn get_first(block: &Block) -> Option<&'static Block> {
    if get_previous(block).is_none() && get_next(block).is_none() {
        return None;
    }
    let mut first = Block::from_id(block.id);
    while let Some(prev) = get_previous(first) {
        first = prev;
    }
    Some(first)
}

/// Returns the `WeatherState` of the given block, or `None` if it is not an unwaxed weathering copper block.
#[must_use]
pub fn get_weather_state(block: &Block) -> Option<WeatherState> {
    if get_previous(block).is_none() && get_next(block).is_none() {
        return None;
    }
    let mut steps = 0usize;
    let mut cur = block;
    while let Some(prev) = get_previous(cur) {
        cur = prev;
        steps += 1;
    }
    WeatherState::from_ordinal(steps)
}

/// Returns true if the block can weather further (has a next state).
#[must_use]
pub fn is_weathering(block: &Block) -> bool {
    get_next(block).is_some()
}

/// Returns chance modifier for a given weather state (0.75 for Unaffected, 1.0 otherwise).
#[must_use]
pub const fn get_chance_modifier(state: WeatherState) -> f32 {
    match state {
        WeatherState::Unaffected => 0.75,
        WeatherState::Exposed | WeatherState::Weathered | WeatherState::Oxidized => 1.0,
    }
}

/// Returns the next block state for a weathering copper block, preserving all properties.
#[must_use]
pub fn get_next_state(current_block: &Block, state_id: BlockStateId) -> Option<BlockStateId> {
    let next_block = get_next(current_block)?;
    Some(next_block.with_properties_of(current_block, state_id))
}

/// Returns the previous block state for a weathering copper block, preserving all properties.
#[must_use]
pub fn get_previous_state(current_block: &Block, state_id: BlockStateId) -> Option<BlockStateId> {
    let prev_block = get_previous(current_block)?;
    Some(prev_block.with_properties_of(current_block, state_id))
}

/// Returns the first (unaffected) block state in this family, preserving all properties.
#[must_use]
pub fn get_first_state(current_block: &Block, state_id: BlockStateId) -> BlockStateId {
    get_first(current_block).map_or(state_id, |first_block| {
        if first_block == current_block {
            state_id
        } else {
            first_block.with_properties_of(current_block, state_id)
        }
    })
}

/// Scans neighbors within Manhattan distance 4 for other weathering copper blocks.
///
/// Returns `None` if any neighbor has a lower oxidation level (which completely suppresses oxidation).
/// Returns `Some((same_age_count, higher_age_count))` otherwise.
#[must_use]
pub fn scan_neighbor_oxidation_levels(
    world: &World,
    center: &BlockPos,
    current_age: WeatherState,
) -> Option<(usize, usize)> {
    let mut same_age_count = 0;
    let mut higher_age_count = 0;

    for dx in -SCAN_DISTANCE..=SCAN_DISTANCE {
        for dy in -SCAN_DISTANCE..=SCAN_DISTANCE {
            for dz in -SCAN_DISTANCE..=SCAN_DISTANCE {
                let manhattan_dist = dx.abs() + dy.abs() + dz.abs();
                if manhattan_dist > SCAN_DISTANCE || manhattan_dist == 0 {
                    continue;
                }

                let neighbor_pos = BlockPos(Vector3::new(
                    center.0.x + dx,
                    center.0.y + dy,
                    center.0.z + dz,
                ));

                let neighbor_block = world.get_block(&neighbor_pos);
                if let Some(neighbor_age) = get_weather_state(neighbor_block) {
                    if neighbor_age < current_age {
                        // Suppressed by a lower-age neighbor nearby
                        return None;
                    }
                    if neighbor_age > current_age {
                        higher_age_count += 1;
                    } else {
                        same_age_count += 1;
                    }
                }
            }
        }
    }

    Some((same_age_count, higher_age_count))
}

/// Executes a random tick change-over-time attempt on a weathering copper block using vanilla's probability formula.
pub fn change_over_time(world: &Arc<World>, position: &BlockPos, block: &Block) {
    use rand::RngExt;

    let Some(current_age) = get_weather_state(block) else {
        return;
    };
    let Some(next_block) = get_next(block) else {
        return;
    };

    if rand::rng().random::<f32>() >= BASE_DEGRADATION_CHANCE {
        return;
    }

    let Some((same_age_count, higher_age_count)) =
        scan_neighbor_oxidation_levels(world, position, current_age)
    else {
        return;
    };

    let ratio = (higher_age_count + 1) as f32 / (higher_age_count + same_age_count + 1) as f32;
    let chance = ratio * ratio * get_chance_modifier(current_age);

    if rand::rng().random::<f32>() >= chance {
        return;
    }

    let current_state_id = world.get_block_state_id(position);
    let new_state_id = next_block.with_properties_of(block, current_state_id);

    world.set_block_state(position, new_state_id, BlockFlags::NOTIFY_ALL);

    if block.has_built_in_tag(&pumpkin_data::tag::Block::MINECRAFT_DOORS) {
        let door_props = OakDoorLikeProperties::from_state_id(current_state_id);
        if door_props.half == DoubleBlockHalf::Lower {
            let top_pos = position.up();
            let (top_block, top_state_id) = world.get_block_and_state_id(&top_pos);
            if top_block == block {
                let top_new_state_id = next_block.with_properties_of(top_block, top_state_id);
                world.set_block_state(&top_pos, top_new_state_id, BlockFlags::NOTIFY_ALL);
            }
        }
    }
    // Chest: update right companion chest if double chest
    else if block == &Block::COPPER_CHEST
        || block == &Block::EXPOSED_COPPER_CHEST
        || block == &Block::WEATHERED_COPPER_CHEST
    {
        let chest_props = ChestLikeProperties::from_state_id(current_state_id);
        if chest_props.r#type == ChestType::Left {
            let right_dir = chest_props.facing.rotate_clockwise();
            let right_pos = position.offset(right_dir.to_offset());
            let (right_block, right_state_id) = world.get_block_and_state_id(&right_pos);
            if right_block == block {
                let right_new_state_id = next_block.with_properties_of(right_block, right_state_id);
                world.set_block_state(&right_pos, right_new_state_id, BlockFlags::NOTIFY_LISTENERS);
            }
        }
    }
}

macro_rules! impl_weathering_copper {
    ($ty:ty) => {
        impl ChangeOverTimeBlock<WeatherState> for $ty {
            fn get_age(&self, block: &Block) -> Option<WeatherState> {
                get_weather_state(block)
            }

            fn get_chance_modifier(&self, age: WeatherState) -> f32 {
                get_chance_modifier(age)
            }

            fn get_next(&self, block: &Block) -> Option<&'static Block> {
                get_next(block)
            }

            fn get_previous(&self, block: &Block) -> Option<&'static Block> {
                get_previous(block)
            }

            fn get_first(&self, block: &Block) -> Option<&'static Block> {
                get_first(block)
            }
        }

        impl WeatheringCopper for $ty {}
    };
}

/// Weathering behavior for copper blocks without a specialized handler.
#[derive(Default)]
pub struct WeatheringCopperBlock;

impl_weathering_copper!(WeatheringCopperBlock);

impl BlockMetadata for WeatheringCopperBlock {
    fn ids() -> Box<[BlockId]> {
        [
            BlockId::COPPER_BLOCK,
            BlockId::EXPOSED_COPPER,
            BlockId::WEATHERED_COPPER,
            BlockId::OXIDIZED_COPPER,
            BlockId::CUT_COPPER,
            BlockId::EXPOSED_CUT_COPPER,
            BlockId::WEATHERED_CUT_COPPER,
            BlockId::OXIDIZED_CUT_COPPER,
            BlockId::CHISELED_COPPER,
            BlockId::EXPOSED_CHISELED_COPPER,
            BlockId::WEATHERED_CHISELED_COPPER,
            BlockId::OXIDIZED_CHISELED_COPPER,
        ]
        .into()
    }
}

impl BlockBehaviour for WeatheringCopperBlock {
    fn random_tick(&self, args: RandomTickArgs<'_>) {
        change_over_time(args.world, args.position, args.block);
    }
}

/// Weathering copper grate blocks.
#[derive(Default)]
pub struct WeatheringCopperGrateBlock;

impl_weathering_copper!(WeatheringCopperGrateBlock);

impl BlockMetadata for WeatheringCopperGrateBlock {
    fn ids() -> Box<[BlockId]> {
        [
            BlockId::COPPER_GRATE,
            BlockId::EXPOSED_COPPER_GRATE,
            BlockId::WEATHERED_COPPER_GRATE,
            BlockId::OXIDIZED_COPPER_GRATE,
            BlockId::WAXED_COPPER_GRATE,
            BlockId::WAXED_EXPOSED_COPPER_GRATE,
            BlockId::WAXED_WEATHERED_COPPER_GRATE,
            BlockId::WAXED_OXIDIZED_COPPER_GRATE,
        ]
        .into()
    }
}

impl BlockBehaviour for WeatheringCopperGrateBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = MangroveRootsLikeProperties::default(args.block);
        props.waterlogged = args.replacing.water_source();
        props.to_state_id(args.block)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let props = MangroveRootsLikeProperties::from_state_id(args.state_id);
        if props.waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                pumpkin_data::fluid::Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        change_over_time(args.world, args.position, args.block);
    }
}

/// Copper golem statue blocks (unwaxed and waxed).
#[pumpkin_block_from_tag("minecraft:copper_golem_statues")]
pub struct CopperGolemStatueBlock;

impl_weathering_copper!(CopperGolemStatueBlock);

impl CopperGolemStatueBlock {
    const fn next_pose(pose: CopperGolemPose) -> CopperGolemPose {
        match pose {
            CopperGolemPose::Standing => CopperGolemPose::Sitting,
            CopperGolemPose::Sitting => CopperGolemPose::Running,
            CopperGolemPose::Running => CopperGolemPose::Star,
            CopperGolemPose::Star => CopperGolemPose::Standing,
        }
    }

    const fn horizontal_facing_to_yaw(facing: HorizontalFacing) -> f32 {
        match facing {
            HorizontalFacing::South => 0.0,
            HorizontalFacing::West => 90.0,
            HorizontalFacing::North => 180.0,
            HorizontalFacing::East => 270.0,
        }
    }

    fn update_pose(world: &Arc<World>, block: &Block, pos: &BlockPos) {
        let state_id = world.get_block_state_id(pos);
        let mut props = CopperGolemStatueLikeProperties::from_state_id(state_id);
        props.copper_golem_pose = Self::next_pose(props.copper_golem_pose);
        world.set_block_state(pos, props.to_state_id(block), BlockFlags::NOTIFY_ALL);
        world.play_sound(
            Sound::EntityCopperGolemBecomeStatue,
            SoundCategory::Blocks,
            &pos.to_f64(),
        );
        world.update_neighbour_for_output_signal(pos, block);
    }
}

impl BlockBehaviour for CopperGolemStatueBlock {
    fn should_changed_state_keep_block_entity(&self, old_block: &Block) -> bool {
        old_block.has_tag(&tag::Block::MINECRAFT_COPPER_GOLEM_STATUES)
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = CopperGolemStatueLikeProperties::default(args.block);
        props.facing = args.player.get_entity().get_horizontal_facing().opposite();
        props.waterlogged = args.replacing.water_source();
        props.to_state_id(args.block)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let props = CopperGolemStatueLikeProperties::from_state_id(args.state_id);
        if props.waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                pumpkin_data::fluid::Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if args.item_stack.item.has_tag(&tag::Item::MINECRAFT_AXES) {
            if args.block == &Block::COPPER_GOLEM_STATUE {
                let state_id = args.world.get_block_state_id(args.position);
                let props = CopperGolemStatueLikeProperties::from_state_id(state_id);
                let custom_name = args.world.get_block_entity(args.position).and_then(|be| {
                    be.as_any()
                        .downcast_ref::<CopperGolemStatueBlockEntity>()
                        .and_then(|statue| {
                            statue
                                .custom_name
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .clone()
                        })
                });

                args.world.set_block_state(
                    args.position,
                    Block::AIR.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );

                let spawn_pos = Vector3::new(
                    f64::from(args.position.0.x) + 0.5,
                    f64::from(args.position.0.y),
                    f64::from(args.position.0.z) + 0.5,
                );
                let golem = from_type(
                    &EntityType::COPPER_GOLEM,
                    spawn_pos,
                    args.world,
                    Uuid::new_v4(),
                );
                let yaw = Self::horizontal_facing_to_yaw(props.facing);
                let entity = golem.get_entity();
                entity.set_rotation(yaw, 0.0);
                entity.head_yaw.store(yaw);
                entity.body_yaw.store(yaw);
                if let Some(name) = custom_name {
                    entity.set_custom_name(name);
                }
                if let Some(copper_golem) = golem.cast_any().downcast_ref::<CopperGolemEntity>() {
                    copper_golem.play_spawn_sound();
                }
                args.world.spawn_entity(golem);

                if args.player.gamemode.load() != GameMode::Creative {
                    let _ = args.item_stack.damage_item(1);
                }
                return BlockActionResult::Success;
            }
            return BlockActionResult::Pass;
        }
        if args.item_stack.item.id == Item::HONEYCOMB.id {
            return BlockActionResult::Pass;
        }
        BlockActionResult::PassToDefaultBlockAction
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        Self::update_pose(args.world, args.block, args.position);
        BlockActionResult::Success
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        args.world
            .update_neighbour_for_output_signal(args.position, args.block);
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        let props = CopperGolemStatueLikeProperties::from_state_id(args.state.id);
        Some(props.copper_golem_pose.to_index() as u8 + 1)
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        change_over_time(args.world, args.position, args.block);
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        let mut props = CopperGolemStatueLikeProperties::from_state_id(state_id);
        props.facing = rotation.rotate_horizontal(props.facing);
        BlockState::from_id(props.to_state_id(block))
    }

    fn mirror(&self, block: &Block, state_id: BlockStateId, mirror: Mirror) -> &'static BlockState {
        let props = CopperGolemStatueLikeProperties::from_state_id(state_id);
        let rotation = mirror.get_rotation_for_horizontal(props.facing);
        self.rotate(block, state_id, rotation)
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{get_next, get_weather_state};
    use pumpkin_data::block_properties::has_random_ticks;
    use pumpkin_data::{Block, BlockId};

    fn copper_blocks() -> impl Iterator<Item = &'static Block> {
        (0..BlockId::COUNT)
            .filter_map(BlockId::new)
            .map(BlockId::to_block)
            .filter(|block| block.name.contains("copper"))
    }

    /// Vanilla copper blocks tick randomly exactly when `getNext` has a next stage.
    #[test]
    fn copper_blocks_with_a_next_stage_are_exactly_the_randomly_ticking_ones() {
        let mut mismatches = Vec::new();
        for block in copper_blocks() {
            for state in block.states {
                let ticks = has_random_ticks(state.id);
                let next = get_next(block);
                if ticks != next.is_some() {
                    mismatches.push(format!(
                        "{} (state {}): random ticks {ticks}, next {:?}",
                        block.name,
                        state.id.as_u16(),
                        next.map(|b| b.name)
                    ));
                }
            }
        }
        mismatches.dedup_by(|a, b| a.split(' ').next() == b.split(' ').next());
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    /// Each next stage is one weather state further, as in vanilla
    /// `WeatheringCopper.NEXT_BY_BLOCK`.
    #[test]
    fn next_stage_is_one_weather_state_further() {
        for block in copper_blocks() {
            let Some(next) = get_next(block) else {
                continue;
            };
            let (Some(age), Some(next_age)) = (get_weather_state(block), get_weather_state(next))
            else {
                panic!("{} -> {} is missing a weather state", block.name, next.name);
            };
            assert_eq!(
                next_age as u8,
                age as u8 + 1,
                "{} -> {} skips a stage",
                block.name,
                next.name
            );
        }
    }

    /// Vanilla `getNext` uses `withPropertiesOf`, so oxidizing keeps every property.
    #[test]
    fn weathering_keeps_every_property() {
        for block in copper_blocks() {
            let Some(next) = get_next(block) else {
                continue;
            };
            for state in block.states {
                let next_state = next.with_properties_of(block, state.id);
                let before: Vec<_> = block
                    .property_values(state.id)
                    .map(|p| (p.key_str(), p.value_str()))
                    .collect();
                let after: Vec<_> = next
                    .property_values(next_state)
                    .map(|p| (p.key_str(), p.value_str()))
                    .collect();
                assert_eq!(before, after, "{} -> {}", block.name, next.name);
            }
        }
    }
}
