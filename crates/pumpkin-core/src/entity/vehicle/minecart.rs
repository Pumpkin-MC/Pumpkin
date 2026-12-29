mod behavior;
mod chest;
pub mod command_block;
pub(crate) mod container;
mod furnace;
mod hopper;
mod new_behavior;
mod old_behavior;
mod rideable;
mod spawner;
mod tnt;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{BlockDirection, BlockStateId, HorizontalFacingExt, tracked_data};
use pumpkin_inventory::Inventory;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::MinecartStep;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::block::BlockStateCodec;
use rand::RngExt;
use uuid::Uuid;

use crate::entity::projectile::abstract_arrow::is_abstract_arrow;
use crate::entity::vehicle::block_effects::hurt_vehicle_in_lava;
use crate::entity::vehicle::vehicle::{VehicleEntity, creative_attacker};
use crate::entity::velocity_transfer::{self, CartClass, ExchangeRule, Motion};
use crate::entity::{Entity, EntityBase, MoverType, living::LivingEntity, player::Player};
use crate::server::Server;
use crate::world::World;
use behavior::MinecartBehavior;
use chest::ChestMinecart;
use command_block::CommandBlockMinecart;
use container::MinecartInventory;
use furnace::FurnaceMinecart;
use hopper::HopperMinecart;
use new_behavior::Snap;
use rideable::RideableMinecart;
use spawner::SpawnerMinecart;
use tnt::TntMinecart;

/// Rail top above the block floor.
pub(crate) const RAIL_HEIGHT: f64 = 0.0625;
/// Vanilla `AbstractMinecart.WATER_SLOWDOWN_FACTOR`.
const WATER_SLOWDOWN_FACTOR: f64 = 0.95f32 as f64;
const LOWERED_PASSENGER_ATTACHMENT: Vector3<f64> = Vector3::new(0.0, 0.0, 0.0);
const IN_WATER_GRAVITY: f64 = 0.005;
const DEFAULT_DISPLAY_OFFSET: i32 = 6;
const HOPPER_DISPLAY_OFFSET: i32 = 1;

/// Every `AbstractMinecart` subclass.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MinecartType {
    Rideable,
    Chest,
    CommandBlock,
    Furnace,
    Hopper,
    Spawner,
    Tnt,
}

impl MinecartType {
    pub const ALL: [Self; 7] = [
        Self::Rideable,
        Self::Chest,
        Self::CommandBlock,
        Self::Furnace,
        Self::Hopper,
        Self::Spawner,
        Self::Tnt,
    ];

    #[must_use]
    pub const fn entity_type(self) -> &'static EntityType {
        match self {
            Self::Rideable => &EntityType::MINECART,
            Self::Chest => &EntityType::CHEST_MINECART,
            Self::CommandBlock => &EntityType::COMMAND_BLOCK_MINECART,
            Self::Furnace => &EntityType::FURNACE_MINECART,
            Self::Hopper => &EntityType::HOPPER_MINECART,
            Self::Spawner => &EntityType::SPAWNER_MINECART,
            Self::Tnt => &EntityType::TNT_MINECART,
        }
    }

    #[must_use]
    pub fn of(entity_type: &EntityType) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.entity_type().id == entity_type.id)
    }

    /// The item that places this cart, `None` for the spawner cart, which has no item
    /// (MC-163800).
    #[must_use]
    pub const fn item(self) -> Option<&'static Item> {
        match self {
            Self::Rideable => Some(&Item::MINECART),
            Self::Chest => Some(&Item::CHEST_MINECART),
            Self::CommandBlock => Some(&Item::COMMAND_BLOCK_MINECART),
            Self::Furnace => Some(&Item::FURNACE_MINECART),
            Self::Hopper => Some(&Item::HOPPER_MINECART),
            Self::Tnt => Some(&Item::TNT_MINECART),
            Self::Spawner => None,
        }
    }

    /// Vanilla `MinecartItem.type`: the cart an item places.
    #[must_use]
    pub fn from_item(item: &Item) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.item().is_some_and(|placed| placed.id == item.id))
    }

    /// Vanilla `getDropItem`.
    #[must_use]
    pub const fn drop_item(self) -> &'static Item {
        match self {
            Self::Chest => &Item::CHEST_MINECART,
            Self::Furnace => &Item::FURNACE_MINECART,
            Self::Hopper => &Item::HOPPER_MINECART,
            Self::Tnt => &Item::TNT_MINECART,
            Self::Rideable | Self::CommandBlock | Self::Spawner => &Item::MINECART,
        }
    }

    /// Vanilla `isFurnace`, as the class used by `pushOtherMinecart`.
    const fn cart_class(self) -> CartClass {
        match self {
            Self::Furnace => CartClass::Furnace,
            _ => CartClass::Plain,
        }
    }

    /// Vanilla `getDefaultDisplayOffset`.
    const fn default_display_offset(self) -> i32 {
        match self {
            Self::Hopper => HOPPER_DISPLAY_OFFSET,
            _ => DEFAULT_DISPLAY_OFFSET,
        }
    }
}

/// Vanilla `instanceof AbstractMinecart`.
#[must_use]
pub fn is_minecart(entity_type: &EntityType) -> bool {
    MinecartType::of(entity_type).is_some()
}

/// Subclass state.
enum MinecartKind {
    Rideable(RideableMinecart),
    Chest(ChestMinecart),
    CommandBlock(CommandBlockMinecart),
    Furnace(FurnaceMinecart),
    Hopper(HopperMinecart),
    Spawner(SpawnerMinecart),
    Tnt(TntMinecart),
}

impl MinecartKind {
    fn new(kind: MinecartType) -> Self {
        match kind {
            MinecartType::Rideable => Self::Rideable(RideableMinecart),
            MinecartType::Chest => Self::Chest(ChestMinecart::new()),
            MinecartType::CommandBlock => Self::CommandBlock(CommandBlockMinecart::new()),
            MinecartType::Furnace => Self::Furnace(FurnaceMinecart::new()),
            MinecartType::Hopper => Self::Hopper(HopperMinecart::new()),
            MinecartType::Spawner => Self::Spawner(SpawnerMinecart::new()),
            MinecartType::Tnt => Self::Tnt(TntMinecart::new()),
        }
    }

    const fn minecart_type(&self) -> MinecartType {
        match self {
            Self::Rideable(_) => MinecartType::Rideable,
            Self::Chest(_) => MinecartType::Chest,
            Self::CommandBlock(_) => MinecartType::CommandBlock,
            Self::Furnace(_) => MinecartType::Furnace,
            Self::Hopper(_) => MinecartType::Hopper,
            Self::Spawner(_) => MinecartType::Spawner,
            Self::Tnt(_) => MinecartType::Tnt,
        }
    }

    const fn container(&self) -> Option<&Arc<MinecartInventory>> {
        match self {
            Self::Chest(minecart) => Some(minecart.inventory()),
            Self::Hopper(minecart) => Some(minecart.inventory()),
            _ => None,
        }
    }
}

/// Vanilla `AbstractMinecart`: state shared by the minecart family, the subclass lives in
/// `kind`, the movement in `behavior`.
pub struct AbstractMinecart {
    pub vehicle: VehicleEntity,
    kind: MinecartKind,
    behavior: MinecartBehavior,
    on_rails: AtomicBool,
    flipped: AtomicBool,
    custom_display_block: AtomicCell<Option<BlockStateId>>,
    display_offset: AtomicI32,
}

impl AbstractMinecart {
    #[must_use]
    pub fn new(world: Arc<World>, position: Vector3<f64>, kind: MinecartType) -> Self {
        Self::from_uuid(Uuid::new_v4(), world, position, kind)
    }

    #[must_use]
    pub fn from_uuid(
        uuid: Uuid,
        world: Arc<World>,
        position: Vector3<f64>,
        kind: MinecartType,
    ) -> Self {
        Self::with_entity(
            Entity::from_uuid(uuid, world, position, kind.entity_type()),
            kind,
        )
    }

    fn with_entity(mut entity: Entity, kind: MinecartType) -> Self {
        let behavior = MinecartBehavior::for_world(&entity.world.load());
        entity.blocks_building = true;
        Self {
            vehicle: VehicleEntity::new(entity),
            kind: MinecartKind::new(kind),
            behavior,
            on_rails: AtomicBool::new(false),
            flipped: AtomicBool::new(false),
            custom_display_block: AtomicCell::new(None),
            display_offset: AtomicI32::new(kind.default_display_offset()),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_entity(entity: Entity) -> Self {
        let kind = MinecartType::of(entity.entity_type).unwrap_or(MinecartType::Rideable);
        Self::with_entity(entity, kind)
    }

    /// Vanilla `AbstractMinecart.createMinecart`: a placed or dispensed cart, which takes the
    /// stack's name and data first and is then snapped onto the rail by the experimental
    /// movement.
    #[must_use]
    pub fn create(
        world: Arc<World>,
        position: Vector3<f64>,
        kind: MinecartType,
        stack: &ItemStack,
        player: Option<&Player>,
    ) -> Self {
        let minecart = Self::new(world, position, kind);
        crate::item::items::spawn_egg::apply_entity_variant(stack, &minecart, player);
        if let Some(behavior) = minecart.behavior.new_behavior() {
            let (pos, rail) = minecart.current_rail(&minecart.vehicle.entity.world.load());
            minecart.adjust_to_rails(behavior, pos, rail, Snap::Instant, 0);
        }
        minecart
    }

    /// Vanilla `useExperimentalMovement`.
    #[must_use]
    pub const fn uses_experimental_movement(&self) -> bool {
        self.behavior.new_behavior().is_some()
    }

    #[must_use]
    pub const fn minecart_type(&self) -> MinecartType {
        self.kind.minecart_type()
    }

    #[must_use]
    pub const fn command_block(&self) -> Option<&CommandBlockMinecart> {
        match &self.kind {
            MinecartKind::CommandBlock(minecart) => Some(minecart),
            _ => None,
        }
    }

    pub(crate) const fn container(&self) -> Option<&Arc<MinecartInventory>> {
        self.kind.container()
    }

    /// Every item read, including a detector rail, can unpack deferred loot.
    fn shared_container(&self) -> Option<Arc<MinecartInventory>> {
        self.container()?.shared_container(&self.vehicle.entity)
    }

    /// Vanilla `getRedstoneSignalFromContainer` of a container cart, `None` for other carts.
    #[must_use]
    pub fn container_signal(&self) -> Option<u8> {
        let container = self.shared_container()?;
        Some(u8::try_from(container.redstone_signal()).unwrap_or(u8::MAX))
    }

    /// Vanilla `MinecartBehavior.getMaxSpeed`.
    fn behavior_max_speed(&self) -> f64 {
        let entity = &self.vehicle.entity;
        let in_water = entity.is_in_water();
        match self.behavior {
            MinecartBehavior::Old if in_water => old_behavior::MAX_SPEED_IN_WATER,
            MinecartBehavior::Old => old_behavior::MAX_SPEED,
            MinecartBehavior::New(_) => {
                let blocks_per_second = entity
                    .world
                    .load()
                    .level_info
                    .load()
                    .game_rules
                    .max_minecart_speed as f64;
                blocks_per_second * if in_water { 0.5 } else { 1.0 } / 20.0
            }
        }
    }

    /// Vanilla `AbstractMinecart.getMaxSpeed` and the furnace override.
    fn max_speed(&self) -> f64 {
        let speed = self.behavior_max_speed();
        match self.kind {
            MinecartKind::Furnace(_) if self.vehicle.entity.is_in_water() => speed * 0.75,
            MinecartKind::Furnace(_) => speed * 0.5,
            _ => speed,
        }
    }

    /// Vanilla `applyNaturalSlowdown` and its overrides.
    fn apply_natural_slowdown(&self, velocity: Vector3<f64>) -> Vector3<f64> {
        let entity = &self.vehicle.entity;
        match &self.kind {
            MinecartKind::Chest(minecart) => {
                container::slowdown(entity, minecart.inventory(), velocity)
            }
            MinecartKind::Hopper(minecart) => {
                container::slowdown(entity, minecart.inventory(), velocity)
            }
            MinecartKind::Furnace(minecart) => {
                self.base_slowdown(minecart.slowdown(entity, velocity))
            }
            _ => self.base_slowdown(velocity),
        }
    }

    /// Vanilla `AbstractMinecart.applyNaturalSlowdown`.
    fn base_slowdown(&self, velocity: Vector3<f64>) -> Vector3<f64> {
        let entity = &self.vehicle.entity;
        // `getSlowdownFactor` of the behaviour
        let factor = match (&self.behavior, entity.has_passengers()) {
            (_, true) => 0.997,
            (MinecartBehavior::Old, false) => 0.96,
            (MinecartBehavior::New(_), false) => 0.975,
        };
        let slowed = velocity.multiply(factor, 0.0, factor);
        if entity.is_in_water() {
            slowed * WATER_SLOWDOWN_FACTOR
        } else {
            slowed
        }
    }

    /// Vanilla `getMotionDirection`: old movement rides sideways, a flipped cart backwards.
    fn motion_direction(&self) -> BlockDirection {
        let facing = self
            .vehicle
            .entity
            .get_horizontal_facing()
            .to_block_direction();
        match self.behavior {
            MinecartBehavior::Old if self.flipped.load(Ordering::Relaxed) => {
                facing.opposite().rotate_clockwise()
            }
            MinecartBehavior::Old => facing.rotate_clockwise(),
            MinecartBehavior::New(_) => facing,
        }
    }

    /// Vanilla `activateMinecart`: the cart is on an activator rail.
    fn activate(&self, powered: bool) {
        let entity = &self.vehicle.entity;
        match &self.kind {
            MinecartKind::Rideable(_) if powered => {
                if entity.eject_passengers() && self.vehicle.get_hurt_time() == 0 {
                    self.vehicle.wobble(50.0);
                }
            }
            MinecartKind::CommandBlock(minecart) if powered => minecart.activate(entity),
            MinecartKind::Tnt(minecart) if powered && !minecart.is_primed() => {
                minecart.prime_fuse(entity, None);
            }
            MinecartKind::Hopper(minecart) => minecart.set_enabled(!powered),
            _ => {}
        }
    }

    /// Subclass `tick` after `super.tick()`.
    fn tick_subclass(&self) {
        let entity = &self.vehicle.entity;
        match &self.kind {
            MinecartKind::Furnace(minecart) => minecart.tick(entity),
            MinecartKind::Hopper(minecart) => minecart.try_consume_items(entity),
            MinecartKind::Spawner(minecart) => minecart.tick(entity),
            MinecartKind::Tnt(minecart) => minecart.tick(self),
            MinecartKind::Rideable(_) | MinecartKind::Chest(_) | MinecartKind::CommandBlock(_) => {}
        }
    }

    fn set_custom_display_block(&self, state: Option<BlockStateId>) {
        self.custom_display_block.store(state);
        let value = state.map_or(VarInt(0), |id| VarInt(i32::from(id.as_u16())));
        self.vehicle.entity.set_synced_data(
            tracked_data::abstract_minecart::DATA_ID_CUSTOM_DISPLAY_BLOCK,
            value,
        );
    }

    fn set_display_offset(&self, offset: i32) {
        self.display_offset.store(offset, Ordering::Relaxed);
        self.vehicle.entity.set_synced_data(
            tracked_data::abstract_minecart::DATA_ID_DISPLAY_OFFSET,
            VarInt(offset),
        );
    }

    fn hurt_cart(
        &self,
        amount: f32,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
        retained: Option<&Arc<dyn EntityBase>>,
    ) -> bool {
        let entity = &self.vehicle.entity;
        if !entity.is_alive() {
            return true;
        }
        // Plugins cancel the hit before a TNT cart can prime or explode.
        let world = entity.world.load_full();
        if !self.vehicle.damage_event_allows(amount, source) {
            return false;
        }
        if !self.vehicle.is_alive_in(&world) {
            // A removed vehicle absorbed the hit. Returning false would deflect the arrow.
            return self.vehicle.entity.is_removed();
        }
        let credit = || {
            retained.cloned().or_else(|| {
                cause.and_then(|cause| world.get_entity_by_id(cause.get_entity().entity_id))
            })
        };
        // Vanilla `MinecartTNT.hurtServer`: a burning arrow sets the cart off even before the
        // invulnerability check. Only arrows do (MC-119000), whatever `mobGriefing` says
        // (MC-312790), and the arrow's speed powers the blast (MC-312963).
        if let MinecartKind::Tnt(minecart) = &self.kind
            && let Some(arrow) = source.filter(|source| {
                is_abstract_arrow(source.get_entity().entity_type) && source.is_on_fire()
            })
        {
            minecart.explode(
                self,
                arrow.get_entity().velocity.load().length_squared(),
                credit(),
            );
            if !self.vehicle.is_alive_in(&world) {
                return true;
            }
        }
        if entity.is_invulnerable_to(&damage_type, cause) {
            return false;
        }

        // `MinecartTNT.shouldSourceDestroy`
        let should_source_destroy = matches!(self.kind, MinecartKind::Tnt(_))
            && tnt::damage_source_ignites_tnt(&damage_type, source);
        let destroys = self.vehicle.hurt(amount, cause, should_source_destroy);
        if !self.vehicle.is_alive_in(&world) {
            return entity.is_removed();
        }
        if destroys {
            self.destroy(&world, &damage_type, source, credit);
        } else if creative_attacker(cause) {
            // A creative player's projectile discards the cart too (MC-21098).
            self.vehicle.discard(&world, source);
        }
        true
    }

    /// Vanilla `VehicleEntity.destroy(level, source)` and the `MinecartTNT` override.
    fn destroy(
        &self,
        world: &Arc<World>,
        damage_type: &DamageType,
        source: Option<&dyn EntityBase>,
        credit: impl FnOnce() -> Option<Arc<dyn EntityBase>>,
    ) {
        let entity = &self.vehicle.entity;
        if let MinecartKind::Tnt(minecart) = &self.kind
            && (tnt::damage_source_ignites_tnt(damage_type, source)
                || entity.velocity.load().horizontal_length_squared() >= tnt::IGNITE_SPEED_SQUARED)
        {
            if !minecart.is_primed() {
                minecart.prime_fuse(entity, credit());
                let mut rng = rand::rng();
                minecart.set_fuse(rng.random_range(0..20) + rng.random_range(0..20));
            }
            return;
        }

        self.vehicle.destroy(
            world,
            source,
            Some(self.minecart_type().drop_item()),
            self.container().is_some(),
        );
    }
}

impl EntityBase for AbstractMinecart {
    /// Vanilla `AbstractMinecart.getDefaultGravity`.
    fn get_gravity(&self) -> f64 {
        if self.vehicle.entity.has_no_gravity() {
            0.0
        } else if self.vehicle.entity.is_in_water() {
            IN_WATER_GRAVITY
        } else {
            super::DEFAULT_GRAVITY
        }
    }

    fn get_air_drag(&self) -> f64 {
        behavior::AIR_DRAG
    }

    fn on_remove(&self, reason: crate::entity::RemovalReason) {
        if let MinecartKind::Tnt(minecart) = &self.kind {
            minecart.clear_ignition_source();
        }
        if let Some(container) = self.container() {
            container.drop_on_removal(&self.vehicle.entity, reason);
        }
    }

    fn vehicle_contact_tick_reach(&self) -> Option<f64> {
        Some(self.max_tick_travel())
    }

    fn vehicle_requires_serial_tick(&self) -> bool {
        matches!(
            &self.kind,
            MinecartKind::CommandBlock(_) | MinecartKind::Tnt(_) | MinecartKind::Spawner(_)
        ) || self
            .vehicle
            .entity
            .portal_manager
            .try_lock()
            .map_or(true, |portal| portal.is_some())
    }

    fn passenger_attachment_point(
        &self,
        passenger: &dyn EntityBase,
        _index: usize,
    ) -> Option<Vector3<f64>> {
        let passenger_type = passenger.get_entity().entity_type;
        (passenger_type == &EntityType::VILLAGER || passenger_type == &EntityType::WANDERING_TRADER)
            .then_some(LOWERED_PASSENGER_ATTACHMENT)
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
        let entity = self.get_entity();
        for _ in 0..2 {
            if !still_current()
                || !Arc::ptr_eq(&entity.world.load(), &passenger.get_entity().world.load())
            {
                return None;
            }
            if let Some(position) =
                crate::entity::dismount_helper::exceptional_exit(entity, passenger)
            {
                return Some(position);
            }
            let direction = self.motion_direction();
            let epoch = entity.vehicle_motion_epoch();
            let position = crate::entity::dismount_helper::try_minecart_dismount_location(
                entity,
                direction,
                passenger,
                &|| {
                    still_current()
                        && self.motion_direction() == direction
                        && entity.vehicle_motion_epoch() == epoch
                },
            );
            if position.is_some() {
                return position;
            }
        }
        None
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(state) = self.custom_display_block.load() {
            nbt.put_compound("DisplayState", BlockStateCodec::state_to_nbt(state));
        }
        let offset = self.display_offset.load(Ordering::Relaxed);
        if offset != self.minecart_type().default_display_offset() {
            nbt.put_int("DisplayOffset", offset);
        }
        nbt.put_bool("FlippedRotation", self.flipped.load(Ordering::Relaxed));
        // Vanilla stores `firstTick` under this name.
        nbt.put_bool(
            "HasTicked",
            self.vehicle.entity.first_tick.load(Ordering::Relaxed),
        );

        match &self.kind {
            MinecartKind::Chest(minecart) => minecart.write_nbt(nbt),
            MinecartKind::CommandBlock(minecart) => minecart.write_nbt(nbt),
            MinecartKind::Furnace(minecart) => minecart.write_nbt(nbt),
            MinecartKind::Hopper(minecart) => minecart.write_nbt(nbt),
            MinecartKind::Spawner(minecart) => minecart.write_nbt(nbt),
            MinecartKind::Tnt(minecart) => minecart.write_nbt(nbt),
            MinecartKind::Rideable(_) => {}
        }
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        let display = nbt
            .get_compound("DisplayState")
            .and_then(BlockStateCodec::state_from_nbt);
        if display.is_some() || self.custom_display_block.load().is_some() {
            self.set_custom_display_block(display);
        }
        let default_offset = self.minecart_type().default_display_offset();
        let offset = nbt.get_int("DisplayOffset").unwrap_or(default_offset);
        if offset != self.display_offset.load(Ordering::Relaxed) {
            self.set_display_offset(offset);
        }
        self.flipped.store(
            nbt.get_bool("FlippedRotation").unwrap_or(false),
            Ordering::Relaxed,
        );
        self.vehicle.entity.first_tick.store(
            nbt.get_bool("HasTicked").unwrap_or(false),
            Ordering::Relaxed,
        );

        let entity = &self.vehicle.entity;
        match &self.kind {
            MinecartKind::Chest(minecart) => minecart.read_nbt(nbt),
            MinecartKind::CommandBlock(minecart) => minecart.read_nbt(entity, nbt),
            MinecartKind::Furnace(minecart) => minecart.read_nbt(nbt),
            MinecartKind::Hopper(minecart) => minecart.read_nbt(nbt),
            MinecartKind::Spawner(minecart) => minecart.read_nbt(nbt),
            MinecartKind::Tnt(minecart) => minecart.read_nbt(nbt),
            MinecartKind::Rideable(_) => {}
        }
    }

    /// Vanilla `AbstractMinecart.tick`, then the subclass tick.
    fn tick(&self, caller: &dyn EntityBase, _server: &Server) {
        let entity = &self.vehicle.entity;
        let world = entity.world.load_full();
        let initial_position = entity.pos.load();
        let epoch = entity.vehicle_motion_epoch();
        let still_current = |position| {
            !entity.is_removed()
                && entity.pos.load() == position
                && entity.vehicle_motion_epoch() == epoch
                && Arc::ptr_eq(&world, &entity.world.load())
        };
        if let MinecartKind::CommandBlock(minecart) = &self.kind {
            minecart.step_tick();
        } else if let MinecartKind::Hopper(hopper) = &self.kind {
            hopper.begin_tick();
        }
        entity.update_last_pos();
        let last_yaw = entity.yaw.load();

        self.vehicle.tick();
        if !still_current(initial_position) {
            return;
        }
        entity.check_out_of_world(caller);
        if !still_current(initial_position) {
            return;
        }
        entity.tick_portal(caller);
        if !still_current(initial_position) {
            return;
        }
        let moved = match &self.behavior {
            MinecartBehavior::Old => self.tick_old(caller, last_yaw, &still_current),
            MinecartBehavior::New(behavior) => {
                self.tick_new(caller, behavior, epoch, &still_current)
            }
        };
        if !moved {
            return;
        }
        let position = entity.pos.load();
        // The movement already applied inside-block effects. The final fluid update adds
        // currents and the extra lava hit from AbstractMinecart.tick.
        entity.update_fluid_interaction(caller);
        if !still_current(position) {
            return;
        }
        if entity.touching_lava.load(Ordering::Relaxed) {
            if !entity.is_fire_immune() {
                caller.set_on_fire_for(15.0);
                if !still_current(position) {
                    return;
                }
                hurt_vehicle_in_lava(caller);
                if !still_current(position) {
                    return;
                }
            }
            // The common fluid update already halves lava fall distance on later ticks.
            if entity.first_tick.load(Ordering::Relaxed) {
                entity
                    .fall_distance
                    .store(entity.fall_distance.load() * 0.5);
            }
        }

        entity.first_tick.store(false, Ordering::Relaxed);
        self.tick_subclass();
    }

    fn check_fall_damage(&self, caller: &dyn EntityBase, y_motion: f64, on_ground: bool) {
        // Classic movement checks the actual displacement after destination contacts.
        if self.uses_experimental_movement() {
            self.vehicle
                .entity
                .check_fall_damage(caller, y_motion, on_ground);
        }
    }

    /// Vanilla `MinecartTNT.causeFallDamage`: a long fall sets the cart off.
    fn cause_fall_damage_from(
        &self,
        caller: &dyn EntityBase,
        fall_distance: f64,
        damage_modifier: f32,
        damage_type: DamageType,
    ) -> bool {
        if let MinecartKind::Tnt(minecart) = &self.kind
            && fall_distance >= tnt::FALL_EXPLODE_DISTANCE
        {
            let power = fall_distance / 10.0;
            minecart.explode(caller, power * power, minecart.ignition_source());
        }
        // Passengers take the fall too, even when the cart lands off the rails (MC-275743).
        self.vehicle
            .entity
            .cause_fall_damage(fall_distance, damage_modifier, damage_type)
    }

    fn get_entity(&self) -> &Entity {
        &self.vehicle.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn has_container_inventory(&self) -> bool {
        self.container().is_some()
    }

    fn get_container_inventory(&self) -> Option<Arc<dyn Inventory>> {
        Some(self.shared_container()? as Arc<dyn Inventory>)
    }

    fn is_pushable(&self) -> bool {
        true
    }

    fn is_on_rails(&self) -> bool {
        self.on_rails.load(Ordering::Relaxed)
    }

    /// Vanilla `AbstractMinecart.getBlockSpeedFactor`: rails never slow a cart.
    fn get_block_speed_factor(&self) -> f32 {
        let entity = &self.vehicle.entity;
        if entity
            .world
            .load()
            .get_block(&entity.block_pos.load())
            .has_tag(&tag::Block::MINECRAFT_RAILS)
        {
            1.0
        } else {
            entity.get_block_speed_factor()
        }
    }

    /// Vanilla `AbstractMinecart.push`.
    fn push(&self, other: &dyn EntityBase) {
        let this = &self.vehicle.entity;
        let other_entity = other.get_entity();
        if this.no_physics.load(Ordering::Relaxed)
            || other_entity.no_physics.load(Ordering::Relaxed)
            || this.has_passenger(other_entity.entity_id)
        {
            return;
        }

        let this_motion = Motion::of(this);
        let other_motion = Motion::of(other_entity);
        let Some(push) = velocity_transfer::minecart_push(&this_motion, &other_motion) else {
            return;
        };

        if let Some(other_type) = MinecartType::of(other_entity.entity_type) {
            let rule = match self.behavior {
                MinecartBehavior::Old => ExchangeRule::HeadOn {
                    this_yaw: this.yaw.load(),
                },
                MinecartBehavior::New(_) => ExchangeRule::Always,
            };
            if let Some((mine, theirs)) = velocity_transfer::minecart_exchange(
                (&this_motion, self.minecart_type().cart_class()),
                (&other_motion, other_type.cart_class()),
                rule,
                push,
            ) {
                mine.apply(this);
                theirs.apply(other_entity);
            }
        } else {
            self.push_by(push * -1.0);
            other.push_by(push * 0.25);
        }
    }

    fn init_data_tracker(&self) {
        let entity = &self.vehicle.entity;
        match &self.kind {
            MinecartKind::CommandBlock(minecart) => minecart.init_data_tracker(entity),
            MinecartKind::Furnace(minecart) => minecart.init_data_tracker(entity),
            _ => {}
        }
    }

    /// Vanilla `isPickable`.
    fn can_hit(&self) -> bool {
        !self.vehicle.entity.is_removed()
    }

    fn ignore_explosion(
        &self,
        explosion: &crate::world::Explosion<'_>,
        world: &crate::world::World,
    ) -> bool {
        VehicleEntity::ignore_explosion(explosion, world)
    }

    fn damage_from_explosion(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        explosion: &crate::world::Explosion<'_>,
    ) -> bool {
        self.hurt_cart(
            amount,
            explosion.damage_type(),
            explosion.source(),
            explosion.indirect_source(),
            explosion.retained_cause(),
        )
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
        self.hurt_cart(amount, damage_type, source, cause, None)
    }

    /// Vanilla `Entity.kill`; a container cart's contents drop in `on_remove`.
    fn kill(&self, _caller: &dyn EntityBase) {
        self.vehicle.kill();
    }

    fn interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        let entity = &self.vehicle.entity;
        match &self.kind {
            MinecartKind::Chest(minecart) => {
                minecart.interact(entity, player);
                true
            }
            MinecartKind::CommandBlock(_) => CommandBlockMinecart::interact(player),
            MinecartKind::Furnace(minecart) => minecart.interact(entity, player, item_stack),
            MinecartKind::Hopper(minecart) => {
                minecart.interact(entity, player);
                true
            }
            MinecartKind::Rideable(_) => RideableMinecart::interact(entity, player),
            // Flint and steel can't light a TNT cart (MC-108558).
            MinecartKind::Spawner(_) | MinecartKind::Tnt(_) => false,
        }
    }

    /// Vanilla `AbstractMinecart.move`.
    fn move_by(&self, caller: &dyn EntityBase, mover: MoverType, motion: Vector3<f64>) {
        self.move_cart(caller, mover, motion);
    }

    /// Vanilla `AbstractMinecart.getKnownMovement`.
    fn known_movement(&self) -> Vector3<f64> {
        let velocity = self.vehicle.entity.velocity.load();
        match self.behavior {
            MinecartBehavior::Old => old_behavior::known_movement(velocity),
            MinecartBehavior::New(_) => velocity,
        }
    }

    fn ignored_block_collisions(&self) -> Option<(BlockPos, Option<BlockPos>)> {
        self.behavior.new_behavior()?;
        self.ignored_collisions()
    }

    fn take_minecart_lerp_steps(&self, teleport_epoch: u64) -> Option<Vec<MinecartStep>> {
        self.behavior
            .new_behavior()
            .map(|behavior| behavior.take_steps(teleport_epoch))
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use pumpkin_util::text::TextComponent;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chained_cart_keeps_the_disconnected_igniter() -> TestResult {
        use crate::world::vehicle_tests::{java_rider, vehicle_world};
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (player, _peer) = java_rider(&server, &world, "Igniter")?;
        let pos = Vector3::new(8.5, 64.0, 8.5);
        player.get_entity().set_pos(pos.add_raw(12.0, 0.0, 0.0));
        let chunk = pumpkin_world::chunk::ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(8, 63, 8, pumpkin_data::Block::STONE.default_state.id);
        world
            .level
            .loaded_chunks
            .insert(pumpkin_util::math::vector2::Vector2::new(0, 0), chunk);
        let first = Arc::new(AbstractMinecart::new(world.clone(), pos, MinecartType::Tnt));
        let next = Arc::new(AbstractMinecart::new(
            world.clone(),
            pos.add_raw(1.0, 0.0, 0.0),
            MinecartType::Tnt,
        ));
        assert!(world.spawn_entity(first.clone()));
        assert!(world.spawn_entity(next.clone()));
        let (MinecartKind::Tnt(a), MinecartKind::Tnt(b)) = (&first.kind, &next.kind) else {
            return Err("Missing TNT carts".into());
        };
        assert!(first.damage_with_context(
            first.as_ref(),
            1.0,
            DamageType::IN_FIRE,
            None,
            None,
            Some(player.as_ref())
        ));
        let id = player.gameprofile.id;
        player.remove().await;
        drop(player);
        assert!(world.get_player_by_uuid(id).is_none());
        assert!(a.ignition_source().is_some());
        a.set_fuse(0);
        a.tick(first.as_ref());
        assert!(first.get_entity().is_removed());
        assert!(
            b.is_primed(),
            "damage {}, removed {}",
            next.vehicle.get_damage(),
            next.get_entity().is_removed()
        );
        assert_eq!(
            b.ignition_source()
                .map(|owner| owner.get_entity().entity_uuid),
            Some(id)
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn hopper_suction_preserves_debited_source_until_destination_accepts() -> TestResult {
        use std::{sync::PoisonError, time::Duration};
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let pos = Vector3::new(15.9, 64.0, 8.5);
        let hopper = Arc::new(AbstractMinecart::new(
            world.clone(),
            pos,
            MinecartType::Hopper,
        ));
        let chest = Arc::new(AbstractMinecart::new(
            world.clone(),
            pos.add_raw(0.2, 1.5, 0.0),
            MinecartType::Chest,
        ));
        let source_chunk = world
            .level
            .get_entity_chunk(chest.get_entity().chunk_pos.load())
            .await;
        let dest_chunk = world
            .level
            .get_entity_chunk(hopper.get_entity().chunk_pos.load())
            .await;
        assert!(world.activate_entity_chunk(&source_chunk).is_some());
        assert!(world.activate_entity_chunk(&dest_chunk).is_some());
        world.spawn_entity_non_save(chest.clone());
        world.spawn_entity_non_save(hopper.clone());
        let source = chest.container().ok_or("missing source")?;
        source.set_stack(0, ItemStack::new(1, &Item::DIAMOND));

        world.save_for_shutdown().await?;
        let saved_cargo = || {
            let records = source_chunk
                .data
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            records.first()?.get_list("Items").map(<[_]>::to_vec)
        };
        let original = saved_cargo().ok_or("missing source items")?;
        assert_eq!(original.len(), 1);

        // Hold the destination while the real suction path debits the chest.
        let destination = hopper.container().ok_or("missing hopper")?.clone();
        let (entered, paused) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            let mut entered = Some(entered);
            destination.update_stack(0, &mut |_| {
                if let Some(tx) = entered.take() {
                    let _ = tx.send(());
                }
                wait.recv_timeout(Duration::from_secs(30)).is_ok()
            })
        });
        paused.await?;
        let cart = hopper.clone();
        let pickup = tokio::task::spawn_blocking(move || cart.tick_subclass());
        tokio::time::timeout(Duration::from_secs(5), async {
            while !source.is_empty() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await?;
        let save = world.save_for_shutdown().await;
        release.send(())?;
        assert!(blocker.await?);
        pickup.await?;
        assert!(save.is_err());
        assert_eq!(saved_cargo().as_ref(), Some(&original));
        assert_eq!(
            hopper
                .container()
                .ok_or("missing hopper")?
                .get_stack(0)
                .item_count,
            1
        );
        world.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn hopper_minecart_leaves_loot_deferred_for_rejected_furnace_fuel() -> TestResult {
        use crate::block::entities::furnace::FurnaceBlockEntity;
        use pumpkin_data::Block;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(8, 65, 8, Block::FURNACE.default_state.id);
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
        let furnace = Arc::new(FurnaceBlockEntity::new(BlockPos::new(8, 65, 8)));
        world.add_block_entity(furnace.clone());
        let cart = AbstractMinecart::new(
            world.clone(),
            Vector3::new(8.5, 64.0, 8.5),
            MinecartType::Hopper,
        );
        let inventory = cart.container().ok_or("Missing hopper inventory")?;
        let mut loot = NbtCompound::new();
        loot.put_string("LootTable", "minecraft:blocks/cobblestone".into());
        inventory.read_nbt(&loot);

        furnace.set_stack(1, ItemStack::new(1, &Item::COAL));
        cart.tick_subclass();
        assert_eq!(furnace.get_stack(1).item, &Item::COAL);
        assert!(inventory.has_loot_table());
        furnace.set_stack(1, ItemStack::new(1, &Item::BUCKET));
        cart.tick_subclass();
        assert!(furnace.get_stack(1).is_empty());
        assert_eq!(inventory.count(&Item::COBBLESTONE), 1);
        assert_eq!(inventory.count(&Item::BUCKET), 1);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hopper_minecart_rechecks_the_cart_after_a_jukebox_debit() -> TestResult {
        use crate::block::entities::jukebox::JukeboxBlockEntity;
        use crate::plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            api::events::world::generic_game::GenericGameEvent,
        };
        use pumpkin_data::{Block, game_event::GameEvent};
        use pumpkin_inventory::Clearable;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;

        struct MoveCart(Arc<AbstractMinecart>, BlockPos);
        impl EventRwHandler<GenericGameEvent> for MoveCart {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut GenericGameEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.event_key == GameEvent::BlockChange.name()
                        && event.position == self.1.to_centered_f64()
                    {
                        self.0.get_entity().set_pos(Vector3::new(10.5, 64.0, 8.5));
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = crate::world::vehicle_tests::vehicle_world(&folder).await?;
        let pos = BlockPos::new(8, 65, 8);
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(8, 65, 8, Block::JUKEBOX.default_state.id);
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
        let jukebox = Arc::new(JukeboxBlockEntity::new(pos));
        world.add_block_entity(jukebox.clone());
        jukebox.set_the_item(&world, ItemStack::new(1, &Item::MUSIC_DISC_13));
        let origin = Vector3::new(8.5, 64.0, 8.5);
        let cart = Arc::new(AbstractMinecart::new(
            world.clone(),
            origin,
            MinecartType::Hopper,
        ));
        assert!(world.spawn_entity(cart.clone()));
        let inventory = cart.container().ok_or("Missing hopper inventory")?;
        server
            .plugin_manager
            .register_blocking::<GenericGameEvent, _>(
                Arc::new(MoveCart(cart.clone(), pos)),
                EventPriority::Normal,
                None,
            );

        // The jukebox reads destination slots before it stops playing.
        let mut loot = NbtCompound::new();
        loot.put_string("LootTable", "minecraft:chests/abandoned_mineshaft".into());
        loot.put_long("LootTableSeed", 1234);
        inventory.read_nbt(&loot);
        cart.tick_subclass();
        assert!(!inventory.has_loot_table());
        assert!((0..inventory.size()).all(|slot| !inventory.get_stack(slot).is_empty()));
        assert_eq!(cart.get_entity().pos.load(), origin);
        assert!(jukebox.is_playing());

        inventory.clear();
        cart.tick_subclass();
        assert_ne!(cart.get_entity().pos.load(), origin);
        assert!(inventory.is_empty());
        assert_eq!(jukebox.get_the_item().item, &Item::MUSIC_DISC_13);
        assert!(jukebox.is_playing());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn loaded_record_stack_is_limited_in_the_first_empty_slot() -> TestResult {
        use crate::block::entities::{
            BlockEntity, hopper::HopperBlockEntity, jukebox::JukeboxBlockEntity,
        };
        use pumpkin_data::Block;
        use pumpkin_world::chunk::ChunkData;
        let folder = tempfile::tempdir()?;
        let (_server, world) = crate::world::vehicle_tests::vehicle_world(&folder).await?;
        let pos = BlockPos::new(8, 65, 8);
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(8, 65, 8, Block::JUKEBOX.default_state.id);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), chunk);
        let mut saved = NbtCompound::new();
        saved.put_compound(
            "RecordItem",
            ItemStack::new(3, &Item::MUSIC_DISC_13)
                .to_nbt()
                .ok_or("missing discs")?,
        );
        saved.put_long("ticks_since_song_started", 13);
        let jukebox = Arc::new(JukeboxBlockEntity::from_nbt(&saved, pos));
        world.add_block_entity(jukebox.clone());
        assert_eq!(jukebox.get_the_item().item_count, 3);
        assert!(jukebox.is_playing());
        let cart = AbstractMinecart::new(
            world.clone(),
            Vector3::new(8.5, 64.0, 8.5),
            MinecartType::Hopper,
        );
        let inventory = cart.container().ok_or("missing hopper")?;
        let take = || {
            HopperBlockEntity::try_take_from_source(inventory.as_ref(), jukebox.as_ref())
                .map_err(|_| "record could not be restored")
        };
        assert!(take()?);
        assert_eq!(inventory.get_stack(0).item, &Item::MUSIC_DISC_13);
        assert_eq!(inventory.get_stack(0).item_count, 1);
        assert!((1..inventory.size()).all(|slot| inventory.get_stack(slot).is_empty()));
        assert!(jukebox.get_the_item().is_empty());
        assert!(!jukebox.is_playing());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn hopper_minecart_resolves_its_own_loot_only_on_an_offer() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mut loot = NbtCompound::new();
        loot.put_string("LootTable", "minecraft:blocks/cobblestone".into());
        for (x, from_cart) in [(4.5, true), (8.5, false)] {
            let pos = Vector3::new(x, 64.0, 8.5);
            let hopper = AbstractMinecart::new(world.clone(), pos, MinecartType::Hopper);
            let inventory = hopper.container().ok_or("Missing hopper inventory")?;
            inventory.read_nbt(&loot);
            let source = Arc::new(AbstractMinecart::new(
                world.clone(),
                pos.add_raw(0.0, 1.5, 0.0),
                MinecartType::Chest,
            ));
            if from_cart {
                assert!(world.spawn_entity(source.clone()));
            }
            hopper.tick_subclass();
            assert!(inventory.has_loot_table());

            let stack = ItemStack::new(1, &Item::APPLE);
            if from_cart {
                let chest = source.container().ok_or("Missing source inventory")?;
                chest.set_stack(0, stack);
                hopper.tick_subclass();
                assert!(chest.is_empty());
            } else {
                world.spawn_item_at(pos.add_raw(0.0, 1.0, 0.0), stack);
                hopper.tick_subclass();
            }
            let mut saved = NbtCompound::new();
            inventory.write_nbt(&mut saved);
            assert!(saved.get_string("LootTable").is_none());
            let restored = MinecartInventory::new(5);
            restored.read_nbt(&saved);
            assert_eq!(restored.count(&Item::COBBLESTONE), 1);
            assert_eq!(restored.count(&Item::APPLE), 1);
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn retired_hopper_minecart_does_not_open_source_loot() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let hopper = AbstractMinecart::new(world.clone(), pos, MinecartType::Hopper);
        let source = Arc::new(AbstractMinecart::new(
            world.clone(),
            pos.add_raw(0.0, 1.5, 0.0),
            MinecartType::Chest,
        ));
        let chest = source.container().ok_or("Missing source inventory")?;
        let mut loot = NbtCompound::new();
        loot.put_string("LootTable", "minecraft:chests/abandoned_mineshaft".into());
        loot.put_long("LootTableSeed", 1234);
        chest.read_nbt(&loot);
        assert!(world.spawn_entity(source.clone()));

        let inventory = hopper.container().ok_or("Missing hopper inventory")?;
        let mut saved = NbtCompound::new();
        inventory.write_nbt(&mut saved);
        inventory
            .lock_saved_cargo(&saved)
            .ok_or("Busy hopper")?
            .retire();
        hopper.tick_subclass();
        assert!(chest.has_loot_table());

        let live = AbstractMinecart::new(world.clone(), pos, MinecartType::Hopper);
        live.tick_subclass();
        assert!(!chest.has_loot_table());
        assert!(!live.container().ok_or("Missing live inventory")?.is_empty());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn detector_rail_ignores_retired_minecart_cargo() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cart = AbstractMinecart::new(world.clone(), Vector3::default(), MinecartType::Chest);
        let inventory = cart.container().ok_or("Missing chest inventory")?;
        let mut loot = NbtCompound::new();
        loot.put_string("LootTable", "minecraft:chests/abandoned_mineshaft".into());
        loot.put_long("LootTableSeed", 1234);
        inventory.read_nbt(&loot);
        assert!(cart.container_signal().is_some_and(|signal| signal > 0));
        assert!(!inventory.has_loot_table());

        let mut saved = NbtCompound::new();
        inventory.write_nbt(&mut saved);
        inventory
            .lock_saved_cargo(&saved)
            .ok_or("Busy chest")?
            .retire();
        assert_eq!(cart.container_signal(), None);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn classic_minecart_counts_a_fall_once_after_block_contact() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cart = AbstractMinecart::new(
            world.clone(),
            Vector3::new(8.5, 80.0, 8.5),
            MinecartType::Tnt,
        );
        assert!(!cart.uses_experimental_movement());
        cart.move_entity(&cart, Vector3::new(0.0, -2.0, 0.0));
        assert_eq!(cart.get_entity().pos.load().y, 78.0);
        assert_eq!(cart.get_entity().fall_distance.load(), 2.0);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn powered_activator_ejects_a_vehicle_passenger_without_holding_the_mount_lock()
    -> TestResult {
        use crate::entity::passive::pig::PigEntity;
        use pumpkin_data::{Block, block_properties::PoweredRailLikeProperties};
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;
        use std::time::Duration;

        let folder = tempfile::tempdir()?;
        let (server, world) = crate::world::vehicle_tests::vehicle_world(&folder).await?;
        let chunk = ChunkData::empty_sync(0, 0);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), chunk.clone());
        let mut rail = PoweredRailLikeProperties::default(&Block::ACTIVATOR_RAIL);
        rail.powered = true;
        chunk.set_block_absolute_y(8, 64, 8, rail.to_state_id(&Block::ACTIVATOR_RAIL));
        chunk.set_block_absolute_y(8, 63, 7, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let cart = Arc::new(AbstractMinecart::new(
            world.clone(),
            pos,
            MinecartType::Rideable,
        ));
        let rider = PigEntity::new(Entity::new(world.clone(), pos, &EntityType::PIG));
        world.spawn_entity(cart.clone());
        world.spawn_entity(rider.clone());
        let cart_entity = cart.get_entity();
        let rider_entity = rider.get_entity();
        cart_entity.add_passenger(cart.clone(), rider.clone());
        assert!(cart_entity.has_passenger(rider_entity.entity_id));
        assert!(rider_entity.has_vehicle());

        let (finished, tick) = tokio::sync::oneshot::channel();
        let tick_cart = cart.clone();
        let thread = std::thread::spawn(move || {
            tick_cart.tick(tick_cart.as_ref(), &server);
            let _ = finished.send(());
        });
        tokio::time::timeout(Duration::from_secs(5), tick).await??;
        thread.join().map_err(|_| "Minecart tick panicked")?;

        assert!(!cart_entity.has_passenger(rider_entity.entity_id));
        assert!(!rider_entity.has_vehicle());
        assert_eq!(rider_entity.pos.load(), Vector3::new(8.5, 64.0, 7.5));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn command_block_minecart_nbt_and_activation_cooldown() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cart = AbstractMinecart::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            MinecartType::CommandBlock,
        );

        let mut nbt = NbtCompound::new();
        nbt.put_string("Command", "Searge".to_string());
        nbt.put_bool("TrackOutput", true);
        nbt.put_long("LastExecution", 12);
        cart.read_nbt_non_mut(&nbt);

        let Some(cb) = cart.command_block() else {
            return Err("expected CommandBlockMinecart".into());
        };
        assert_eq!(cb.get_command(), "Searge");
        assert_eq!(cb.get_success_count(), 0);

        // Fewer than 4 ticks elapsed since `last_activated` (0): must not activate.
        for _ in 0..3 {
            cb.step_tick();
            cb.activate(&cart.vehicle.entity);
        }
        assert_eq!(cb.get_success_count(), 0);

        // Tick 4 reaches ACTIVATION_DELAY (4) and triggers the command.
        cb.step_tick();
        cb.activate(&cart.vehicle.entity);
        assert_eq!(cb.get_success_count(), 1);
        assert_eq!(
            cb.get_last_output_or_empty(),
            TextComponent::text("#itzlipofutzli")
        );

        let mut saved = NbtCompound::new();
        cart.write_nbt(&mut saved);
        assert_eq!(saved.get_string("Command"), Some("Searge"));
        assert_eq!(saved.get_int("SuccessCount"), Some(1));
        assert_eq!(saved.get_bool("TrackOutput"), Some(true));
        assert!(saved.get("LastOutput").is_some());

        // Setting TrackOutput=false clears LastOutput on load and omits it on save.
        let mut no_track = saved.clone();
        no_track.put_bool("TrackOutput", false);
        cart.read_nbt_non_mut(&no_track);
        let mut saved_no_track = NbtCompound::new();
        cart.write_nbt(&mut saved_no_track);
        assert!(saved_no_track.get("LastOutput").is_none());

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn spawner_minecart_nbt_roundtrip() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cart = AbstractMinecart::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            MinecartType::Spawner,
        );

        let mut spawn_entity = NbtCompound::new();
        spawn_entity.put_string("id", "minecraft:magma_cube".to_string());
        spawn_entity.put_int("Size", 2);
        let mut spawn_data = NbtCompound::new();
        spawn_data.put_compound("entity", spawn_entity);

        let mut nbt = NbtCompound::new();
        nbt.put_short("Delay", 45);
        nbt.put_short("MinSpawnDelay", 100);
        nbt.put_short("MaxSpawnDelay", 300);
        nbt.put_short("SpawnCount", 2);
        nbt.put_short("SpawnRange", 3);
        nbt.put_short("MaxNearbyEntities", 5);
        nbt.put_short("RequiredPlayerRange", 12);
        nbt.put_compound("SpawnData", spawn_data);

        cart.read_nbt_non_mut(&nbt);

        let mut saved = NbtCompound::new();
        cart.write_nbt(&mut saved);
        assert_eq!(saved.get_short("Delay"), Some(45));
        assert_eq!(saved.get_short("MinSpawnDelay"), Some(100));
        assert_eq!(saved.get_short("MaxSpawnDelay"), Some(300));
        assert_eq!(saved.get_short("SpawnCount"), Some(2));
        assert_eq!(saved.get_short("SpawnRange"), Some(3));
        assert_eq!(saved.get_short("MaxNearbyEntities"), Some(5));
        assert_eq!(saved.get_short("RequiredPlayerRange"), Some(12));
        assert_eq!(
            saved.get_compound("SpawnData"),
            nbt.get_compound("SpawnData")
        );

        world.level.shutdown().await;
        Ok(())
    }
}
