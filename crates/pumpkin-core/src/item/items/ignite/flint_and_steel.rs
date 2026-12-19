use crate::block::registry::BlockActionResult;
use crate::entity::player::Player;
use crate::item::ItemBehaviour;
use crate::item::ItemMetadata;
use crate::server::Server;
use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::item::items::ignite::ignition::Ignition;

use crate::plugin::api::events::world::portal_create::{PortalCreateEvent, PortalType};

pub struct FlintAndSteelItem;

impl ItemMetadata for FlintAndSteelItem {
    fn ids() -> Box<[u16]> {
        [Item::FLINT_AND_STEEL.id].into()
    }
}

impl ItemBehaviour for FlintAndSteelItem {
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
        let world = player.world();
        let server_ref = world.server.upgrade();
        if let Some(server_ref) = server_ref {
            let player_arc = world.get_player_by_uuid(player.gameprofile.id);
            let mut event = crate::plugin::api::events::block::block_ignite::BlockIgniteEvent::new(
                world.clone(),
                location,
                &pumpkin_data::Block::FIRE,
                player_arc,
            );
            event = server_ref.plugin_manager.fire_blocking(&server_ref, event);
            let mut portal_event = PortalCreateEvent::new(location, PortalType::Nether);
            portal_event = server_ref
                .plugin_manager
                .fire_blocking(&server_ref, portal_event);
            if event.cancelled || portal_event.cancelled {
                return BlockActionResult::Fail;
            }
        }

        let play_sound = |pos: BlockPos| {
            let pitch = rand::RngExt::random::<f32>(&mut rand::rng()).mul_add(0.4, 0.8);
            world.play_sound_raw(
                pumpkin_data::sound::Sound::ItemFlintandsteelUse as u16,
                pumpkin_data::sound::SoundCategory::Players,
                &pos.to_centered_f64(),
                1.0,
                pitch,
            );
        };
        let Some(pos) = Ignition::ignite_by_player(
            &world,
            player,
            location,
            location.offset(face.to_offset()),
            block,
            location,
            |target| {
                if target == location {
                    play_sound(target);
                }
            },
        ) else {
            return BlockActionResult::Fail;
        };
        if pos != location {
            play_sound(pos);
        }
        if player.gamemode.load() != pumpkin_util::GameMode::Creative {
            let _ = item.damage_item(1);
        }
        BlockActionResult::Success
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
