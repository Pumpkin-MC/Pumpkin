use crate::block::registry::BlockActionResult;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::server::Server;
use pumpkin_data::BlockDirection;
use pumpkin_data::block_transformer::DropStrategy;
use pumpkin_data::data_component_impl::BlockTransformerImpl;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::SoundCategory;
use pumpkin_data::{Block, tag};
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

pub struct HoeItem;

impl ItemMetadata for HoeItem {
    fn ids() -> Box<[u16]> {
        tag::Item::MINECRAFT_HOES.1.into()
    }
}

impl ItemBehaviour for HoeItem {
    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        block: &Block,
        _server: &Server,
    ) -> BlockActionResult {
        let Some(transformer) = item
            .get_data_component::<BlockTransformerImpl>()
            .and_then(BlockTransformerImpl::get_transformer)
        else {
            return BlockActionResult::Pass;
        };

        let world = player.world();
        let get_block = |dx: i8, dy: i8, dz: i8| {
            let check_pos = BlockPos(location.0 + Vector3::new(dx as i32, dy as i32, dz as i32));
            world.get_block(&check_pos)
        };

        if let Some(result) =
            transformer.transform(block, world.get_block_state_id(&location), face, &get_block)
        {
            if let Some(sound) = result.entry.sound {
                world.play_block_sound_expect(player, sound, SoundCategory::Blocks, location);
            }
            if let Some(particle) = result.entry.particle {
                world.sync_world_event_from(Some(player), particle, location, 0);
            }

            world.set_block_state(&location, result.new_state_id, BlockFlags::NOTIFY_ALL);
            world.emit_game_event(GameEvent::BlockChange.name(), location.to_f64());

            if let Some(loot_key) = result.entry.loot
                && let Some(loot_table) = world.get_loot_table(loot_key)
            {
                let seed = rand::random::<i64>();
                let drops = loot_table.generate_loot_with_context(
                    seed,
                    &crate::world::loot::LootContextParameters {
                        world: Some(&world),
                        ..Default::default()
                    },
                );
                for drop_stack in drops {
                    if result.entry.drop_strategy == Some(DropStrategy::ClickedFace) {
                        world.drop_stack_from_face(&location, face, drop_stack);
                    } else {
                        world.drop_stack(&location, drop_stack);
                    }
                }
            }

            if player.gamemode.load() != GameMode::Creative {
                let _ = item.damage_item(i32::from(result.entry.item_damage_per_use));
            }
            return BlockActionResult::Success;
        }
        BlockActionResult::Pass
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
