use std::{
    any::Any,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    block::{
        BlockBehaviour, GetComparatorOutputArgs, NormalUseArgs, OnScheduledTickArgs,
        PathComputationType, PlacedArgs, UseWithItemArgs, placement::PlacementSource,
        registry::BlockActionResult,
    },
    entity::{Entity, EntityBase, item::ItemEntity},
    world::{World, game_event::GameEventContext},
};
use pumpkin_data::{
    Block, BlockDirection, BlockState, BlockStateId,
    block_properties::ComposterLikeProperties,
    data_component_impl::{CompostableImpl, EquipmentSlot},
    entity::EntityType,
    game_event::GameEvent,
    item::Item,
    item_stack::ItemStack,
    sound::{Sound, SoundCategory},
    statistic::StatisticCategory,
    world::WorldEvent,
};
use pumpkin_inventory::{Clearable, Inventory, screen_handler::InventoryPlayer};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::{tick::TickPriority, world::BlockFlags};
use rand::RngExt;

#[pumpkin_block("minecraft:composter")]
pub struct ComposterBlock;

impl BlockBehaviour for ComposterBlock {
    fn placed(&self, args: PlacedArgs<'_>) {
        if ComposterLikeProperties::from_state_id(args.state_id).level == 7 {
            args.world
                .schedule_block_tick(args.block, *args.position, 20, TickPriority::Normal);
        }
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        let props = ComposterLikeProperties::from_state_id(state_id);
        if props.level == 8 {
            let source = PlacementSource::capture(args.player, pumpkin_util::Hand::Right);
            return Self::extract_for_player(state_id, args.world, args.position, || {
                source.is_current(args.player)
            })
            .unwrap_or(BlockActionResult::Fail);
        }

        BlockActionResult::Pass
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        Self::use_on_composter(args, None).unwrap_or(BlockActionResult::Fail)
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        let props = ComposterLikeProperties::from_state_id(state_id);
        let level = props.level;
        if level == 7
            && Self::set_level_with_source(
                None,
                args.world,
                args.position,
                state_id,
                level + 1,
                || true,
            )
            .is_some()
        {
            args.world.play_sound_fine(
                Sound::BlockComposterReady,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
                1.0,
                1.0,
            );
        }
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        let props = ComposterLikeProperties::from_state_id(args.state.id);
        Some(props.level)
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}

impl ComposterBlock {
    pub(crate) fn use_on_composter(
        args: UseWithItemArgs<'_>,
        source: Option<(&PlacementSource, BlockStateId)>,
    ) -> Option<BlockActionResult> {
        let state_id = args.world.get_block_state_id_if_loaded(args.position)?;
        if state_id.to_block() != args.block
            || source.is_some_and(|(_, expected)| expected != state_id)
        {
            return None;
        }
        let level = ComposterLikeProperties::from_state_id(state_id).level;

        // The default main-hand action must propagate a rejected spawn without item fallback.
        if level == 8
            && let Some((hand, _)) = source
            && args.equipment_slot == &EquipmentSlot::MAIN_HAND
        {
            return Self::extract_for_player(state_id, args.world, args.position, || {
                hand.is_current(args.player)
            });
        }
        let item_stack = args.item_stack;
        if item_stack.get_data_component::<CompostableImpl>().is_some() && level < 8 {
            if level < 7 {
                let creative = args.player.has_infinite_materials();
                let epoch = args.world.block_update_epoch();
                let new_state_id = Self::try_insert_item(
                    None,
                    state_id,
                    args.world,
                    item_stack,
                    args.position,
                    |stack| {
                        if let Some((source, _)) = source {
                            return source.matches_stack(stack) && source.commit(args.player);
                        }
                        if !creative {
                            stack.decrement(1);
                        }
                        true
                    },
                )?;
                args.world.sync_world_event(
                    WorldEvent::ComposterFill,
                    *args.position,
                    i32::from(new_state_id != state_id),
                );
                if source.is_some() {
                    args.player.increment_stat(
                        StatisticCategory::Used,
                        i32::from(item_stack.item.id),
                        1,
                    );
                    args.world.refresh_pending_block_update(
                        *args.position,
                        Some(new_state_id),
                        epoch,
                    );
                }
            }
            return Some(BlockActionResult::Success);
        }

        Some(BlockActionResult::PassToDefaultBlockAction)
    }

    pub fn insert_item(
        source: Option<&dyn EntityBase>,
        state_id: BlockStateId,
        world: &Arc<World>,
        stack: &mut ItemStack,
        pos: &BlockPos,
    ) -> BlockStateId {
        Self::try_insert_item(source, state_id, world, stack, pos, |stack| {
            stack.decrement(1);
            true
        })
        .unwrap_or(state_id)
    }

    fn try_insert_item(
        source: Option<&dyn EntityBase>,
        state_id: BlockStateId,
        world: &Arc<World>,
        stack: &mut ItemStack,
        pos: &BlockPos,
        debit: impl FnOnce(&mut ItemStack) -> bool,
    ) -> Option<BlockStateId> {
        let level = ComposterLikeProperties::from_state_id(state_id).level;
        let chance = stack.get_data_component::<CompostableImpl>()?.chance;
        if level >= 7 || stack.is_empty() {
            return None;
        }
        let increased = level == 0 || rand::rng().random_bool(f64::from(chance));
        // A failed roll still spends one item, provided the same composter is present.
        Self::set_level_with_source(
            source,
            world,
            pos,
            state_id,
            level + u8::from(increased),
            || debit(stack),
        )
    }

    fn set_level_with_source(
        source: Option<&dyn EntityBase>,
        world: &Arc<World>,
        location: &BlockPos,
        state_id: BlockStateId,
        level: u8,
        commit: impl FnOnce() -> bool,
    ) -> Option<BlockStateId> {
        let block = state_id.to_block();
        if block != &Block::COMPOSTER {
            return None;
        }
        let mut props = ComposterLikeProperties::from_state_id(state_id);
        props.level = level;
        let new_state_id = props.to_state_id(block);
        world.set_block_state_if(location, new_state_id, BlockFlags::NOTIFY_ALL, |current| {
            current == state_id && commit()
        })?;
        if state_id == new_state_id {
            return Some(state_id);
        }
        world.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            location.to_centered_f64(),
            &GameEventContext::new(source, None),
        );
        if level == 7 {
            world.schedule_block_tick(block, *location, 20, TickPriority::Normal);
        }
        Some(new_state_id)
    }

    fn extract_for_player(
        state_id: BlockStateId,
        world: &Arc<World>,
        position: &BlockPos,
        current: impl FnOnce() -> bool,
    ) -> Option<BlockActionResult> {
        let epoch = world.block_update_epoch();
        let result = Self::extract_produce_if(None, state_id, world, position, current);
        world.refresh_pending_block_update(*position, Some(result), epoch);
        (result != state_id).then_some(BlockActionResult::Success)
    }

    pub fn extract_produce(
        source: Option<&dyn EntityBase>,
        state_id: BlockStateId,
        world: &Arc<World>,
        location: &BlockPos,
    ) -> BlockStateId {
        Self::extract_produce_if(source, state_id, world, location, || true)
    }

    fn extract_produce_if(
        source: Option<&dyn EntityBase>,
        state_id: BlockStateId,
        world: &Arc<World>,
        location: &BlockPos,
        current: impl FnOnce() -> bool,
    ) -> BlockStateId {
        if state_id.to_block() != &Block::COMPOSTER
            || ComposterLikeProperties::from_state_id(state_id).level != 8
        {
            return state_id;
        }
        let item_position = {
            let mut rng = rand::rng();
            location.to_centered_f64().add_raw(
                rng.random_range(-0.35..=0.35),
                rng.random_range(-0.35..=0.35) + 0.51,
                rng.random_range(-0.35..=0.35),
            )
        };

        let item_entity = ItemEntity::new(
            Entity::new(world.clone(), item_position, &EntityType::ITEM),
            ItemStack::new(1, &Item::BONE_MEAL),
        );

        if !world.spawn_entity_with(Arc::new(item_entity), || {
            Self::set_level_with_source(source, world, location, state_id, 0, current).is_some()
        }) {
            return state_id;
        }
        world.play_sound_fine(
            Sound::BlockComposterEmpty,
            SoundCategory::Blocks,
            &location.to_centered_f64(),
            1.0,
            1.0,
        );
        Block::COMPOSTER.default_state.id
    }

    pub fn update_level_composter(
        &self,
        world: &Arc<World>,
        location: &BlockPos,
        state_id: BlockStateId,
        block: &Block,
        level: u8,
    ) {
        if state_id.to_block() == block {
            let _ = Self::set_level_with_source(None, world, location, state_id, level, || true);
        }
    }

    #[must_use]
    pub fn get_container(
        state_id: BlockStateId,
        world: &Arc<World>,
        pos: &BlockPos,
    ) -> Arc<dyn Inventory> {
        let level = ComposterLikeProperties::from_state_id(state_id).level;
        if level == 8 {
            Arc::new(ComposterOutputContainer {
                state_id,
                world: world.clone(),
                pos: *pos,
                stack: Mutex::new(ItemStack::new(1, &Item::BONE_MEAL)),
                changed: AtomicBool::new(false),
            })
        } else if level < 7 {
            Arc::new(ComposterInputContainer {
                state_id,
                world: world.clone(),
                pos: *pos,
                stack: Mutex::new(ItemStack::EMPTY.clone()),
                changed: AtomicBool::new(false),
            })
        } else {
            Arc::new(ComposterEmptyContainer)
        }
    }
}

struct ComposterEmptyContainer;

impl Clearable for ComposterEmptyContainer {
    fn clear(&self) {}
}

impl Inventory for ComposterEmptyContainer {
    fn size(&self) -> usize {
        0
    }

    fn is_empty(&self) -> bool {
        true
    }

    fn get_stack(&self, _slot: usize) -> ItemStack {
        ItemStack::EMPTY.clone()
    }

    fn remove_stack(&self, _slot: usize) -> ItemStack {
        ItemStack::EMPTY.clone()
    }

    fn remove_stack_specific(&self, _slot: usize, _amount: u8) -> ItemStack {
        ItemStack::EMPTY.clone()
    }

    fn set_stack(&self, _slot: usize, _stack: ItemStack) {}

    fn is_sided(&self) -> bool {
        true
    }

    fn get_slots_for_face(&self, _direction: BlockDirection) -> &'static [usize] {
        &[]
    }

    fn can_place_item_through_face(
        &self,
        _slot: usize,
        _stack: &ItemStack,
        _direction: Option<BlockDirection>,
    ) -> bool {
        false
    }

    fn can_take_item_through_face(
        &self,
        _slot: usize,
        _stack: &ItemStack,
        _direction: BlockDirection,
    ) -> bool {
        false
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub(crate) struct ComposterInputContainer {
    state_id: BlockStateId,
    world: Arc<World>,
    pos: BlockPos,
    stack: Mutex<ItemStack>,
    changed: AtomicBool,
}

impl ComposterInputContainer {
    // Merging into the temporary slot first would empty the caller's remainder
    // even if the composter changed during InventoryMoveItemEvent.
    pub(crate) fn offer(&self, stack: &mut ItemStack) {
        self.insert(stack, |staged, offered| {
            if !staged.is_empty() {
                return false;
            }
            offered.decrement(1);
            true
        });
    }

    fn insert(
        &self,
        stack: &mut ItemStack,
        debit: impl FnOnce(&mut ItemStack, &mut ItemStack) -> bool,
    ) {
        let result = ComposterBlock::try_insert_item(
            None,
            self.state_id,
            &self.world,
            stack,
            &self.pos,
            |offered| {
                let mut staged = self
                    .stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if self.changed.load(Ordering::Relaxed) || !debit(&mut staged, offered) {
                    return false;
                }
                self.changed.store(true, Ordering::Relaxed);
                true
            },
        );
        if let Some(state) = result {
            self.world.sync_world_event(
                WorldEvent::ComposterFill,
                self.pos,
                i32::from(state != self.state_id),
            );
        }
    }
}

impl Clearable for ComposterInputContainer {
    fn clear(&self) {
        *self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ItemStack::EMPTY.clone();
    }
}

impl Inventory for ComposterInputContainer {
    fn size(&self) -> usize {
        1
    }

    fn is_empty(&self) -> bool {
        self.stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        if slot == 0 {
            self.stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        if slot != 0 {
            return ItemStack::EMPTY.clone();
        }
        let mut guard = self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut *guard, ItemStack::EMPTY.clone())
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        if slot != 0 || amount == 0 {
            return ItemStack::EMPTY.clone();
        }
        let mut guard = self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_empty() {
            ItemStack::EMPTY.clone()
        } else {
            guard.split(amount)
        }
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        if slot == 0 {
            *self
                .stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        }
    }

    fn get_max_count_per_stack(&self) -> u8 {
        1
    }

    fn is_sided(&self) -> bool {
        true
    }

    fn get_slots_for_face(&self, direction: BlockDirection) -> &'static [usize] {
        if direction == BlockDirection::Up {
            &[0]
        } else {
            &[]
        }
    }

    fn can_place_item_through_face(
        &self,
        _slot: usize,
        stack: &ItemStack,
        direction: Option<BlockDirection>,
    ) -> bool {
        !self.changed.load(Ordering::Relaxed)
            && direction == Some(BlockDirection::Up)
            && stack.get_data_component::<CompostableImpl>().is_some()
    }

    fn can_take_item_through_face(
        &self,
        _slot: usize,
        _stack: &ItemStack,
        _direction: BlockDirection,
    ) -> bool {
        false
    }

    fn mark_dirty(&self) {
        let mut contents = self.get_stack(0);
        if !contents.is_empty() {
            self.insert(&mut contents, |staged, expected| {
                if staged.uid != expected.uid || !staged.are_equal(expected) {
                    return false;
                }
                staged.decrement(1);
                true
            });
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct ComposterOutputContainer {
    state_id: BlockStateId,
    world: Arc<World>,
    pos: BlockPos,
    stack: Mutex<ItemStack>,
    changed: AtomicBool,
}

impl Clearable for ComposterOutputContainer {
    fn clear(&self) {
        *self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ItemStack::EMPTY.clone();
    }
}

impl Inventory for ComposterOutputContainer {
    fn size(&self) -> usize {
        1
    }

    fn is_empty(&self) -> bool {
        self.stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        if slot == 0 {
            self.stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.remove_stack_specific(slot, u8::MAX)
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        let mut removed = ItemStack::EMPTY.clone();
        if amount != 0
            && self.update_stack(slot, &mut |stack| {
                if stack.is_empty() {
                    return false;
                }
                removed = stack.split(amount);
                true
            })
        {
            removed
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn set_stack(&self, slot: usize, mut stack: ItemStack) {
        self.update_stack(slot, &mut |current| {
            std::mem::swap(current, &mut stack);
            true
        });
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        if slot != 0 {
            return false;
        }
        let mut next = {
            let mut current = self
                .stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.changed.load(Ordering::Relaxed) {
                // A failed offer restores only the temporary slot, never the world block.
                let mut restored = ItemStack::EMPTY.clone();
                if !current.is_empty() || !update(&mut restored) {
                    return false;
                }
                *current = restored;
                return true;
            }
            current.clone()
        };
        // Run the inventory callback outside the chunk lock. Only publish its result
        // if this one-shot output is still available and the composter resets.
        if next.is_empty() || !update(&mut next) {
            return false;
        }
        ComposterBlock::set_level_with_source(
            None,
            &self.world,
            &self.pos,
            self.state_id,
            0,
            || {
                let mut current = self
                    .stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if current.is_empty() || self.changed.swap(true, Ordering::Relaxed) {
                    return false;
                }
                *current = next;
                true
            },
        )
        .is_some()
    }

    fn get_max_count_per_stack(&self) -> u8 {
        1
    }

    fn is_sided(&self) -> bool {
        true
    }

    fn get_slots_for_face(&self, direction: BlockDirection) -> &'static [usize] {
        if direction == BlockDirection::Down {
            &[0]
        } else {
            &[]
        }
    }

    fn can_place_item_through_face(
        &self,
        _slot: usize,
        _stack: &ItemStack,
        _direction: Option<BlockDirection>,
    ) -> bool {
        false
    }

    fn can_take_item_through_face(
        &self,
        _slot: usize,
        stack: &ItemStack,
        direction: BlockDirection,
    ) -> bool {
        !self.changed.load(Ordering::Relaxed)
            && direction == BlockDirection::Down
            && stack.item.id == Item::BONE_MEAL.id
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
