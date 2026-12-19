use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam::atomic::AtomicCell;

use crate::entity::player::Player;
use crate::entity::vehicle::minecart::container::{self, MinecartInventory};
use crate::entity::{Entity, EntityBase, living::LivingEntity};
use crate::server::Server;
use crate::world::World;
use crate::world::game_event::GameEventContext;

use pumpkin_data::Block;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag;
use pumpkin_data::translation;
use pumpkin_inventory::Inventory;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::client::set_actor_data::{
    MetadataValue, SyncedActorDataList, entity_data_flag, entity_data_key,
};
use pumpkin_protocol::java::client::play::Metadata;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

use crate::entity::vehicle::vehicle::VehicleEntity;

const FRONT_SEAT_OFFSET: f32 = 0.2;
const BACK_SEAT_OFFSET: f32 = -0.6;
const ANIMAL_SEAT_SHIFT: f32 = 0.2;
const CHEST_BOAT_CONTAINER_SIZE: usize = 27;
/// Vanilla ejects passengers after this many ticks under water.
const MAX_OUT_OF_CONTROL_TICKS: f32 = 60.0;
/// Vanilla `floatBoat` friction per status.
const IN_WATER_FRICTION: f32 = 0.9;
const UNDER_WATER_FRICTION: f32 = 0.45;
const IN_AIR_FRICTION: f32 = 0.9;
const DEFAULT_FRICTION: f32 = 0.05;
const UNDER_WATER_BUOYANCY: f32 = 0.01;
const UNDER_FLOWING_WATER_FALL: f64 = -7.0e-4;
const BEDROCK_BOAT_Y_OFFSET: f64 = 0.375;
/// Bedrock buoyancy JSON required when `IS_BUOYANT` is set so boats float without client waves.
const BEDROCK_BUOYANCY_DATA: &str = r#"{"apply_gravity":true,"base_buoyancy":1.0,"big_wave_probability":0.02999999932944775,"big_wave_speed":10.0,"drag_down_on_buoyancy_removed":0.0,"liquid_blocks":["minecraft:water","minecraft:flowing_water"],"simulate_waves":false}"#;

/// Vanilla `AbstractBoat.Status`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BoatStatus {
    InWater,
    UnderWater,
    UnderFlowingWater,
    OnLand,
    InAir,
}

#[must_use]
pub const fn is_chest_boat(entity_type: &EntityType) -> bool {
    entity_type.id == EntityType::ACACIA_CHEST_BOAT.id
        || entity_type.id == EntityType::BAMBOO_CHEST_RAFT.id
        || entity_type.id == EntityType::BIRCH_CHEST_BOAT.id
        || entity_type.id == EntityType::CHERRY_CHEST_BOAT.id
        || entity_type.id == EntityType::DARK_OAK_CHEST_BOAT.id
        || entity_type.id == EntityType::JUNGLE_CHEST_BOAT.id
        || entity_type.id == EntityType::MANGROVE_CHEST_BOAT.id
        || entity_type.id == EntityType::OAK_CHEST_BOAT.id
        || entity_type.id == EntityType::PALE_OAK_CHEST_BOAT.id
        || entity_type.id == EntityType::POPLAR_CHEST_BOAT.id
        || entity_type.id == EntityType::SPRUCE_CHEST_BOAT.id
}

pub use AbstractBoat as BoatEntity;

pub struct AbstractBoat {
    pub vehicle: VehicleEntity,
    ticks_underwater: AtomicCell<f32>,
    status: AtomicCell<Option<BoatStatus>>,
    old_status: AtomicCell<Option<BoatStatus>>,
    out_of_control_ticks: AtomicCell<f32>,
    water_level: AtomicCell<f64>,
    land_friction: AtomicCell<f32>,
    /// Vanilla `lastYd`: the vertical speed at the last fall check.
    last_yd: AtomicCell<f64>,
    left_paddle_moving: AtomicBool,
    right_paddle_moving: AtomicBool,
    inventory: Option<Arc<MinecartInventory>>,
}

impl AbstractBoat {
    #[must_use]
    pub fn new(mut entity: Entity) -> Self {
        entity.blocks_building = true;
        let inventory = is_chest_boat(entity.entity_type)
            .then(|| Arc::new(MinecartInventory::new(CHEST_BOAT_CONTAINER_SIZE)));
        Self {
            vehicle: VehicleEntity::new(entity),
            ticks_underwater: AtomicCell::new(0.0),
            status: AtomicCell::new(None),
            old_status: AtomicCell::new(None),
            out_of_control_ticks: AtomicCell::new(0.0),
            water_level: AtomicCell::new(0.0),
            land_friction: AtomicCell::new(0.0),
            last_yd: AtomicCell::new(0.0),
            left_paddle_moving: AtomicBool::new(false),
            right_paddle_moving: AtomicBool::new(false),
            inventory,
        }
    }

    const fn max_passengers(&self) -> usize {
        if self.inventory.is_some() { 1 } else { 2 }
    }

    const fn bedrock_variant(entity_type: &EntityType) -> i32 {
        match entity_type.id {
            id if id == EntityType::SPRUCE_BOAT.id || id == EntityType::SPRUCE_CHEST_BOAT.id => 1,
            id if id == EntityType::BIRCH_BOAT.id || id == EntityType::BIRCH_CHEST_BOAT.id => 2,
            id if id == EntityType::JUNGLE_BOAT.id || id == EntityType::JUNGLE_CHEST_BOAT.id => 3,
            id if id == EntityType::ACACIA_BOAT.id || id == EntityType::ACACIA_CHEST_BOAT.id => 4,
            id if id == EntityType::DARK_OAK_BOAT.id
                || id == EntityType::DARK_OAK_CHEST_BOAT.id =>
            {
                5
            }
            id if id == EntityType::MANGROVE_BOAT.id
                || id == EntityType::MANGROVE_CHEST_BOAT.id =>
            {
                6
            }
            id if id == EntityType::BAMBOO_RAFT.id || id == EntityType::BAMBOO_CHEST_RAFT.id => 7,
            id if id == EntityType::CHERRY_BOAT.id || id == EntityType::CHERRY_CHEST_BOAT.id => 8,
            id if id == EntityType::PALE_OAK_BOAT.id
                || id == EntityType::PALE_OAK_CHEST_BOAT.id =>
            {
                9
            }
            id if id == EntityType::POPLAR_BOAT.id || id == EntityType::POPLAR_CHEST_BOAT.id => 10,
            _ => 0,
        }
    }

    pub fn open_custom_inventory_screen(&self, player: &Arc<Player>) -> bool {
        let Some(inventory) = &self.inventory else {
            return false;
        };
        let entity_type = self.vehicle.entity.entity_type;
        let bedrock_key = if entity_type.id == EntityType::BAMBOO_CHEST_RAFT.id {
            translation::bedrock::ENTITY_CHEST_RAFT_NAME
        } else {
            translation::bedrock::ENTITY_CHEST_BOAT_NAME
        };
        let title = TextComponent::translate_cross(
            format!("entity.minecraft.{}", entity_type.resource_name),
            bedrock_key,
            [],
        );
        let opened = container::open(&self.vehicle.entity, player, inventory, title, false);
        if opened {
            let world = self.vehicle.entity.world.load();
            world.emit_game_event_with_context(
                GameEvent::ContainerOpen.name(),
                self.vehicle.entity.pos.load(),
                &GameEventContext::new(Some(player.as_ref()), None),
            );
            crate::entity::mob::piglin_ai::PiglinAi::anger_nearby_piglins(&world, player, true);
        }
        opened
    }

    /// Vanilla `getStatus`.
    fn get_status(&self) -> BoatStatus {
        if let Some(water_status) = self.is_underwater() {
            self.water_level
                .store(self.vehicle.entity.bounding_box.load().max.y);
            return water_status;
        }
        if self.check_in_water() {
            return BoatStatus::InWater;
        }
        let friction = self.get_ground_friction();
        if friction > 0.0 {
            self.land_friction.store(friction);
            BoatStatus::OnLand
        } else {
            BoatStatus::InAir
        }
    }

    /// Vanilla `getFluidState(pos).is(FluidTags.WATER)`, then its height and `isSource`.
    fn water_at(world: &World, pos: &BlockPos) -> Option<(f32, bool)> {
        if !world.fluid_state_has_tag(pos, &tag::Fluid::MINECRAFT_WATER) {
            return None;
        }
        let (fluid, state) = world.get_fluid_and_fluid_state(pos);
        Some((world.get_fluid_height(pos, fluid, &state), state.is_source))
    }

    /// Vanilla `getWaterLevelAbove`.
    fn get_water_level_above(&self) -> f32 {
        let entity = &self.vehicle.entity;
        let world = entity.world.load();
        let aabb = entity.bounding_box.load();
        let min_x = aabb.min.x.floor() as i32;
        let max_x = aabb.max.x.ceil() as i32;
        let min_y = aabb.max.y.floor() as i32;
        let max_y = (aabb.max.y - self.last_yd.load()).ceil() as i32;
        let min_z = aabb.min.z.floor() as i32;
        let max_z = aabb.max.z.ceil() as i32;

        'rows: for y in min_y..max_y {
            let mut block_height = 0.0f32;
            for x in min_x..max_x {
                for z in min_z..max_z {
                    if let Some((height, _)) = Self::water_at(&world, &BlockPos::new(x, y, z)) {
                        block_height = block_height.max(height);
                    }
                    if block_height >= 1.0 {
                        continue 'rows;
                    }
                }
            }
            if block_height < 1.0 {
                return y as f32 + block_height;
            }
        }
        (max_y + 1) as f32
    }

    /// Vanilla `getGroundFriction`: the average friction of the blocks under the boat.
    fn get_ground_friction(&self) -> f32 {
        let entity = &self.vehicle.entity;
        let world = entity.world.load();
        let bb = entity.bounding_box.load();
        let area = BoundingBox::new(
            Vector3::new(bb.min.x, bb.min.y - 0.001, bb.min.z),
            Vector3::new(bb.max.x, bb.min.y, bb.max.z),
        );
        let x0 = area.min.x.floor() as i32 - 1;
        let x1 = area.max.x.ceil() as i32 + 1;
        let y0 = area.min.y.floor() as i32 - 1;
        let y1 = area.max.y.ceil() as i32 + 1;
        let z0 = area.min.z.floor() as i32 - 1;
        let z1 = area.max.z.ceil() as i32 + 1;
        let mut friction = 0.0f32;
        let mut count = 0u16;
        for x in x0..x1 {
            for z in z0..z1 {
                let edges = u8::from(x == x0 || x == x1 - 1) + u8::from(z == z0 || z == z1 - 1);
                if edges == 2 {
                    continue;
                }
                for y in y0..y1 {
                    if edges > 0 && (y == y0 || y == y1 - 1) {
                        continue;
                    }
                    let pos = BlockPos::new(x, y, z);
                    let (block, state) = world.get_block_and_state(&pos);
                    let supports = |shape: BoundingBox| shape.at_pos(pos).intersects(&area);
                    let supported = if block == &Block::MOVING_PISTON {
                        world
                            .moving_piston_collision_shapes(&pos)
                            .into_iter()
                            .any(supports)
                    } else {
                        block != &Block::LILY_PAD
                            && state.get_block_collision_shapes_at(&pos).any(supports)
                    };
                    if supported {
                        friction += block.slipperiness;
                        count += 1;
                    }
                }
            }
        }
        if count == 0 {
            // Vanilla divides 0 by 0 here; NaN is not above zero either.
            return 0.0;
        }
        friction / f32::from(count)
    }

    /// Vanilla `checkInWater`.
    fn check_in_water(&self) -> bool {
        let entity = &self.vehicle.entity;
        let world = entity.world.load();
        let bb = entity.bounding_box.load();
        let mut in_water = false;
        let mut water_level = -f64::MAX;
        for x in bb.min.x.floor() as i32..bb.max.x.ceil() as i32 {
            for y in bb.min.y.floor() as i32..(bb.min.y + 0.001).ceil() as i32 {
                for z in bb.min.z.floor() as i32..bb.max.z.ceil() as i32 {
                    if let Some((height, _)) = Self::water_at(&world, &BlockPos::new(x, y, z)) {
                        let height = f64::from(y as f32 + height);
                        water_level = water_level.max(height);
                        in_water |= bb.min.y < height;
                    }
                }
            }
        }
        self.water_level.store(water_level);
        in_water
    }

    /// Vanilla `isUnderwater`.
    fn is_underwater(&self) -> Option<BoatStatus> {
        let entity = &self.vehicle.entity;
        let world = entity.world.load();
        let aabb = entity.bounding_box.load();
        let max_y = aabb.max.y + 0.001;
        let mut under_water = false;
        for x in aabb.min.x.floor() as i32..aabb.max.x.ceil() as i32 {
            for y in aabb.max.y.floor() as i32..max_y.ceil() as i32 {
                for z in aabb.min.z.floor() as i32..aabb.max.z.ceil() as i32 {
                    if let Some((height, is_source)) =
                        Self::water_at(&world, &BlockPos::new(x, y, z))
                        && max_y < f64::from(y as f32 + height)
                    {
                        if !is_source {
                            return Some(BoatStatus::UnderFlowingWater);
                        }
                        under_water = true;
                    }
                }
            }
        }
        under_water.then_some(BoatStatus::UnderWater)
    }

    /// Vanilla `floatBoat`: gravity, friction and buoyancy for the current status.
    fn float_boat(&self) {
        let entity = &self.vehicle.entity;
        let gravity = if entity.has_no_gravity() {
            0.0
        } else {
            self.get_gravity()
        };
        let status = self.status.load();
        if self.old_status.load() == Some(BoatStatus::InAir)
            && status != Some(BoatStatus::InAir)
            && status != Some(BoatStatus::OnLand)
        {
            let pos = entity.pos.load();
            let height = f64::from(entity.height());
            self.water_level.store(pos.y + height);
            let target_y = f64::from(self.get_water_level_above()) - height + 0.101;
            let moved = entity
                .bounding_box
                .load()
                .shift(Vector3::new(0.0, target_y - pos.y, 0.0));
            if entity.world.load().no_collision(self, moved) {
                entity.set_pos(Vector3::new(pos.x, target_y, pos.z));
                let velocity = entity.velocity.load();
                entity
                    .velocity
                    .store(Vector3::new(velocity.x, 0.0, velocity.z));
                self.last_yd.store(0.0);
            }
            self.status.store(Some(BoatStatus::InWater));
            return;
        }

        let mut vspeed = -gravity;
        let mut buoyancy = 0.0;
        let inv_friction = match status {
            Some(BoatStatus::InWater) => {
                buoyancy =
                    (self.water_level.load() - entity.pos.load().y) / f64::from(entity.height());
                IN_WATER_FRICTION
            }
            Some(BoatStatus::UnderFlowingWater) => {
                vspeed = UNDER_FLOWING_WATER_FALL;
                IN_WATER_FRICTION
            }
            Some(BoatStatus::UnderWater) => {
                buoyancy = f64::from(UNDER_WATER_BUOYANCY);
                UNDER_WATER_FRICTION
            }
            Some(BoatStatus::InAir) => IN_AIR_FRICTION,
            Some(BoatStatus::OnLand) => {
                let land_friction = self.land_friction.load();
                if self
                    .get_controlling_passenger()
                    .is_some_and(|passenger| passenger.get_player().is_some())
                {
                    self.land_friction.store(land_friction / 2.0);
                }
                land_friction
            }
            None => DEFAULT_FRICTION,
        };

        let inv_friction = f64::from(inv_friction);
        let velocity = entity.velocity.load();
        let mut velocity = Vector3::new(
            velocity.x * inv_friction,
            velocity.y + vspeed,
            velocity.z * inv_friction,
        );
        if buoyancy > 0.0 {
            velocity.y = buoyancy.mul_add(self.get_gravity() / 0.65, velocity.y) * 0.75;
        }
        entity.velocity.store(velocity);
    }

    pub fn set_paddles(&self, left: bool, right: bool) {
        self.left_paddle_moving.store(left, Ordering::Relaxed);
        self.right_paddle_moving.store(right, Ordering::Relaxed);

        self.vehicle.entity.send_meta_data(
            &[
                Metadata::new(pumpkin_data::tracked_data::boat::ID_PADDLE_LEFT, left),
                Metadata::new(pumpkin_data::tracked_data::boat::ID_PADDLE_RIGHT, right),
            ],
            None,
        );
    }
}

impl EntityBase for AbstractBoat {
    fn on_remove(&self, reason: crate::entity::RemovalReason) {
        if let Some(container) = &self.inventory {
            container.drop_on_removal(&self.vehicle.entity, reason);
        }
    }

    fn get_gravity(&self) -> f64 {
        super::DEFAULT_GRAVITY
    }

    fn get_air_drag(&self) -> f64 {
        1.0
    }

    fn passenger_attachment_point(
        &self,
        passenger: &dyn EntityBase,
        index: usize,
    ) -> Option<Vector3<f64>> {
        let entity = self.get_entity();
        let seats = entity.entity_type.boat?;
        let mut offset = seats.single_passenger_x_offset;
        let passenger_count = entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        if passenger_count > 1 {
            offset = if index == 0 {
                FRONT_SEAT_OFFSET
            } else {
                BACK_SEAT_OFFSET
            };
            if passenger
                .get_mob()
                .and_then(|mob| mob.as_animal())
                .is_some()
            {
                offset += ANIMAL_SEAT_SHIFT;
            }
        }
        Some(crate::entity::attachment_point(
            [0.0, seats.ride_height, f64::from(offset)],
            1.0,
            entity.yaw.load(),
        ))
    }

    fn get_controlling_passenger(&self) -> Option<Arc<dyn EntityBase>> {
        self.get_entity()
            .get_first_passenger()
            .filter(|passenger| passenger.get_player().is_some())
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(inventory) = &self.inventory {
            inventory.write_nbt(nbt);
        }
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        if let Some(inventory) = &self.inventory {
            inventory.read_nbt(nbt);
        }
    }

    fn dismount_location_for_passenger(&self, passenger: &dyn EntityBase) -> Vector3<f64> {
        self.vehicle_dismount_position(passenger, &|| true)
            .unwrap_or_else(|| crate::entity::dismount_helper::vehicle_top(self.get_entity()))
    }

    fn vehicle_dismount_position(
        &self,
        passenger: &dyn EntityBase,
        still_current: &dyn Fn() -> bool,
    ) -> Option<Vector3<f64>> {
        crate::entity::dismount_helper::try_boat_dismount_location(
            self.get_entity(),
            passenger,
            still_current,
        )
    }

    /// Vanilla `AbstractBoat.checkFallDamage`: no `fallOn`, water below stops the fall.
    fn check_fall_damage(&self, caller: &dyn EntityBase, y_motion: f64, on_ground: bool) {
        let entity = &self.vehicle.entity;
        self.last_yd.store(entity.velocity.load().y);
        if caller.is_passenger() {
            return;
        }
        if on_ground {
            entity.fall_distance.store(0.0);
            return;
        }
        let water_below = entity.world.load().fluid_state_has_tag(
            &entity.block_pos.load().down(),
            &pumpkin_data::tag::Fluid::MINECRAFT_WATER,
        );
        if !water_below && y_motion < 0.0 {
            entity
                .fall_distance
                .store(entity.fall_distance.load() - f64::from(y_motion as f32));
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.vehicle.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn has_container_inventory(&self) -> bool {
        self.inventory.is_some()
    }

    fn get_container_inventory(&self) -> Option<Arc<dyn Inventory>> {
        let container = self.inventory.as_ref()?;
        if container.has_loot_table() {
            let world = self.vehicle.entity.world.load();
            container.unpack_loot(&crate::world::loot::LootContextParameters {
                world: Some(&world),
                position: Some(self.vehicle.entity.pos.load()),
                ..Default::default()
            });
        }
        Some(container.clone() as Arc<dyn Inventory>)
    }

    /// Vanilla `AbstractBoat.tick`, without paddling and bubble columns.
    fn tick(&self, caller: &dyn EntityBase, _server: &Server) {
        let entity = &self.vehicle.entity;
        self.old_status.store(self.status.load());
        let status = self.get_status();
        self.status.store(Some(status));
        if matches!(
            status,
            BoatStatus::UnderWater | BoatStatus::UnderFlowingWater
        ) {
            self.out_of_control_ticks
                .store(self.out_of_control_ticks.load() + 1.0);
        } else {
            self.out_of_control_ticks.store(0.0);
        }
        if self.out_of_control_ticks.load() >= MAX_OUT_OF_CONTROL_TICKS {
            entity.eject_passengers();
        }

        // Like minecarts: the tracker syncs the velocity, `velocity_dirty` marks pushes.
        entity.update_last_pos();
        self.vehicle.tick();
        entity.base_tick(caller);
        if entity.is_removed() {
            return;
        }

        if caller.is_client_authoritative() {
            entity.velocity.store(Vector3::default());
            // TODO: vanilla also resets `deltaRotation`, which the server doesn't track yet.
        } else {
            self.float_boat();
            entity.move_entity(caller, entity.velocity.load());
        }
        // Vanilla applies the block effects twice per tick.
        entity.apply_effects_from_blocks(caller);
        entity.apply_effects_from_blocks(caller);

        let underwater = self.ticks_underwater.load();
        if self.vehicle.entity.touching_water.load(Ordering::Relaxed) {
            self.ticks_underwater.store((underwater + 1.0).min(60.0));
        } else if underwater > 0.0 {
            self.ticks_underwater.store((underwater - 1.0).max(0.0));
        }
    }

    fn can_hit(&self) -> bool {
        self.vehicle.entity.is_alive()
    }

    fn is_collidable(&self, _entity: Option<&dyn EntityBase>) -> bool {
        true
    }

    fn max_passengers(&self) -> usize {
        self.max_passengers()
    }

    fn kill(&self, _caller: &dyn EntityBase) {
        self.vehicle.kill();
    }

    fn ignore_explosion(
        &self,
        explosion: &crate::world::Explosion<'_>,
        world: &crate::world::World,
    ) -> bool {
        VehicleEntity::ignore_explosion(explosion, world)
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let entity = self.get_entity();
        if !entity.is_alive() {
            return true;
        }
        let cause = cause.or(source);
        let world = entity.world.load_full();
        let still_current = || self.vehicle.is_alive_in(&world);
        if entity.is_invulnerable_to(&damage_type, cause)
            || !self.vehicle.damage_event_allows(amount, source)
        {
            return false;
        }
        if !still_current() {
            return entity.is_removed();
        }
        let destroys = self.vehicle.hurt(amount, cause, false);
        let creative = super::vehicle::creative_attacker(cause);
        if !destroys && !creative {
            return true;
        }
        if !still_current() {
            return entity.is_removed();
        }
        let removed = if destroys {
            let item = Item::from_registry_key(entity.entity_type.resource_name);
            self.vehicle
                .destroy(&world, source, item, self.inventory.is_some())
        } else {
            self.vehicle.discard(&world, source)
        };
        removed || entity.is_removed()
    }

    fn interact(&self, player: &Arc<Player>, _item_stack: &mut ItemStack) -> bool {
        let available = || self.out_of_control_ticks.load() < MAX_OUT_OF_CONTROL_TICKS;
        if self.inventory.is_some()
            && (player.get_entity().is_sneaking()
                || !available()
                || !self.can_add_passenger(player.as_ref()))
        {
            let _ = self.open_custom_inventory_screen(player);
            return true;
        }

        self.get_entity()
            .mount_vehicle_by_interaction(player, available)
    }

    /// Vanilla resets the paddles every tick no player drives the boat; they only change by a
    /// player's paddle packet, so stopping them once the driver leaves is enough.
    fn on_passenger_removed(&self, _passenger: &dyn EntityBase, _is_last_passenger: bool) {
        let driven_by_player = self
            .get_controlling_passenger()
            .is_some_and(|passenger| passenger.get_player().is_some());
        if !driven_by_player
            && (self.left_paddle_moving.load(Ordering::Relaxed)
                || self.right_paddle_moving.load(Ordering::Relaxed))
        {
            self.set_paddles(false, false);
        }
    }

    fn set_paddle_state(&self, left: bool, right: bool) {
        self.set_paddles(left, right);
    }
    fn entity_bedrock_spawn_metadata(&self) -> Option<SyncedActorDataList> {
        let mut meta = SyncedActorDataList::new();
        meta.set(
            entity_data_key::VARIANT,
            MetadataValue::Int(Self::bedrock_variant(self.vehicle.entity.entity_type)),
        );
        meta.set(entity_data_key::IS_BUOYANT, MetadataValue::Byte(1));
        meta.set(
            entity_data_key::BUOYANCY_DATA,
            MetadataValue::String(BEDROCK_BUOYANCY_DATA.to_string()),
        );
        meta.set_actor_flag(entity_data_flag::COLLIDABLE, true);
        Some(meta)
    }

    fn bedrock_y_offset(&self) -> f64 {
        BEDROCK_BOAT_Y_OFFSET
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    // TODO: vanilla `AbstractBoat.push` only lets an entity at or below the boat's bottom
    // (another boat: below its top) push it.
    fn is_pushable(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submerged_chest_boat_opens_instead_of_boarding()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
        let boat = Arc::new(AbstractBoat::new(Entity::new(
            world.clone(),
            player.get_entity().pos.load(),
            &EntityType::OAK_CHEST_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        boat.out_of_control_ticks.store(MAX_OUT_OF_CONTROL_TICKS);
        let screen = || {
            player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        };
        let before = screen();
        assert!(boat.interact(&player, &mut ItemStack::EMPTY.clone()));
        assert!(!Arc::ptr_eq(&before, &screen()));
        assert!(!player.get_entity().has_vehicle());
        world.level.shutdown().await;
        Ok(())
    }
}
