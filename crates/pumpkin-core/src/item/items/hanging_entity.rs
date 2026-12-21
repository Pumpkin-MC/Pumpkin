use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::block::registry::BlockActionResult;
use crate::entity::Entity;
use crate::entity::decoration::item_frame::ItemFrameEntity;
use crate::entity::decoration::painting::PaintingEntity;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::server::Server;
use crate::world::World;
use pumpkin_data::data_component_impl::PaintingVariantImpl;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

pub struct HangingEntityItem;

fn create_painting(
    world: &Arc<World>,
    item: &ItemStack,
    player: &Player,
    location: BlockPos,
    face: BlockDirection,
) -> Option<Arc<PaintingEntity>> {
    if let Some(comp) = item.get_data_component::<PaintingVariantImpl>() {
        PaintingEntity::dimensions_for(world, &comp.value)?;
    }
    let (variant, chosen) = PaintingEntity::choose_variant(world, location, face)?;
    let entity = Entity::new(
        world.clone(),
        PaintingEntity::calculate_center_pos(location, face, chosen.0, chosen.1),
        &EntityType::PAINTING,
    );
    entity
        .data
        .store(i32::from(face.to_index()), Ordering::Relaxed);
    let painting = Arc::new(PaintingEntity::new_with_variant(entity, variant, chosen));
    crate::item::items::spawn_egg::apply_entity_variant(item, painting.as_ref(), Some(player));
    let (width, height) = painting.dimensions();
    let facing = painting.facing();
    if (width, height) != chosen || facing != face {
        let support = location
            .offset(face.to_offset())
            .offset(facing.opposite().to_offset());
        if !PaintingEntity::painting_fits(world, support, facing, width, height) {
            return None;
        }
        painting
            .entity
            .set_pos(PaintingEntity::calculate_center_pos(
                support, facing, width, height,
            ));
    }
    Some(painting)
}

impl ItemMetadata for HangingEntityItem {
    fn ids() -> Box<[u16]> {
        [
            Item::PAINTING.id,
            Item::ITEM_FRAME.id,
            Item::GLOW_ITEM_FRAME.id,
        ]
        .into()
    }
}

impl ItemBehaviour for HangingEntityItem {
    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        _block: &Block,
        _server: &Server,
    ) -> BlockActionResult {
        let world = player.world();
        let target_pos = location.offset(face.to_offset());
        let pos = Vector3::new(
            f64::from(target_pos.0.x) + 0.5,
            f64::from(target_pos.0.y) + 0.5,
            f64::from(target_pos.0.z) + 0.5,
        );

        if item.item.id == Item::PAINTING.id {
            if face == BlockDirection::Up || face == BlockDirection::Down {
                return BlockActionResult::Fail;
            }
            let Some(painting) = create_painting(&world, item, player, location, face) else {
                return BlockActionResult::Consume;
            };
            let spawn_pos = painting.entity.pos.load();
            world.play_sound(
                Sound::EntityPaintingPlace,
                SoundCategory::Blocks,
                &spawn_pos,
            );
            world.emit_game_event(GameEvent::EntityPlace.name(), spawn_pos);
            world.spawn_entity(painting);
        } else {
            if !world.is_in_build_limit(target_pos) {
                return BlockActionResult::Fail;
            }
            let (support_block, support_state) = world.get_block_and_state(&location);
            let is_diode = face.is_horizontal()
                && (support_block == &Block::REPEATER || support_block == &Block::COMPARATOR);
            if !support_state.is_side_solid(face) && !support_state.is_solid() && !is_diode {
                return BlockActionResult::Consume;
            }

            let entity_type = if item.item.id == Item::GLOW_ITEM_FRAME.id {
                &EntityType::GLOW_ITEM_FRAME
            } else {
                &EntityType::ITEM_FRAME
            };

            let frame_pos = pos.sub(
                &face
                    .to_offset()
                    .to_f64()
                    .multiply(0.46875, 0.46875, 0.46875),
            );
            let offset = face.to_offset().to_f64();
            let half_size = Vector3::new(
                if offset.x == 0.0 { 0.375 } else { 0.031_25 },
                if offset.y == 0.0 { 0.375 } else { 0.031_25 },
                if offset.z == 0.0 { 0.375 } else { 0.031_25 },
            );
            let pop_box = BoundingBox::new(frame_pos.sub(&half_size), frame_pos.add(&half_size));
            if !world
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .no_border_collision(frame_pos.x, frame_pos.z, &pop_box)
            {
                return BlockActionResult::Consume;
            }
            let entity = Entity::new(world.clone(), frame_pos, entity_type);
            let frame = ItemFrameEntity::new(entity);
            crate::item::items::spawn_egg::apply_entity_variant(item, &frame, Some(player));
            frame.set_facing(face);
            let sound = frame.get_place_sound();
            let frame_arc = Arc::new(frame);
            world.play_sound(sound, SoundCategory::Blocks, &frame_pos);
            world.emit_game_event(GameEvent::EntityPlace.name(), frame_pos);
            world.spawn_entity(frame_arc);
        }
        item.decrement_unless_creative(player.gamemode.load(), 1);
        BlockActionResult::Success
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
