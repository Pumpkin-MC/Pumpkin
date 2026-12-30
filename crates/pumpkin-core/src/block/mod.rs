use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockId, BlockState};

use pumpkin_data::BlockStateId;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::{RandomGenerator, get_seed, xoroshiro128::Xoroshiro};

use crate::entity::experience_orb::ExperienceOrbEntity;
use crate::entity::player::Player;
use crate::world::World;
use crate::world::loot::LootContextParameters;
use std::cmp::Reverse;
use std::num::NonZero;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

pub mod blocks;
pub mod entities;
pub mod fluid;
pub mod placement;
pub mod registry;
pub mod viewer;

use crate::block::registry::BlockActionResult;
use crate::entity::EntityBase;
use crate::server::Server;
use pumpkin_data::BlockDirection;
use pumpkin_data::block_rotation::{Mirror, Rotation};
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{BeesImpl, DataComponentImpl, EquipmentSlot};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::screen_handler::ScreenHandlerFactory;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::{BlockAccessor, BlockFlags};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathComputationType {
    Land,
    Water,
    Air,
}

pub trait BlockMetadata {
    fn ids() -> Box<[BlockId]>;
}

pub trait FluidMetadata {
    fn ids() -> Box<[u16]>;
}

pub trait BlockBehaviour: Send + Sync {
    fn is_valid_bonemeal_target(&self, _args: BonemealArgs<'_>) -> bool {
        false
    }

    fn is_bonemeal_success(&self, _args: BonemealArgs<'_>) -> bool {
        true
    }

    fn perform_bonemeal(&self, _args: BonemealArgs<'_>) {}

    fn normal_use(&self, _args: NormalUseArgs<'_>) -> BlockActionResult {
        BlockActionResult::Pass
    }

    fn get_screen_handler_factory(
        &self,
        _args: GetScreenHandlerFactoryArgs<'_>,
    ) -> Option<Box<dyn ScreenHandlerFactory>> {
        None
    }

    fn use_with_item(&self, _args: UseWithItemArgs<'_>) -> BlockActionResult {
        BlockActionResult::PassToDefaultBlockAction
    }

    fn on_entity_collision(&self, _args: OnEntityCollisionArgs<'_>) {}

    fn on_projectile_hit(&self, _args: OnProjectileHitArgs<'_>) {}

    /// Called when an entity is standing on / walking over the top face of this block.
    fn on_entity_step(&self, _args: OnEntityStepArgs<'_>) {}

    fn should_drop_items_on_explosion(&self) -> bool {
        true
    }

    /// Called before loot callbacks on destructive explosions. A block can commit
    /// its own removal here if teardown depends on the outgoing block entity.
    fn remove_on_explosion(
        &self,
        _args: &ExplodeArgs<'_>,
        _state: BlockStateId,
    ) -> ExplosionRemoval {
        ExplosionRemoval::Default
    }

    fn explode(&self, _args: ExplodeArgs<'_>) {}

    /// Handles the block event, which is an event specific to a block with an integer ID and data.
    ///
    /// returns whether the event was handled successfully
    fn on_synced_block_event(&self, _args: OnSyncedBlockEventArgs<'_>) -> bool {
        false
    }

    /// getPlacementState in source code
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        args.block.default_state.id
    }

    fn random_tick(&self, _args: RandomTickArgs<'_>) {}

    fn can_place_at(&self, _args: CanPlaceAtArgs<'_>) -> bool {
        true
    }

    fn can_update_at(&self, _args: CanUpdateAtArgs<'_>) -> bool {
        false
    }

    /// Vanilla `BlockBehaviour.onPlace` also runs when only properties change.
    fn on_state_placed(&self, args: PlacedArgs<'_>) {
        if args.old_state_id.to_block() != args.block {
            self.placed(args);
        }
    }

    /// Called when a different block replaces the previous one.
    fn placed(&self, _args: PlacedArgs<'_>) {}

    fn player_placed(&self, _args: PlayerPlacedArgs<'_>) {}

    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        let reduced_fall_distance =
            args.fall_distance * f64::from(1.0 - args.block.fall_distance_reduction);
        args.entity
            .cause_fall_damage(args.entity, reduced_fall_distance, 1.0);
    }

    /// Vanilla `bounceOn`: after an entity bounced off this block. The bounce itself comes from
    /// the block's `bounce_restitution`.
    fn bounce_on(&self, _args: BounceOnArgs<'_>) {}

    /// Vanilla `PistonStructureResolver.isSticky`: pulls its neighbours along when moved.
    fn is_sticky(&self) -> bool {
        false
    }

    /// This block's side of vanilla `PistonStructureResolver.canStickToEachOther`.
    fn can_stick_to(&self, _other: &Block) -> bool {
        true
    }

    /// Vanilla `PistonMovingBlockEntity.moveCollidedEntities`: launches the entities a piston
    /// pushes it into.
    fn launches_entities_when_moved(&self) -> bool {
        false
    }

    /// Vanilla `PistonMovingBlockEntity.isStickyForEntities`: drags the entities on top along.
    fn is_sticky_for_entities(&self) -> bool {
        false
    }

    /// Called when a player starts digging this block, except in creative.
    fn attack(&self, _args: AttackArgs<'_>) {}

    fn broken(&self, _args: BrokenArgs<'_>) {}

    fn on_neighbor_update(&self, _args: OnNeighborUpdateArgs<'_>) {}

    /// Called if a block state is replaced or it replaces another state
    fn prepare(&self, _args: PrepareArgs<'_>) {}

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        args.state_id
    }

    fn on_scheduled_tick(&self, _args: OnScheduledTickArgs<'_>) {}

    fn should_changed_state_keep_block_entity(&self, _old_block: &Block) -> bool {
        false
    }

    fn on_state_replaced(&self, _args: OnStateReplacedArgs<'_>) {}

    /// Sides where redstone connects to
    fn emits_redstone_power(&self, _args: EmitsRedstonePowerArgs<'_>) -> bool {
        false
    }

    /// Weak redstone power, aka. block that should be powered needs to be directly next to the source block
    fn get_weak_redstone_power(&self, _args: GetRedstonePowerArgs<'_>) -> u8 {
        0
    }

    /// Strong redstone power. this can power a block that then gives power
    fn get_strong_redstone_power(&self, _args: GetRedstonePowerArgs<'_>) -> u8 {
        0
    }

    fn collect_pick_item_components(&self, _state_id: BlockStateId, _stack: &mut ItemStack) {}

    fn get_comparator_output(&self, _args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        None
    }

    fn get_inside_collision_shape(&self, _args: GetInsideCollisionShapeArgs<'_>) -> BoundingBox {
        BoundingBox::full_block()
    }

    fn mirror(&self, block: &Block, state_id: BlockStateId, mirror: Mirror) -> &'static BlockState {
        block.mirror(state_id, mirror)
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        block.rotate(state_id, rotation)
    }

    fn is_pathfindable(&self, state: &BlockState, computation_type: PathComputationType) -> bool {
        match computation_type {
            PathComputationType::Water => pumpkin_data::fluid::Fluid::of_block_state(state.id)
                .has_tag(&tag::Fluid::MINECRAFT_WATER),
            PathComputationType::Land | PathComputationType::Air => !state.is_full_cube(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct BonemealArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub position: &'a BlockPos,
    pub state_id: BlockStateId,
}

pub struct NormalUseArgs<'a> {
    pub server: &'a Server,
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub position: &'a BlockPos,
    pub player: &'a Arc<Player>,
    pub hit: &'a BlockHitResult<'a>,
}

#[derive(Clone, Copy)]
pub struct GetScreenHandlerFactoryArgs<'a> {
    pub server: &'a Server,
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub position: &'a BlockPos,
    pub player: &'a Arc<Player>,
}

pub struct UseWithItemArgs<'a> {
    pub server: &'a Server,
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub position: &'a BlockPos,
    pub player: &'a Arc<Player>,
    pub hit: &'a BlockHitResult<'a>,
    pub item_stack: &'a mut ItemStack,
    pub equipment_slot: &'a EquipmentSlot,
}

pub struct BlockHitResult<'a> {
    pub face: &'a BlockDirection,
    pub cursor_pos: &'a Vector3<f32>,
}

impl BlockHitResult<'_> {
    /// Vanilla `SelectableSlotContainer.getHitSlot`.
    #[must_use]
    pub fn get_hit_slot(
        &self,
        block_facing: pumpkin_data::block_properties::HorizontalFacing,
        rows: usize,
        columns: usize,
    ) -> Option<usize> {
        use pumpkin_data::block_properties::HorizontalFacing;

        let hit_direction = self.face.to_horizontal_facing()?;
        if block_facing != hit_direction {
            return None;
        }
        let (rel_x, rel_y) = match hit_direction {
            HorizontalFacing::North => (1.0 - self.cursor_pos.x, self.cursor_pos.y),
            HorizontalFacing::South => (self.cursor_pos.x, self.cursor_pos.y),
            HorizontalFacing::West => (self.cursor_pos.z, self.cursor_pos.y),
            HorizontalFacing::East => (1.0 - self.cursor_pos.z, self.cursor_pos.y),
        };
        let row = Self::selectable_slot_section(1.0 - rel_y, rows);
        let column = Self::selectable_slot_section(rel_x, columns);
        Some(column + row * columns)
    }

    fn selectable_slot_section(relative_coordinate: f32, max_sections: usize) -> usize {
        let targeted_pixel = relative_coordinate * 16.0;
        let section_size = 16.0 / (max_sections as f32);
        ((targeted_pixel / section_size).floor() as isize).clamp(0, max_sections as isize - 1)
            as usize
    }
}

pub struct OnEntityCollisionArgs<'a> {
    pub server: &'a Server,
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state: &'a BlockState,
    pub position: &'a BlockPos,
    pub entity: &'a dyn EntityBase,
}

pub struct OnProjectileHitArgs<'a> {
    pub server: &'a Server,
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state: &'a BlockState,
    pub position: &'a BlockPos,
    pub projectile: &'a dyn EntityBase,
    pub hit_pos: &'a Vector3<f64>,
}

pub struct OnEntityStepArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state: &'a BlockState,
    pub position: &'a BlockPos,
    pub entity: &'a dyn EntityBase,
}

pub enum ExplosionRemoval {
    /// Let the explosion remove the block after computing its drops.
    Default,
    /// The original block is gone. Keep its drops and any replacement.
    Removed,
    /// The original block changed before removal. Discard its drops.
    Skip,
}

pub struct ExplodeArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub position: &'a BlockPos,
    pub explosion: &'a crate::world::Explosion<'a>,
}

pub struct OnSyncedBlockEventArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub position: &'a BlockPos,
    pub r#type: u8,
    pub data: u8,
}

/// Protocol-agnostic placement context for `can_place_at`, `can_update_at`, and `on_place`.
#[derive(Clone, Copy, Debug)]
pub struct BlockPlaceContext {
    pub clicked_pos: BlockPos,
    pub clicked_face: BlockDirection,
    pub cursor_pos: Vector3<f32>,
}

pub struct OnPlaceArgs<'a> {
    pub server: &'a Server,
    pub world: &'a World,
    pub block: &'a Block,
    pub position: &'a BlockPos,
    pub direction: BlockDirection,
    pub player: &'a Player,
    pub replacing: BlockIsReplacing,
    pub place_context: &'a BlockPlaceContext,
}

impl OnPlaceArgs<'_> {
    fn replaces_water_source(&self) -> bool {
        if matches!(self.replacing, BlockIsReplacing::Other) {
            let (fluid, state) = pumpkin_data::fluid::Fluid::fluid_state_of(
                self.world.get_block_state_id(self.position),
            );
            return *fluid == pumpkin_data::fluid::Fluid::WATER && state.is_source;
        }
        self.replacing.water_source()
    }
}

pub struct RandomTickArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state_id: BlockStateId,
    pub position: &'a BlockPos,
}

pub struct CanPlaceAtArgs<'a> {
    pub server: Option<&'a Server>,
    pub world: Option<&'a World>,
    pub block_accessor: &'a dyn BlockAccessor,
    pub block: &'a Block,
    pub state: &'a BlockState,
    pub position: &'a BlockPos,
    pub direction: Option<BlockDirection>,
    pub player: Option<&'a Player>,
    pub place_context: Option<&'a BlockPlaceContext>,
}

pub struct CanUpdateAtArgs<'a> {
    pub world: &'a World,
    pub block: &'a Block,
    pub state_id: BlockStateId,
    pub position: &'a BlockPos,
    pub direction: BlockDirection,
    pub player: &'a Player,
    pub place_context: &'a BlockPlaceContext,
}

pub struct PlacedArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state_id: BlockStateId,
    pub old_state_id: BlockStateId,
    pub position: &'a BlockPos,
    pub notify: bool,
}

pub struct PlayerPlacedArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state_id: BlockStateId,
    pub position: &'a BlockPos,
    pub direction: BlockDirection,
    pub player: &'a Player,
}

pub struct OnLandedUponArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub fall_distance: f64,
    pub entity: &'a dyn EntityBase,
}

pub struct BounceOnArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state: &'a BlockState,
    pub position: &'a BlockPos,
    pub entity: &'a dyn EntityBase,
    pub fall_distance: f64,
}

pub struct AttackArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state: &'a BlockState,
    pub position: &'a BlockPos,
    pub player: &'a Arc<Player>,
}

pub struct BrokenArgs<'a> {
    pub block: &'a Block,
    pub player: &'a Arc<Player>,
    pub position: &'a BlockPos,
    pub server: &'a Server,
    pub world: &'a Arc<World>,
    pub state: &'a BlockState,
}

pub struct OnNeighborUpdateArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub position: &'a BlockPos,
    pub source_block: &'a Block,
    pub notify: bool,
}

pub struct PrepareArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state_id: BlockStateId,
    pub position: &'a BlockPos,
    pub flags: BlockFlags,
}

pub struct GetStateForNeighborUpdateArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state_id: BlockStateId,
    pub position: &'a BlockPos,
    pub direction: BlockDirection,
    pub neighbor_position: &'a BlockPos,
    pub neighbor_state_id: BlockStateId,
}

pub struct OnScheduledTickArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub state_id: BlockStateId,
    pub position: &'a BlockPos,
}

pub struct OnStateReplacedArgs<'a> {
    pub world: &'a Arc<World>,
    pub block: &'a Block,
    pub old_state_id: BlockStateId,
    pub position: &'a BlockPos,
    pub moved: bool,
    /// The flags of the change that removed the block.
    pub flags: BlockFlags,
}

pub struct EmitsRedstonePowerArgs<'a> {
    pub block: &'a Block,
    pub state: &'a BlockState,
    pub direction: BlockDirection,
}

pub struct GetRedstonePowerArgs<'a> {
    pub world: &'a World,
    pub block: &'a Block,
    pub state: &'a BlockState,
    pub position: &'a BlockPos,
    pub direction: BlockDirection,
}

pub struct GetComparatorOutputArgs<'a> {
    pub world: &'a World,
    pub block: &'a Block,
    pub state: &'a BlockState,
    pub position: &'a BlockPos,
    /// Face of this block that the reading comparator sits against.
    pub direction: BlockDirection,
}

pub struct GetInsideCollisionShapeArgs<'a> {
    pub world: &'a World,
    pub block: &'a Block,
    pub state: &'a BlockState,
    pub position: &'a BlockPos,
}

/// A queued block event. Vanilla `BlockEventData`: it only runs if `block` is still at `pos`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockEvent {
    pub pos: BlockPos,
    pub block: BlockId,
    pub r#type: u8,
    pub data: u8,
}

/// Rolls the block's loot table and fires `BlockDropItemEvent`, without spawning anything.
pub fn collect_loot(
    world: &Arc<World>,
    block: &Block,
    pos: &BlockPos,
    params: &LootContextParameters,
) -> Vec<ItemStack> {
    finish_loot(
        world,
        block,
        pos,
        params.tool.as_ref(),
        roll_loot(world, block, params),
        None,
    )
}

/// Evaluate predicates against the live block without firing drop callbacks.
pub(crate) fn roll_loot(
    world: &Arc<World>,
    block: &Block,
    params: &LootContextParameters,
) -> Vec<ItemStack> {
    let Some(loot_table) = block.loot_table.and_then(|key| world.get_loot_table(key)) else {
        return Vec::new();
    };
    // TODO: vanilla rolls from the loot table's `random_sequence`, which is seeded per world.
    let seed: i64 = rand::random();
    let params = LootContextParameters {
        world: Some(world),
        tool: Some(
            params
                .tool
                .clone()
                .unwrap_or_else(|| ItemStack::EMPTY.clone()),
        ),
        ..params.clone()
    };
    crate::world::loot::generate_loot_from_handle(&loot_table, seed, &params)
}

pub(crate) fn finish_loot(
    world: &Arc<World>,
    block: &Block,
    pos: &BlockPos,
    tool: Option<&ItemStack>,
    items: Vec<ItemStack>,
    player: Option<&Arc<Player>>,
) -> Vec<ItemStack> {
    if items.is_empty() {
        return items;
    }
    // A drop listener can replace the block entity at this position.
    let block_entity = world.get_block_entity(pos);
    finish_loot_with_entity(
        world,
        block,
        pos,
        tool,
        items,
        block_entity.as_deref(),
        player,
    )
}

pub(crate) fn finish_loot_with_entity(
    world: &Arc<World>,
    block: &Block,
    pos: &BlockPos,
    tool: Option<&ItemStack>,
    items: Vec<ItemStack>,
    block_entity: Option<&dyn entities::BlockEntity>,
    player: Option<&Arc<Player>>,
) -> Vec<ItemStack> {
    let Some(block_entity) = block_entity else {
        return fire_block_drop_event(world, pos, player, items);
    };
    fire_with_block_data(
        world,
        pos,
        player,
        items,
        |stack| block_entity.is_loot_item(block, stack),
        |stack| block_entity.collect_loot_components(stack, tool),
    )
}

/// Fires the drop event for a creative player's hive, whose stack already holds the bees.
pub(crate) fn finish_creative_hive_drop(
    world: &Arc<World>,
    pos: &BlockPos,
    player: Option<&Arc<Player>>,
    mut stack: ItemStack,
) -> Vec<ItemStack> {
    let Some(bees) = stack
        .get_data_component::<BeesImpl>()
        .filter(|hive| !hive.bees.is_empty())
        .cloned()
    else {
        return fire_block_drop_event(world, pos, player, vec![stack]);
    };
    stack.patch.retain(|(id, _)| *id != DataComponent::Bees);
    let hive = stack.item;
    fire_with_block_data(
        world,
        pos,
        player,
        vec![stack],
        |stack| stack.item == hive,
        |stack| stack.set_data_component(bees.clone()),
    )
}

fn next_drop_lineage() -> NonZero<u16> {
    static NEXT: AtomicU16 = AtomicU16::new(1);
    loop {
        if let Some(id) = NonZero::new(NEXT.fetch_add(1, Ordering::Relaxed)) {
            return id;
        }
    }
}

/// Fires the drop event with the block's stored data already on the drops.
///
/// Listeners can change or remove that data. What they leave alone is read again after the
/// event, so it includes inventory changes made while they ran, and it stays on at most as
/// many items as the loot table rolled.
fn fire_with_block_data(
    world: &Arc<World>,
    pos: &BlockPos,
    player: Option<&Arc<Player>>,
    rolled: Vec<ItemStack>,
    takes_data: impl Fn(&ItemStack) -> bool,
    add_data: impl Fn(&mut ItemStack),
) -> Vec<ItemStack> {
    let Some(plain) = rolled.iter().find(|stack| takes_data(stack)).cloned() else {
        return fire_block_drop_event(world, pos, player, rolled);
    };
    let budget: u32 = rolled
        .iter()
        .filter(|stack| takes_data(stack))
        .map(|stack| u32::from(stack.item_count))
        .sum();
    let lineage = next_drop_lineage();
    let mut shown = rolled;
    shown
        .iter_mut()
        .filter(|stack| takes_data(stack))
        .for_each(|stack| {
            add_data(stack);
            stack.set_lineage(Some(lineage));
        });
    let mut items = fire_block_drop_event(world, pos, player, shown.clone());

    let mut live = plain.clone();
    add_data(&mut live);
    let data = BlockData::new(plain, &shown, live, &takes_data);
    data.settle(&mut items, budget, &shown, lineage, takes_data);
    for stack in &mut items {
        if stack.lineage() == Some(lineage) {
            stack.set_lineage(None);
        }
    }
    items
}

/// The block entity's data on one drop: without it, as listeners got it, and as it is now.
struct BlockData {
    plain: ItemStack,
    shown: ItemStack,
    live: ItemStack,
    ids: Vec<DataComponent>,
}

#[derive(Clone, Copy)]
struct DropOrigin {
    is_new: bool,
    derived: bool,
    exact: bool,
    held_count: usize,
    fresh: bool,
}

impl BlockData {
    fn new(
        plain: ItemStack,
        shown: &[ItemStack],
        live: ItemStack,
        takes_data: &impl Fn(&ItemStack) -> bool,
    ) -> Self {
        let shown = shown
            .iter()
            .find(|stack| takes_data(stack))
            .unwrap_or(&plain)
            .clone();
        let mut ids: Vec<DataComponent> = Vec::new();
        for (id, _) in shown.patch.iter().chain(&live.patch).chain(&plain.patch) {
            if !ids.contains(id)
                && (!same_entry(&plain, &shown, *id) || !same_entry(&plain, &live, *id))
            {
                ids.push(*id);
            }
        }
        Self {
            plain,
            shown,
            live,
            ids,
        }
    }

    /// Whether `stack` carries the value listeners were given for `id`.
    fn holds(&self, stack: &ItemStack, id: DataComponent) -> bool {
        patch_entry(&self.shown, id).is_some_and(Option::is_some)
            && same_entry(stack, &self.shown, id)
    }

    fn held_count(&self, stack: &ItemStack) -> usize {
        self.ids.iter().filter(|&&id| self.holds(stack, id)).count()
    }

    /// Updates the data listeners left alone, on at most `budget` items per component.
    fn settle(
        &self,
        items: &mut Vec<ItemStack>,
        budget: u32,
        given: &[ItemStack],
        lineage: NonZero<u16>,
        takes_data: impl Fn(&ItemStack) -> bool,
    ) {
        if self.ids.is_empty() {
            return;
        }
        let is_new = |stack: &ItemStack| !given.iter().any(|drop| drop.uid == stack.uid);
        let is_derived = |stack: &ItemStack| !stack.is_empty() && stack.lineage() == Some(lineage);
        // A listener that swapped out every drop for freshly constructed stacks did not choose
        // to remove their data, so those still inherit missing components. Stacks derived from
        // a given drop (including new-uid copies) keep any removals.
        let replaced = !items.iter().any(is_derived);
        let mut origins: Vec<DropOrigin> = items
            .iter()
            .map(|stack| {
                let stack_is_new = is_new(stack);
                let derived = is_derived(stack);
                DropOrigin {
                    is_new: stack_is_new,
                    derived,
                    exact: given
                        .iter()
                        .any(|drop| drop.are_items_and_components_equal(stack)),
                    held_count: self.held_count(stack),
                    fresh: replaced && !derived,
                }
            })
            .collect();

        for &id in &self.ids {
            self.settle_component(items, &mut origins, budget, id, &takes_data);
        }
    }

    fn settle_component(
        &self,
        items: &mut Vec<ItemStack>,
        origins: &mut Vec<DropOrigin>,
        budget: u32,
        id: DataComponent,
        takes_data: &impl Fn(&ItemStack) -> bool,
    ) {
        let untouched = |stack: &ItemStack, fresh: bool| {
            same_entry(stack, &self.shown, id) || (fresh && patch_entry(stack, id).is_none())
        };

        // Stacks that carry this component come first, preferring unedited originals.
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by_key(|&index| {
            let stack = &items[index];
            let origin = origins[index];
            (
                !self.holds(stack, id),
                !origin.exact,
                !origin.derived,
                origin.is_new,
                Reverse(origin.held_count),
            )
        });

        let mut remaining = budget;
        let mut uncopied = Vec::new();
        let mut uncopied_origins = Vec::new();
        for index in order {
            let stack = &mut items[index];
            let origin = origins[index];
            let held = self.holds(stack, id);
            if !(held || takes_data(stack) && untouched(stack, origin.fresh)) {
                continue;
            }
            let count =
                u8::try_from(remaining).map_or(stack.item_count, |rest| rest.min(stack.item_count));
            if count == 0 {
                self.strip_component(stack, id);
                continue;
            }
            remaining -= u32::from(count);
            if count < stack.item_count {
                let mut rest = stack.copy_with_count(stack.item_count - count);
                self.strip_component(&mut rest, id);
                uncopied.push(rest);
                uncopied_origins.push(DropOrigin {
                    is_new: true,
                    derived: origin.derived,
                    exact: false,
                    held_count: origin.held_count.saturating_sub(usize::from(held)),
                    fresh: origin.fresh,
                });
                stack.item_count = count;
            }
            if untouched(stack, origin.fresh) {
                set_entry(stack, &self.live, id);
            }
        }
        items.extend(uncopied);
        origins.extend(uncopied_origins);
    }

    /// Takes the value listeners were given for `id` back off a stack over the budget.
    fn strip_component(&self, stack: &mut ItemStack, id: DataComponent) {
        if self.holds(stack, id) {
            set_entry(stack, &self.plain, id);
        }
    }
}

fn patch_entry(
    stack: &ItemStack,
    id: DataComponent,
) -> Option<&Option<Box<dyn DataComponentImpl>>> {
    stack
        .patch
        .iter()
        .find(|(other, _)| *other == id)
        .map(|(_, value)| value)
}

fn same_entry(left: &ItemStack, right: &ItemStack, id: DataComponent) -> bool {
    match (patch_entry(left, id), patch_entry(right, id)) {
        (None, None) | (Some(None), Some(None)) => true,
        (Some(Some(left)), Some(Some(right))) => left.equal(right.as_ref()),
        _ => false,
    }
}

fn set_entry(stack: &mut ItemStack, from: &ItemStack, id: DataComponent) {
    stack.patch.retain(|(other, _)| *other != id);
    if let Some(value) = patch_entry(from, id) {
        stack.patch.push((id, value.clone()));
    }
}

pub(crate) fn fire_block_drop_event(
    world: &Arc<World>,
    pos: &BlockPos,
    player: Option<&Arc<Player>>,
    items: Vec<ItemStack>,
) -> Vec<ItemStack> {
    let Some(server) = world.server.upgrade().filter(|_| !items.is_empty()) else {
        return items;
    };
    let event = crate::plugin::block::block_drop_item::BlockDropItemEvent::new(
        *pos,
        world.clone(),
        player.cloned(),
        items,
    );
    let event = server.plugin_manager.fire_blocking(&server, event);
    if event.cancelled {
        Vec::new()
    } else {
        event.items
    }
}

pub fn drop_loot(
    world: &Arc<World>,
    block: &Block,
    pos: &BlockPos,
    experience: bool,
    params: &LootContextParameters,
) {
    let items = roll_loot(world, block, params);
    drop_rolled_loot(world, block, pos, experience, params, items, None);
}

pub(crate) fn drop_rolled_loot(
    world: &Arc<World>,
    block: &Block,
    pos: &BlockPos,
    experience: bool,
    params: &LootContextParameters,
    items: Vec<ItemStack>,
    player: Option<&Arc<Player>>,
) {
    for stack in finish_loot(world, block, pos, params.tool.as_ref(), items, player) {
        world.drop_stack(pos, stack);
    }

    if experience && block == &Block::SPAWNER {
        blocks::spawner::SpawnerBlock::spawn_after_break(world, pos);
        return;
    }

    if experience && let Some(experience) = &block.experience {
        let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(get_seed()));
        let base = experience.experience.get(&mut random);
        let amount = params.tool.as_ref().map_or(base, |tool| {
            crate::enchantment::helper::EnchantmentHelper::modify_block_experience(tool, base)
        });
        pop_experience(world, pos, pos.to_f64(), amount);
    }
}

fn pop_experience(world: &Arc<World>, pos: &BlockPos, origin: Vector3<f64>, amount: i32) {
    if amount <= 0 {
        return;
    }
    let mut event =
        crate::plugin::block::block_exp::BlockExpEvent::new(*pos, world.clone(), amount);
    if let Some(server) = world.server.upgrade() {
        event = server.plugin_manager.fire_blocking(&server, event);
    }
    if event.exp > 0 {
        ExperienceOrbEntity::spawn(world, origin, event.exp as u32);
    }
}

pub fn calc_block_breaking(player: &Player, state: &BlockState, block: &'static Block) -> f32 {
    let hardness = block.hardness;
    #[expect(clippy::float_cmp)]
    if hardness == -1.0 {
        // unbreakable
        return 0.0;
    }
    let i = if player.can_harvest(state, block) {
        30.0
    } else {
        100.0
    };

    player.get_mining_speed(block) / hardness / i
}

#[derive(PartialEq, Eq, Debug)]
pub enum BlockIsReplacing {
    Itself(BlockStateId),
    Water(u8),
    Other,
    None,
}

impl BlockIsReplacing {
    #[must_use]
    /// Returns true if the block was a water source block.
    pub const fn water_source(&self) -> bool {
        match self {
            // Level 0 means the water is a source block
            Self::Water(level) => *level == 0,
            _ => false,
        }
    }
}

/// Vanilla `Block.isExceptionForConnection`.
#[must_use]
pub fn is_exception_for_connection(block: &Block) -> bool {
    block.has_built_in_tag(&tag::Block::MINECRAFT_LEAVES)
        || block == &Block::BARRIER
        || block == &Block::CARVED_PUMPKIN
        || block == &Block::JACK_O_LANTERN
        || block == &Block::MELON
        || block == &Block::PUMPKIN
        || block.has_tag(&tag::Block::MINECRAFT_SHULKER_BOXES)
}

/// Vanilla `Block.canSupportCenter`.
#[must_use]
pub fn can_support_center(
    block_accessor: &dyn BlockAccessor,
    pos: &BlockPos,
    direction: BlockDirection,
) -> bool {
    let (block, state) = block_accessor.get_block_and_state(pos);
    if direction == BlockDirection::Down
        && block.has_tag(&tag::Block::MINECRAFT_UNSTABLE_BOTTOM_CENTER)
    {
        return false;
    }
    state.is_center_solid(direction)
}

/// Vanilla `AbstractContainerMenu.getRedstoneSignalFromBlockEntity`: read a block
/// entity's own inventory as a comparator would.
#[must_use]
pub fn container_comparator_output(args: &GetComparatorOutputArgs<'_>) -> Option<u8> {
    let inventory = args
        .world
        .get_block_entity(args.position)?
        .get_inventory()?;
    Some(calculate_comparator_output(inventory.as_ref()))
}

pub fn calculate_comparator_output(inventory: &dyn pumpkin_inventory::Inventory) -> u8 {
    let size = inventory.size();
    if size == 0 {
        return 0;
    }
    let mut fill_sum = 0.0;
    for i in 0..size {
        let stack = inventory.get_stack(i);
        if !stack.is_empty() {
            let max_stack = stack
                .get_max_stack_size()
                .min(inventory.get_max_count_per_stack());
            fill_sum += f32::from(stack.item_count) / f32::from(max_stack);
        }
    }
    // Mth.lerpDiscrete floors before adding the non-empty bonus.
    let percentage = fill_sum / size as f32;
    ((percentage * 14.0).floor() as u8).saturating_add(u8::from(percentage > 0.0))
}

pub fn push_entities_up(
    world: &World,
    old_state: &BlockState,
    new_state: &BlockState,
    pos: &BlockPos,
) {
    // Shapes.join(old, new, ONLY_SECOND). Block shapes are boxes, so an old box under a new
    // box's whole footprint only raises that box's floor.
    let origin = pos.0.to_f64();
    let added: Vec<BoundingBox> = new_state
        .get_block_collision_shapes()
        .filter_map(|mut shape| {
            for old in old_state.get_block_collision_shapes() {
                if old.min.x <= shape.min.x
                    && old.max.x >= shape.max.x
                    && old.min.z <= shape.min.z
                    && old.max.z >= shape.max.z
                    && old.min.y <= shape.min.y
                    && old.max.y > shape.min.y
                {
                    shape.min.y = old.max.y;
                }
            }
            (shape.max.y > shape.min.y).then(|| shape.shift(origin))
        })
        .collect();
    let Some(bounds) = added.iter().copied().reduce(|a, b| {
        BoundingBox::new(
            Vector3::new(
                a.min.x.min(b.min.x),
                a.min.y.min(b.min.y),
                a.min.z.min(b.min.z),
            ),
            Vector3::new(
                a.max.x.max(b.max.x),
                a.max.y.max(b.max.y),
                a.max.z.max(b.max.z),
            ),
        )
    }) else {
        return;
    };

    let entities = world.get_entities_at_box(&bounds).into_iter().chain(
        world
            .get_players_at_box(&bounds)
            .into_iter()
            .map(|player| player as Arc<dyn EntityBase>),
    );
    for entity in entities {
        let raised = entity
            .get_entity()
            .bounding_box
            .load()
            .shift(Vector3::new(0.0, 1.0, 0.0));
        let offset = added
            .iter()
            .filter(|shape| {
                shape.min.x < raised.max.x
                    && shape.max.x > raised.min.x
                    && shape.min.z < raised.max.z
                    && shape.max.z > raised.min.z
                    && shape.max.y <= raised.min.y
            })
            .map(|shape| shape.max.y - raised.min.y)
            .fold(-1.0f64, f64::max);
        let target = entity.get_entity().pos.load() + Vector3::new(0.0, 1.0 + offset, 0.0);
        let entity_world = entity.get_entity().world.load_full();
        entity.teleport(target, None, None, entity_world);
    }
}
