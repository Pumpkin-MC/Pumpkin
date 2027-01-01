use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::block::entities::brushable_block::BrushableBlockBlockEntity;
use crate::block::registry::BlockActionResult;
use crate::entity::player::Player;
use crate::entity::projectile::{ProjectileHit, get_hit_result_on_view_vector};
use crate::entity::{EntityBase, hand_equipment_slot};
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::plugin::api::events::block::block_brush::BlockBrushEvent;
use crate::server::Server;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockId};
use pumpkin_util::Hand;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

pub struct BrushItem;

impl ItemMetadata for BrushItem {
    fn ids() -> Box<[u16]> {
        Box::new([Item::BRUSH.id])
    }
}

impl BrushItem {
    pub const USE_DURATION: i32 = 200;
    const ANIMATION_CYCLE_TICKS: i32 = 10;

    fn calculate_hit_result(&self, player: &Player) -> Option<(BlockPos, BlockDirection)> {
        let (from, to) = self.get_start_and_end_pos(player);
        match get_hit_result_on_view_vector(player.get_entity(), from, to)? {
            ProjectileHit::Block { pos, face, .. } => Some((pos, face)),
            ProjectileHit::Entity { .. } => None,
        }
    }

    fn stroke(player: &Player, hand: Hand, stack: &ItemStack, pos: BlockPos, face: BlockDirection) {
        let world = player.world();
        if world.is_in_spawn_protection(player, &pos) {
            return;
        }
        let block = world.get_block(&pos);
        let sound = match block.id {
            BlockId::SUSPICIOUS_SAND => Sound::ItemBrushBrushingSand,
            BlockId::SUSPICIOUS_GRAVEL => Sound::ItemBrushBrushingGravel,
            _ => Sound::ItemBrushBrushingGeneric,
        };
        let play_sound = || {
            world.play_sound_expect(player, sound, SoundCategory::Blocks, &pos.to_centered_f64());
        };
        let entity = world.get_block_entity(&pos);
        let Some((entity, brushable)) = entity.as_ref().and_then(|entity| {
            entity
                .as_any()
                .downcast_ref::<BrushableBlockBlockEntity>()
                .map(|brushable| (entity, brushable))
        }) else {
            play_sound();
            return;
        };
        let Some(user) = world.get_player_by_uuid(player.gameprofile.id) else {
            return;
        };
        let event = BlockBrushEvent::new(pos, world.clone(), user, stack.clone());
        if world.fire_block_event(&pos, block, event).is_none()
            || player.is_spectator()
            || !Arc::ptr_eq(&player.world(), &world)
            || !world
                .get_block_entity(&pos)
                .is_some_and(|current| Arc::ptr_eq(entity, &current))
            || !player
                .inventory
                .get_stack_in_hand(hand)
                .are_items_and_components_equal(stack)
        {
            return;
        }
        play_sound();
        if brushable.brush(&world, player, face, stack)
            && player
                .inventory
                .get_stack_in_hand(hand)
                .are_items_and_components_equal(stack)
            && player.damage_item_in_slot(&hand_equipment_slot(hand), 1)
            && player.inventory.get_stack_in_hand(hand).is_empty()
        {
            player.living_entity.clear_active_hand();
        }
    }
}

impl ItemBehaviour for BrushItem {
    fn use_on_block_with_hand(
        &self,
        stack: &mut ItemStack,
        player: &Player,
        _location: BlockPos,
        _face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        block: &Block,
        _server: &Server,
        hand: Hand,
    ) -> BlockActionResult {
        if !player.may_build()
            && !stack
                .get_data_component::<pumpkin_data::data_component_impl::CanPlaceOnImpl>()
                .is_some_and(|predicate| predicate.matches_block(block))
        {
            return BlockActionResult::Pass;
        }
        if player.living_entity.item_use_time.load(Ordering::Relaxed) == 0
            && self.calculate_hit_result(player).is_some()
        {
            player
                .living_entity
                .set_active_hand(hand, stack.clone(), Self::USE_DURATION);
        }
        player.apply_use_cooldown(stack);
        BlockActionResult::Consume
    }

    fn on_use_tick(&self, _stack: &ItemStack, user: &dyn EntityBase, remaining: i32) {
        let Some(player) = user.get_player() else {
            return;
        };
        let living = &player.living_entity;
        let hand = *living
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(hand) = hand else { return };
        let stack = player.inventory.get_stack_in_hand(hand);
        if remaining <= 0
            || player.is_spectator()
            || stack.is_empty()
            || stack.item.id != Item::BRUSH.id
        {
            living.clear_active_hand();
            return;
        }
        let Some((pos, face)) = self.calculate_hit_result(player) else {
            living.clear_active_hand();
            return;
        };
        if remaining == 1 {
            player.apply_use_cooldown(&stack);
            living.clear_active_hand();
            return;
        }
        if (Self::USE_DURATION - remaining + 1) % Self::ANIMATION_CYCLE_TICKS == 5 {
            Self::stroke(player, hand, &stack, pos, face);
        }
    }

    fn get_use_duration(&self) -> i32 {
        Self::USE_DURATION
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
