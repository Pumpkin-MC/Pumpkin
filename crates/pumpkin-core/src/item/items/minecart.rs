use std::sync::Arc;

use crate::block::blocks::redstone::rails::rails_tag_shape;
use crate::block::registry::BlockActionResult;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::entity::vehicle::minecart::{AbstractMinecart, MinecartType, RAIL_HEIGHT, is_minecart};
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::server::Server;
use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::block_state::BlockStateId;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::world::{World, game_event::GameEventContext};
use pumpkin_data::{data_component_impl::CanPlaceOnImpl, statistic::StatisticCategory};
use pumpkin_util::{GameMode, Hand};

use super::vehicle_placement::{
    block_use_cooldown, commit_item_use, commit_placement_item, finish_consumed_inventory,
    publish_placement_cooldown, use_remainder,
};

pub struct MinecartItem;

impl MinecartItem {
    fn new_at_rail(
        stack: &ItemStack,
        player: &Player,
        world: &Arc<World>,
        location: BlockPos,
        state_id: BlockStateId,
    ) -> Option<Arc<AbstractMinecart>> {
        const SLOPE_HEIGHT: f64 = 0.5;
        let shape = rails_tag_shape(Block::from_state_id(state_id), state_id)?;
        let kind = MinecartType::from_item(stack.get_item())?;
        let offset = if shape.is_ascending() {
            SLOPE_HEIGHT
        } else {
            0.0
        };
        let corner = location.0.to_f64();
        Some(Arc::new(AbstractMinecart::create(
            world.clone(),
            Vector3::new(
                corner.x + 0.5,
                corner.y + RAIL_HEIGHT + offset,
                corner.z + 0.5,
            ),
            kind,
            stack,
            Some(player),
        )))
    }

    fn placement_clear(world: &World, cart: &AbstractMinecart) -> bool {
        !cart.uses_experimental_movement()
            || world
                .get_entities_of_type_at_box(&cart.get_entity().bounding_box.load(), is_minecart)
                .is_empty()
    }

    fn placement_mode(
        player: &Player,
        stack: &ItemStack,
        world: &Arc<World>,
        location: BlockPos,
        rail_state: BlockStateId,
    ) -> Option<GameMode> {
        let mode = player.gamemode.load();
        (mode != GameMode::Spectator
            && !stack.is_empty()
            && Arc::ptr_eq(world, &player.world())
            && rails_tag_shape(Block::from_state_id(rail_state), rail_state).is_some()
            && world.get_block_state_id(&location) == rail_state
            && (player.may_build()
                || stack
                    .get_data_component::<CanPlaceOnImpl>()
                    .is_some_and(|permission| {
                        permission.matches_block_state_without_entity(rail_state)
                    })))
        .then_some(mode)
    }

    pub(crate) fn place_from_slot(
        stack: &ItemStack,
        player: &Player,
        hand: Hand,
        slot: usize,
        world: &Arc<World>,
        location: BlockPos,
    ) -> BlockActionResult {
        let (group, duration) = block_use_cooldown(stack);
        let rail_state = world.get_block_state_id(&location);
        if player.is_on_cooldown(group)
            || Self::placement_mode(player, stack, world, location, rail_state).is_none()
        {
            return BlockActionResult::Fail;
        }
        let Some(cart) = Self::new_at_rail(stack, player, world, location, rail_state) else {
            return BlockActionResult::Fail;
        };
        if !Self::placement_clear(world, &cart) {
            return BlockActionResult::Fail;
        }
        let spawned: Arc<dyn EntityBase> = cart.clone();
        let Ok((consumed, mode, cooldown)) = world.spawn_placed_vehicle(&spawned, || {
            if player
                .inventory()
                .equipment_slot_index(&crate::entity::hand_equipment_slot(hand))
                != Some(slot)
                || !crate::net::vehicle_block_use_is_eligible(player, world, &location)
                || !Self::placement_clear(world, &cart)
            {
                return None;
            }
            let mode = Self::placement_mode(player, stack, world, location, rail_state)?;
            let (consumed, cooldown) =
                commit_placement_item(player, slot, stack, mode, group, duration)?;
            Some((consumed, mode, cooldown))
        }) else {
            return BlockActionResult::Fail;
        };

        Self::emit_placement(player, world, location);
        player.increment_stat(StatisticCategory::Used, i32::from(stack.get_item().id), 1);
        finish_consumed_inventory(player, slot, stack, &consumed, mode);
        if let Some(cooldown) = cooldown {
            publish_placement_cooldown(player, group, cooldown);
        }
        BlockActionResult::Success
    }

    fn emit_placement(player: &Player, world: &World, location: BlockPos) {
        world.emit_game_event_with_context(
            GameEvent::EntityPlace.name(),
            location.to_centered_f64(),
            &GameEventContext {
                source_entity: Some(player),
            },
        );
    }
}

impl ItemMetadata for MinecartItem {
    fn ids() -> Box<[u16]> {
        MinecartType::ALL
            .into_iter()
            .filter_map(MinecartType::item)
            .map(|item| item.id)
            .collect()
    }
}

impl ItemBehaviour for MinecartItem {
    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        _face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        _block: &Block,
        _server: &Server,
    ) -> BlockActionResult {
        let stack_before_use = item.clone();
        let (group, duration) = block_use_cooldown(&stack_before_use);
        if player.is_on_cooldown(group) {
            return BlockActionResult::Pass;
        }
        let world = player.world();
        let rail_state = world.get_block_state_id(&location);
        if Self::placement_mode(player, item, &world, location, rail_state).is_none() {
            return BlockActionResult::Fail;
        }
        let Some(cart) = Self::new_at_rail(item, player, &world, location, rail_state) else {
            return BlockActionResult::Fail;
        };
        if !Self::placement_clear(&world, &cart) {
            return BlockActionResult::Fail;
        }
        let spawned: Arc<dyn EntityBase> = cart.clone();
        let Ok((mode, cooldown)) = world.spawn_placed_vehicle(&spawned, || {
            if !Self::placement_clear(&world, &cart) {
                return None;
            }
            let mode = Self::placement_mode(player, item, &world, location, rail_state)?;
            commit_item_use(player, group, duration, || {
                item.decrement_unless_creative(mode, 1);
                Some(mode)
            })
        }) else {
            return BlockActionResult::Fail;
        };
        Self::emit_placement(player, &world, location);
        player.increment_stat(
            StatisticCategory::Used,
            i32::from(stack_before_use.get_item().id),
            1,
        );
        let used_stack = std::mem::replace(item, ItemStack::EMPTY.clone());
        let (remaining, extra) = use_remainder(&stack_before_use, used_stack, mode);
        *item = remaining;
        if let Some(extra) = extra {
            player.inventory().offer(extra, false, player);
        }
        if let Some(cooldown) = cooldown {
            publish_placement_cooldown(player, group, cooldown);
        }
        BlockActionResult::Success
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
