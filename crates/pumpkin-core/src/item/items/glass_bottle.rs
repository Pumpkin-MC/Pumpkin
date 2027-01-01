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
use pumpkin_data::fluid::Fluid;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Potion;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::{Block, BlockDirection, BlockStateId};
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

/// Vanilla `BottleItem.use`: `level.getFluidState(pos).is(FluidTags.WATER)`.
const fn is_water_fluid(state_id: BlockStateId) -> bool {
    Fluid::of_block_state(state_id).matches_type(&Fluid::WATER)
}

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
            let state_id = world.get_block_state_id(&hit_pos);
            if is_water_fluid(state_id) {
                // `playGlassBottleFillSound`: at the player, whose client already played it.
                world.play_sound_expect(
                    player,
                    Sound::ItemBottleFill,
                    SoundCategory::Neutral,
                    &player.position(),
                );
                world.game_event(
                    Some(player),
                    GameEvent::FluidPickup,
                    hit_pos.to_centered_f64(),
                );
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
        // Bedrock's ClickBlock path calls use_on_block directly; Java sends UseItem after useOn returns PASS.
        if player.client.bedrock().is_none() {
            return BlockActionResult::Pass;
        }
        let world = player.world();
        let state_id = world.get_block_state_id(&location);

        if !is_water_fluid(state_id) {
            return BlockActionResult::Pass;
        }

        world.play_sound(
            Sound::ItemBottleFill,
            SoundCategory::Neutral,
            &location.to_f64(),
        );
        world.game_event(
            Some(player),
            GameEvent::FluidPickup,
            location.to_centered_f64(),
        );
        player.increment_stat(StatisticCategory::Used, i32::from(Item::GLASS_BOTTLE.id), 1);
        create_filled_result(item, player, water_bottle(), true);
        BlockActionResult::Success
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::is_water_fluid;
    use pumpkin_data::Block;
    use pumpkin_data::block_properties::BubbleColumnLikeProperties;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clicking_seagrass_fills_only_one_bottle() -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{EntityBase, ai::test_support};
        use pumpkin_data::{
            BlockDirection, dimension::Dimension, item::Item, item_stack::ItemStack,
        };
        use pumpkin_protocol::{
            VarInt,
            java::server::play::{SUseItem, SUseItemOn},
        };
        use pumpkin_util::{
            Hand,
            math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
        };
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let pos = BlockPos::new(4, 65, 6);
        world.set_block_state(
            &pos,
            Block::SEAGRASS.default_state.id,
            BlockFlags::NOTIFY_LISTENERS,
        );
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Bottler")?;
        player.set_client_loaded(true);
        player.get_entity().set_pos(Vector3::new(4.5, 64.0, 4.5));
        player
            .inventory
            .set_held_item(ItemStack::new(3, &Item::GLASS_BOTTLE));
        let client = player.client.java().ok_or("expected Java client")?;
        let hand = VarInt(i32::from(Hand::Right.packet_id()));
        let on_block = SUseItemOn {
            hand,
            position: pos,
            face: VarInt(i32::from(BlockDirection::North.to_index())),
            cursor_pos: Vector3::new(0.5, 0.62, 0.125),
            inside_block: false,
            is_against_world_border: false,
            sequence: VarInt(1),
        };
        client.handle_use_item_on(&player, &on_block, &server)?;
        assert_eq!(player.inventory.held_item().item_count, 3);

        let use_item = SUseItem {
            hand,
            sequence: VarInt(2),
            yaw: 0.0,
            pitch: 0.0,
        };
        client.handle_use_item(&player, &use_item, &server);
        assert_eq!(player.inventory.held_item().item_count, 2);
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn bottle_accepts_water_fluid_states() {
        let bubble = BubbleColumnLikeProperties { drag: true }.to_state_id(&Block::BUBBLE_COLUMN);
        assert!(is_water_fluid(Block::WATER.default_state.id));
        assert!(is_water_fluid(Block::SEAGRASS.default_state.id));
        assert!(is_water_fluid(Block::KELP.default_state.id));
        assert!(is_water_fluid(bubble));
        assert!(!is_water_fluid(Block::LAVA.default_state.id));
        assert!(!is_water_fluid(Block::STONE.default_state.id));
    }
}
