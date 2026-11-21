use std::f32::consts::FRAC_1_SQRT_2;
use std::sync::{Arc, atomic::Ordering::Relaxed};

use pumpkin_core::entity::{
    Entity, EntityBase, decoration::display::ItemDisplayEntity, interaction::InteractionEntity,
};
use pumpkin_core::world::World;
use pumpkin_data::{Block, BlockStateId, entity::EntityType, item::Item, item_stack::ItemStack};
use pumpkin_hybrid_compat::worldgen::filament::Decoration;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

pub(super) struct Visuals {
    pub state: BlockStateId,
    pub display: Arc<ItemDisplayEntity>,
    pub hitbox: Arc<InteractionEntity>,
}

impl Visuals {
    pub fn remove(self, world: &World) {
        world.remove_entity(self.display.as_ref());
        world.remove_entity(self.hitbox.as_ref());
    }

    pub fn spawn(
        world: &Arc<World>,
        position: BlockPos,
        state: BlockStateId,
        definition: &Decoration,
        item: &'static Item,
    ) -> Self {
        let block = Block::from_state_id(state);
        let props = block.properties(state).map(|props| props.to_props());
        let property = |name| {
            props
                .as_deref()?
                .iter()
                .find(|prop| prop.key_str() == name)
                .map(|prop| prop.value_str())
        };
        let (direction, wall) = match property("attachment") {
            Some("down") => (Vector3::new(0.0, -1.0, 0.0), false),
            Some("north") => (Vector3::new(0.0, 0.0, -1.0), true),
            Some("south") => (Vector3::new(0.0, 0.0, 1.0), true),
            Some("west") => (Vector3::new(-1.0, 0.0, 0.0), true),
            Some("east") => (Vector3::new(1.0, 0.0, 0.0), true),
            _ => (Vector3::new(0.0, 1.0, 0.0), false),
        };
        let yaw = match property("facing") {
            Some("south") => 0.0,
            Some("west") => 90.0,
            Some("east") => -90.0,
            _ => 180.0,
        };
        let center = position.to_centered_f64();
        let [display_width, display_height] = definition.size.unwrap_or([1.0, 1.0]);
        let ceiling = direction.y < 0.0;
        let [width, height] = definition
            .size
            .unwrap_or([1.0, if ceiling { 1.0 } else { 0.5 }]);
        let display = ItemDisplayEntity::new(Entity::new(
            world.clone(),
            center,
            &EntityType::ITEM_DISPLAY,
        ));
        display.init_data_tracker();
        display.display.entity.save_to_chunk.store(false, Relaxed);
        display.display.entity.set_has_no_gravity(true);
        display.display.entity.set_invisible(true);
        display.display.entity.set_rotation(yaw, 0.0);
        display.set_item_display_mode(8); // Java ItemDisplayContext.FIXED
        display.set_item(ItemStack::new(1, item));
        let [x, y, z] = definition.scale;
        display
            .display
            .set_scale(Vector3::new(x * 0.5, y * 0.5, z * 0.5));
        display.display.set_display_width(display_width * 3.0);
        display.display.set_display_height(display_height * 3.0);
        if definition.glow {
            display.display.set_brightness((15 << 20) | (15 << 4));
        }
        let hitbox_offset = if wall {
            display
                .display
                .set_translation(Vector3::new(0.0, 0.0, -0.5));
            let offset = f64::from(width - 1.0) * 0.5;
            Vector3::new(
                direction.x * offset,
                -f64::from(height) * 0.5,
                direction.z * offset,
            )
        } else {
            display.display.set_translation(Vector3::new(
                0.0,
                if ceiling { 0.5 } else { -0.5 },
                0.0,
            ));
            let x_rotation = if ceiling {
                FRAC_1_SQRT_2
            } else {
                -FRAC_1_SQRT_2
            };
            display
                .display
                .set_left_rotation([x_rotation, 0.0, 0.0, FRAC_1_SQRT_2]);
            Vector3::new(
                0.0,
                if ceiling {
                    0.5 - f64::from(height)
                } else {
                    -0.5
                },
                0.0,
            )
        };
        let entity = Entity::new(
            world.clone(),
            center + hitbox_offset,
            &EntityType::INTERACTION,
        );
        let hitbox = if definition.container.is_some() {
            let allow_adventure_mode = definition.allow_adventure_mode;
            InteractionEntity::with_interaction_handler(
                entity,
                Some(Box::new(move |player| {
                    super::filament_containers::use_at(
                        player,
                        position,
                        block,
                        allow_adventure_mode,
                    )
                })),
            )
        } else {
            InteractionEntity::new(entity)
        };
        hitbox.init_data_tracker();
        hitbox.entity.save_to_chunk.store(false, Relaxed);
        hitbox.set_width(width);
        hitbox.set_height(height);
        world.spawn_entity_non_save(display.clone());
        world.spawn_entity_non_save(hitbox.clone());
        Self {
            state,
            display,
            hitbox,
        }
    }
}
