use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::sound::SoundCategory;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::{RngExt, rng};

use crate::block::registry::BlockActionResult;
use crate::entity::player::Player;
use crate::item::items::ignite::ignition::Ignition;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::plugin::api::events::world::portal_create::{PortalCreateEvent, PortalType};
use crate::server::Server;

pub struct FireChargeItem;

impl ItemMetadata for FireChargeItem {
    fn ids() -> Box<[u16]> {
        [Item::FIRE_CHARGE.id].into()
    }
}

impl ItemBehaviour for FireChargeItem {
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

        let fire_pos = location.offset(face.to_offset());
        let ignited = Ignition::ignite_by_player(
            &world,
            player,
            location,
            fire_pos,
            block,
            fire_pos,
            |pos| {
                let pitch = (rng().random::<f32>() - rng().random::<f32>()).mul_add(0.2, 1.0);
                world.play_sound_fine(
                    Sound::ItemFirechargeUse,
                    SoundCategory::Blocks,
                    &pos.to_centered_f64(),
                    1.0,
                    pitch,
                );
            },
        );

        if ignited.is_some() {
            if player.gamemode.load() != pumpkin_util::GameMode::Creative {
                item.decrement(1);
            }
            BlockActionResult::Success
        } else {
            BlockActionResult::Fail
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
