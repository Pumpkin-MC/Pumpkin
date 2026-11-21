use std::f32::consts::FRAC_1_SQRT_2;
use std::sync::{Arc, atomic::Ordering::Relaxed};

use pumpkin_core::entity::{
    Entity, EntityBase,
    decoration::{armor_stand::ArmorStandFlags, display::ItemDisplayEntity},
    interaction::InteractionEntity,
    living::LivingEntity,
    player::Player,
};
use pumpkin_core::server::Server;
use pumpkin_core::world::World;
use pumpkin_data::{
    Block, BlockStateId, entity::EntityType, item::Item, item_stack::ItemStack,
    tracked_data::armor_stand::CLIENT_FLAGS,
};
use pumpkin_hybrid_compat::worldgen::filament::{Decoration, DecorationDisplay};
use pumpkin_util::{
    GameMode,
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
};

pub(super) struct Visuals {
    pub state: BlockStateId,
    pub display: Arc<ItemDisplayEntity>,
    pub hitbox: Option<Arc<InteractionEntity>>,
}

impl Visuals {
    pub fn remove(self, world: &World) {
        world.remove_entity(self.display.as_ref());
        if let Some(hitbox) = self.hitbox {
            world.remove_entity(hitbox.as_ref());
        }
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
        let footprint = definition
            .footprint
            .as_ref()
            .and_then(|shape| super::filament_footprint::Part::new(shape, position, state));
        let [display_width, display_height] = footprint.as_ref().map_or_else(
            || definition.size.unwrap_or([1.0, 1.0]),
            super::filament_footprint::Part::visual_dimensions,
        );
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
        let (mode, scale_factor) = match definition.display {
            DecorationDisplay::Fixed => (8, 0.5),
            DecorationDisplay::OnShelf => (9, 1.0),
        };
        display.set_item_display_mode(mode);
        display.set_item(ItemStack::new(1, item));
        let [x, y, z] = definition.scale;
        display.display.set_scale(Vector3::new(
            x * scale_factor,
            y * scale_factor,
            z * scale_factor,
        ));
        display.display.set_display_width(display_width * 3.0);
        display.display.set_display_height(display_height * 3.0);
        if definition.glow {
            display.display.set_brightness((15 << 20) | (15 << 4));
        }
        if definition.display == DecorationDisplay::Fixed {
            if wall {
                display
                    .display
                    .set_translation(Vector3::new(0.0, 0.0, -0.5));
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
            }
        }
        world.spawn_entity_non_save(display.clone());
        if footprint.is_some() {
            return Self {
                state,
                display,
                hitbox: None,
            };
        }
        let hitbox_offset = if wall {
            let offset = f64::from(width - 1.0) * 0.5;
            Vector3::new(
                direction.x * offset,
                -f64::from(height) * 0.5,
                direction.z * offset,
            )
        } else {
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
        let hitbox = if !definition.seats.is_empty() {
            let allow_adventure_mode = definition.allow_adventure_mode;
            let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
            let seats: Vec<_> = definition
                .seats
                .iter()
                .map(|seat| {
                    let [x, y, z] = seat.offset.map(f64::from);
                    let anchor =
                        center + Vector3::new(-x * cos - z * sin, y - 0.3, z * cos - x * sin);
                    (anchor, (yaw + 180.0 - seat.direction).rem_euclid(360.0))
                })
                .collect();
            let hitbox_position = center + hitbox_offset;
            InteractionEntity::with_interaction_handler(
                entity,
                Some(Box::new(move |player, hit| {
                    let location =
                        hit.map_or_else(|| player.position(), |hit| hitbox_position + hit);
                    use_seat(
                        player,
                        position,
                        state,
                        &seats,
                        location,
                        allow_adventure_mode,
                    )
                })),
            )
        } else if definition.container.is_some() {
            let allow_adventure_mode = definition.allow_adventure_mode;
            InteractionEntity::with_interaction_handler(
                entity,
                Some(Box::new(move |player, _| {
                    super::filament_containers::use_at(
                        player,
                        position,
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
        world.spawn_entity_non_save(hitbox.clone());
        Self {
            state,
            display,
            hitbox: Some(hitbox),
        }
    }
}

fn use_seat(
    player: &Arc<Player>,
    position: BlockPos,
    state: BlockStateId,
    seats: &[(Vector3<f64>, f32)],
    location: Vector3<f64>,
    allow_adventure_mode: bool,
) -> bool {
    let rider = player.get_entity();
    let world = player.world();
    if rider.has_vehicle()
        || rider.is_sneaking()
        || (player.gamemode.load() == GameMode::Adventure && !allow_adventure_mode)
        || !player.can_interact_with_block_at(&position, 1.0)
        || world.is_in_spawn_protection(player, &position)
        || world.get_block_state_id_if_loaded(&position) != Some(state)
    {
        return false;
    }
    let Some(&(anchor, yaw)) = seats
        .iter()
        .filter(|(anchor, _)| {
            let range = Vector3::new(0.1, 0.1, 0.1);
            !world
                .get_entities_at_box(&BoundingBox::new(*anchor - range, *anchor + range))
                .iter()
                .any(|entity| entity.cast_any().is::<Seat>())
        })
        .min_by(|(a, _), (b, _)| {
            a.squared_distance_to_vec(&location)
                .total_cmp(&b.squared_distance_to_vec(&location))
        })
    else {
        return true;
    };

    let entity = Entity::new(world.clone(), anchor, &EntityType::ARMOR_STAND);
    entity.save_to_chunk.store(false, Relaxed);
    entity.no_physics.store(true, Relaxed);
    entity.set_invisible(true);
    entity.set_silent(true);
    entity.set_invulnerable(true);
    entity.set_has_no_gravity(true);
    entity.set_rotation(yaw, 0.0);
    entity.set_synced_data(
        CLIENT_FLAGS,
        (ArmorStandFlags::Small as u8) | (ArmorStandFlags::Marker as u8),
    );
    let seat = Arc::new(Seat {
        entity,
        position,
        state,
    });
    world.spawn_entity_non_save(seat.clone());
    seat.entity.add_passenger(seat.clone(), player.clone());
    true
}

struct Seat {
    entity: Entity,
    position: BlockPos,
    state: BlockStateId,
}

impl EntityBase for Seat {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn can_hit(&self) -> bool {
        false
    }

    fn is_pushable(&self) -> bool {
        false
    }

    fn passenger_attachment_point(
        &self,
        _passenger: &dyn EntityBase,
        _index: usize,
    ) -> Option<Vector3<f64>> {
        Some(Vector3::new(0.0, 0.0, 0.0))
    }

    fn tick(&self, _caller: &dyn EntityBase, _server: &Server) {
        let world = self.entity.world.load();
        if !self.is_vehicle()
            || world.get_block_state_id_if_loaded(&self.position) != Some(self.state)
        {
            world.remove_entity(self);
        }
    }
}
