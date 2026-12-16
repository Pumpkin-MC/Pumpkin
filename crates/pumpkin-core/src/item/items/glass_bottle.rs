use std::any::Any;

use crate::block::registry::BlockActionResult;
use crate::entity::EntityBase;
use crate::entity::area_effect_cloud::AreaEffectCloudEntity;
use crate::entity::boss::ender_dragon::EnderDragonEntity;
use crate::entity::player::Player;
use crate::item::items::bucket::create_filled_result;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::server::Server;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::PotionContentsImpl;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Potion;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::{Block, BlockDirection, BlockId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

/// A potion holding water; the contents component is what names it and makes it
/// brewable.
#[must_use]
pub fn water_bottle() -> ItemStack {
    ItemStack::new_with_component(
        1,
        &Item::POTION,
        vec![(
            DataComponent::PotionContents,
            Some(Box::new(PotionContentsImpl {
                potion_id: Some(i32::from(Potion::WATER.id)),
                custom_color: None,
                custom_effects: Vec::new(),
                custom_name: None,
            }) as Box<_>),
        )],
    )
}

pub struct GlassBottleItem;

impl ItemMetadata for GlassBottleItem {
    fn ids() -> Box<[u16]> {
        Box::new([Item::GLASS_BOTTLE.id])
    }
}

impl GlassBottleItem {
    fn turn_bottle_into_item(
        player: &Player,
        hand: pumpkin_util::Hand,
        mut held: ItemStack,
        stack_to_give: ItemStack,
    ) {
        player.increment_stat(StatisticCategory::Used, i32::from(Item::GLASS_BOTTLE.id), 1);
        create_filled_result(&mut held, player, stack_to_give, true);
        player.inventory().set_stack_in_hand(hand, held);
    }
}

impl ItemBehaviour for GlassBottleItem {
    fn normal_use(&self, item: &Item, player: &Player) {
        let (yaw, pitch) = player.rotation();
        self.normal_use_with_hand(item, player, yaw, pitch, pumpkin_util::Hand::Right);
    }

    fn normal_use_with_hand(
        &self,
        _item: &Item,
        player: &Player,
        yaw: f32,
        pitch: f32,
        hand: pumpkin_util::Hand,
    ) {
        let held = match hand {
            pumpkin_util::Hand::Right => player.inventory().held_item(),
            pumpkin_util::Hand::Left => player.inventory().off_hand_item(),
        };
        if held.is_empty() || held.item.id != Item::GLASS_BOTTLE.id {
            return;
        }

        let world = player.world();
        let search_box = player
            .get_entity()
            .bounding_box
            .load()
            .expand(2.0, 2.0, 2.0);
        for candidate in world.get_entities_at_box(&search_box) {
            if let Some(cloud) = candidate.cast_any().downcast_ref::<AreaEffectCloudEntity>()
                && cloud.entity.is_alive()
                && cloud
                    .owner
                    .get(&world)
                    .is_some_and(|owner| owner.cast_any().is::<EnderDragonEntity>())
            {
                cloud.shrink_for_bottle();
                world.play_sound(
                    Sound::ItemBottleFillDragonbreath,
                    SoundCategory::Neutral,
                    &player.position(),
                );
                player
                    .get_entity()
                    .emit_own_game_event(player, GameEvent::FluidPickup);
                player.trigger_interacted_with_entity(&cloud.entity, &held);
                Self::turn_bottle_into_item(
                    player,
                    hand,
                    held,
                    ItemStack::new(1, &Item::DRAGON_BREATH),
                );
                return;
            }
        }

        let (start_pos, end_pos) = self.get_start_and_end_pos_with_rotation(player, yaw, pitch);
        let hit = world.clip(&pumpkin_world::clip::ClipContext::new(
            start_pos,
            end_pos,
            pumpkin_world::clip::ClipBlock::Outline,
            pumpkin_world::clip::ClipFluid::SourceOnly,
        ));

        if !hit.is_miss {
            let hit_pos = hit.block_pos;
            let (block, state_id) = world.get_block_and_state_id(&hit_pos);
            if block.id == Block::WATER.id || block.is_waterlogged(state_id) {
                world.play_sound(
                    Sound::ItemBottleFill,
                    SoundCategory::Neutral,
                    &hit_pos.to_f64(),
                );
                world.emit_game_event(GameEvent::FluidPickup.name(), hit_pos.to_f64());
                Self::turn_bottle_into_item(player, hand, held, water_bottle());
            }
        }
    }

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
        let world = player.world();
        let (block, state_id) = world.get_block_and_state_id(&location);

        if block.id != BlockId::WATER && !block.is_waterlogged(state_id) {
            return BlockActionResult::Pass;
        }

        world.play_sound(
            Sound::ItemBottleFill,
            SoundCategory::Neutral,
            &location.to_f64(),
        );
        world.emit_game_event(GameEvent::FluidPickup.name(), location.to_f64());
        player.increment_stat(StatisticCategory::Used, i32::from(Item::GLASS_BOTTLE.id), 1);
        create_filled_result(item, player, water_bottle(), true);
        BlockActionResult::Success
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
