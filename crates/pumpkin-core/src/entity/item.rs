use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::entity::player::statistics::StatisticCategory;
use crate::server::Server;
use crate::world::World;
use core::f32;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component_impl::{BundleContentsImpl, ContainerImpl};
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::Taggable;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::client::CAddItemActor;
use pumpkin_protocol::bedrock::network_item::ItemStackWrapper;
use pumpkin_protocol::bedrock::server::actor_event::{ActorEventID, SActorEvent};
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::codec::var_long::VarLong;
use pumpkin_protocol::codec::var_ulong::VarULong;
use pumpkin_protocol::java::client::play::{CSetEntityMetadata, Metadata};
use pumpkin_util::math::atomic_f32::AtomicF32;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use std::sync::atomic::Ordering::{AcqRel, Relaxed};

use std::sync::{
    Arc, Mutex,
    atomic::{
        AtomicBool, AtomicI32, AtomicU64,
        Ordering::{self},
    },
};

use super::{Entity, EntityBase, living::LivingEntity, player::Player};
use crate::block::blocks::bubble_column::SURFACE_UPWARD_ACCELERATION;
use crate::world::entity_islands::{self, AuditedReach};

pub struct ItemEntity {
    entity: Entity,
    /// Vanilla `ItemEntity.age`, NBT `Age` as a short.
    item_age: AtomicI32,
    thrower: crossbeam::atomic::AtomicCell<Option<uuid::Uuid>>,
    // These cannot be atomic values because we mutate their state based on what they are; we run
    // into the ABA problem
    item_stack: Mutex<ItemStack>,
    /// Vanilla `ItemEntity.pickupDelay`, NBT `PickupDelay` as a short.
    pickup_delay: AtomicI32,
    health: AtomicF32,
    merge_reserved: AtomicBool,
    /// World `block_change_gen` when this item settled into a verified resting state,
    /// or `u64::MAX` when active/unverified.
    resting_block_gen: AtomicU64,
}

struct ItemMergeReservation<'a> {
    low: &'a AtomicBool,
    high: &'a AtomicBool,
}

impl<'a> ItemMergeReservation<'a> {
    fn acquire(low: &'a ItemEntity, high: &'a ItemEntity) -> Option<Self> {
        if std::ptr::eq(low, high)
            || low
                .merge_reserved
                .compare_exchange(false, true, AcqRel, Ordering::Acquire)
                .is_err()
        {
            return None;
        }

        if high
            .merge_reserved
            .compare_exchange(false, true, AcqRel, Ordering::Acquire)
            .is_err()
        {
            low.merge_reserved.store(false, Ordering::Release);
            return None;
        }

        Some(Self {
            low: &low.merge_reserved,
            high: &high.merge_reserved,
        })
    }
}

impl Drop for ItemMergeReservation<'_> {
    fn drop(&mut self) {
        self.high.store(false, Ordering::Release);
        self.low.store(false, Ordering::Release);
    }
}

/// Vanilla `ItemEntity.LIFETIME`.
const LIFETIME: i32 = 6000; // 5 minutes in ticks
/// Vanilla `ItemEntity.INFINITE_PICKUP_DELAY`.
const INFINITE_PICKUP_DELAY: i32 = 32767;
/// Vanilla `ItemEntity.INFINITE_LIFETIME`.
const INFINITE_LIFETIME: i32 = -32768;
/// Vanilla `ItemEntity.merge(to, from, 64)`: cap on top of `getMaxStackSize`.
const MERGE_MAX_COUNT: u8 = 64;

/// Horizontal search distance of `mergeWithNeighbours`.
const MERGE_DISTANCE: f64 = 0.5;

impl ItemEntity {
    pub const DEFAULT_PICKUP_DELAY: u8 = 10;

    pub fn new(entity: Entity, item_stack: ItemStack) -> Self {
        // TODO: vanilla rolls velocity and yaw from the entity `random`; not seed-reproducible.
        entity.velocity.store(Vector3::new(
            rand::random::<f64>().mul_add(0.2, -0.1),
            0.2,
            rand::random::<f64>().mul_add(0.2, -0.1),
        ));
        entity.yaw.store(rand::random::<f32>() * 360.0);
        Self::update_fire_immune(&entity, &item_stack);

        Self {
            entity,
            item_stack: Mutex::new(item_stack),
            item_age: AtomicI32::new(0),
            thrower: crossbeam::atomic::AtomicCell::new(None),
            pickup_delay: AtomicI32::new(i32::from(Self::DEFAULT_PICKUP_DELAY)),
            health: AtomicF32::new(5.0),
            merge_reserved: AtomicBool::new(false),
            resting_block_gen: AtomicU64::new(u64::MAX),
        }
    }

    pub fn new_with_velocity(
        entity: Entity,
        item_stack: ItemStack,
        velocity: Vector3<f64>,
        pickup_delay: u8,
    ) -> Self {
        entity.velocity.store(velocity);
        // TODO: vanilla rolls yaw from the entity `random`; same odds, not seed-reproducible.
        entity.yaw.store(rand::random::<f32>() * 360.0);
        Self::update_fire_immune(&entity, &item_stack);

        Self {
            entity,
            item_stack: Mutex::new(item_stack),
            item_age: AtomicI32::new(0),
            thrower: crossbeam::atomic::AtomicCell::new(None),
            pickup_delay: AtomicI32::new(i32::from(pickup_delay)),
            health: AtomicF32::new(5.0),
            merge_reserved: AtomicBool::new(false),
            resting_block_gen: AtomicU64::new(u64::MAX),
        }
    }

    /// Creates an `ItemEntity` for restoring from NBT without random velocity.
    /// The velocity and position will be set by `Entity::read_nbt_non_mut`.
    pub fn new_empty(entity: Entity) -> Self {
        Self {
            entity,
            item_stack: Mutex::new(ItemStack::new(1, &pumpkin_data::item::Item::AIR)),
            item_age: AtomicI32::new(0),
            thrower: crossbeam::atomic::AtomicCell::new(None),
            pickup_delay: AtomicI32::new(0),
            health: AtomicF32::new(5.0),
            merge_reserved: AtomicBool::new(false),
            resting_block_gen: AtomicU64::new(u64::MAX),
        }
    }

    pub const fn get_item_stack(&self) -> &Mutex<ItemStack> {
        &self.item_stack
    }

    pub fn set_thrower(&self, uuid: uuid::Uuid) {
        self.thrower.store(Some(uuid));
    }

    pub fn get_thrower(&self) -> Option<uuid::Uuid> {
        self.thrower.load()
    }

    pub fn get_pickup_delay(&self) -> u8 {
        self.pickup_delay
            .load(Ordering::Relaxed)
            .clamp(0, i32::from(u8::MAX)) as u8
    }

    pub fn set_pickup_delay(&self, pickup_delay: u8) {
        self.pickup_delay
            .store(i32::from(pickup_delay), Ordering::Relaxed);
    }

    pub const fn get_entity(&self) -> &Entity {
        &self.entity
    }

    /// Vanilla `HopperBlockEntity.addItem(Container, ItemEntity)`, locked throughout. True once the whole stack moved.
    pub fn insert_into(&self, insert: impl FnOnce(ItemStack) -> ItemStack) -> bool {
        let mut stack = self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // TODO: vanilla reports an empty stack as moved (`addItem` returns EMPTY) and discards the entity.
        if stack.is_empty() || self.entity.removed.load(Ordering::SeqCst) {
            return false;
        }
        let rest = insert(stack.clone()).item_count;
        let changed = rest != stack.item_count;
        stack.set_count(rest);
        drop(stack);

        if rest == 0 {
            self.entity.remove();
            true
        } else {
            if changed {
                self.on_count_changed();
            }
            false
        }
    }

    /// Vanilla `ItemEntity.fireImmune`, cached since the item only changes on load.
    fn update_fire_immune(entity: &Entity, stack: &ItemStack) {
        entity.fire_immune.store(
            !stack.can_be_hurt_by(DamageType::IN_FIRE),
            Ordering::Relaxed,
        );
    }

    /// Vanilla `ItemEntity.areMergable`.
    #[must_use]
    pub fn are_mergeable(stack: &ItemStack, other: &ItemStack) -> bool {
        u16::from(stack.item_count) + u16::from(other.item_count)
            <= u16::from(other.get_max_stack_size())
            && stack.are_items_and_components_equal(other)
    }

    /// Vanilla `ItemEntity.merge`: moves `min(min(max stack, max_count) - to.count, from.count)`.
    ///
    /// Not clamped at zero: a `to` above the limit is cut back and the excess goes into `from`.
    pub fn merge(to: &mut ItemStack, from: &mut ItemStack, max_count: u8) {
        let limit = i16::from(to.get_max_stack_size().min(max_count));
        let delta = (limit - i16::from(to.item_count)).min(i16::from(from.item_count));
        to.item_count = (i16::from(to.item_count) + delta).clamp(0, i16::from(u8::MAX)) as u8;
        from.item_count = (i16::from(from.item_count) - delta).clamp(0, i16::from(u8::MAX)) as u8;
    }

    /// Vanilla `ItemEntity.isMergable`.
    fn is_mergeable(&self) -> bool {
        let age = self.item_age.load(Ordering::Relaxed);
        if self.entity.removed.load(Ordering::SeqCst)
            || self.pickup_delay.load(Ordering::Relaxed) == INFINITE_PICKUP_DELAY
            || age == INFINITE_LIFETIME
            || age >= LIFETIME
        {
            return false;
        }
        // Blocking is safe here, a skipped check would delay the merge by up to 40 ticks.
        let item_stack = self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        item_stack.item_count < item_stack.get_max_stack_size()
    }

    /// Vanilla `ItemEntity.mergeWithNeighbours`.
    fn merge_with_neighbours(&self) {
        if !self.is_mergeable() {
            return;
        }

        let bounding_box =
            self.entity
                .bounding_box
                .load()
                .expand(MERGE_DISTANCE, 0.0, MERGE_DISTANCE);
        let world = self.entity.world.load();
        world.visit_entities_at_box(&bounding_box, |other| {
            let Some(item) = other.get_item_entity() else {
                return std::ops::ControlFlow::Continue(());
            };
            if item.entity.entity_id == self.entity.entity_id || !item.is_mergeable() {
                return std::ops::ControlFlow::Continue(());
            }

            self.try_merge_with(item);
            if self.entity.removed.load(Ordering::SeqCst) {
                std::ops::ControlFlow::Break(())
            } else {
                std::ops::ControlFlow::Continue(())
            }
        });
    }

    #[expect(clippy::too_many_lines)]
    fn try_merge_with(&self, other: &Self) {
        // Always lock in entity_id order to prevent deadlock when two
        // items try to merge with each other concurrently.
        let (low, high) = if self.entity.entity_id < other.entity.entity_id {
            (self, other)
        } else {
            (other, self)
        };
        let Some(_reservation) = ItemMergeReservation::acquire(low, high) else {
            return;
        };

        let (expected_low, expected_high, target_is_self) = {
            let low_stack = low
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let high_stack = high
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (self_stack, other_stack) = if self.entity.entity_id < other.entity.entity_id {
                (&*low_stack, &*high_stack)
            } else {
                (&*high_stack, &*low_stack)
            };

            if !Self::are_mergeable(self_stack, other_stack) {
                return;
            }

            (
                low_stack.clone(),
                high_stack.clone(),
                other_stack.item_count < self_stack.item_count,
            )
        };
        let (target, source) = if target_is_self {
            (self, other)
        } else {
            (other, self)
        };
        if self.entity.removed.load(Ordering::SeqCst) || other.entity.removed.load(Ordering::SeqCst)
        {
            return;
        }

        let cancelled = self.entity.world.load().cancelled_by_plugin(|| {
            crate::plugin::api::events::entity::item_merge::ItemMergeEvent::new(
                target.entity.entity_id,
                source.entity.entity_id,
            )
        });
        if cancelled
            || self.entity.removed.load(Ordering::SeqCst)
            || other.entity.removed.load(Ordering::SeqCst)
        {
            return;
        }

        let low_stack = low
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let high_stack = high
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if low_stack.uid != expected_low.uid
            || !low_stack.are_equal(&expected_low)
            || high_stack.uid != expected_high.uid
            || !high_stack.are_equal(&expected_high)
            || self.entity.removed.load(Ordering::SeqCst)
            || other.entity.removed.load(Ordering::SeqCst)
        {
            return;
        }

        let (self_stack, other_stack) = if self.entity.entity_id < other.entity.entity_id {
            (low_stack, high_stack)
        } else {
            (high_stack, low_stack)
        };
        if !Self::are_mergeable(&self_stack, &other_stack)
            || (other_stack.item_count < self_stack.item_count) != target_is_self
        {
            return;
        }
        let (mut stack1, mut stack2) = if target_is_self {
            (self_stack, other_stack)
        } else {
            (other_stack, self_stack)
        };

        Self::merge(&mut stack1, &mut stack2, MERGE_MAX_COUNT);
        let source_empty = stack2.is_empty();
        drop(stack1);
        drop(stack2);

        // Vanilla `ItemEntity.merge`: keep the larger delay and the younger age.
        target.pickup_delay.fetch_max(
            source.pickup_delay.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );
        target
            .item_age
            .fetch_min(source.item_age.load(Ordering::Relaxed), Ordering::Relaxed);

        target.on_count_changed();
        if source_empty {
            source.entity.remove();
        } else {
            source.on_count_changed();
        }
    }

    /// Vanilla `Item.onDestroyed`: containers (`BlockItem`, e.g. shulker boxes and bundles
    /// spill their contents where the item died, whatever the damage type was).
    fn on_destroyed(&self, world: &Arc<World>) {
        let contents = {
            let mut stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // in a parallel batch -> the player already has the contents.
            if stack.is_empty() {
                return;
            }
            // Claims the item -> a pickup waiting on the lock sees an empty stack.
            stack.set_count(0);
            let mut contents = Vec::new();
            if let Some(container) = stack.get_data_component::<ContainerImpl>()
                && !container.items.is_empty()
            {
                contents.extend(container.items.iter().map(|(_, item)| item.clone()));
                stack.set_data_component(ContainerImpl { items: Vec::new() });
            }
            if let Some(bundle) = stack.get_data_component::<BundleContentsImpl>()
                && !bundle.items.is_empty()
            {
                contents.extend(bundle.items.iter().cloned());
                stack.set_data_component(BundleContentsImpl::EMPTY);
            }
            contents
        };

        // no pickup delay.
        let pos = self.entity.pos.load();
        for item in contents.into_iter().filter(|item| !item.is_empty()) {
            let spilled = Self::new(Entity::new(world.clone(), pos, &EntityType::ITEM), item);
            spilled.set_pickup_delay(0);
            world.spawn_entity(Arc::new(spilled));
        }
    }

    /// Resends the stack after its count changed. Bedrock item actors ignore the `ITEM`
    /// metadata, so they get the count as `UpdateStackSize`
    pub(crate) fn on_count_changed(&self) {
        self.init_data_tracker();

        let count = self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .item_count;
        let packet = SActorEvent {
            target_runtime_id: VarULong(self.entity.entity_id as u64),
            event_id: ActorEventID::UpdateStackSize,
            data: VarInt(i32::from(count)),
            fire_at_position: None,
        };
        self.entity
            .world
            .load()
            .send_to_tracking_players_bedrock(&self.entity, &packet);
    }

    fn decrement_pickup_delay(&self) {
        // Vanilla: decrement when `pickupDelay > 0 && pickupDelay != INFINITE_PICKUP_DELAY`.
        // Atomic, a merge raising the delay concurrently must not be overwritten.
        let _ = self
            .pickup_delay
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |delay| {
                (delay > 0 && delay != INFINITE_PICKUP_DELAY).then_some(delay - 1)
            });
    }

    fn apply_fluid_drag_or_gravity(&self, mut velo: Vector3<f64>) -> Vector3<f64> {
        let entity = &self.entity;

        if entity.touching_water.load(Relaxed) && entity.water_height.load() > 0.1 {
            velo.x *= 0.99;
            velo.z *= 0.99;
            if velo.y < 0.06 {
                velo.y += 5.0e-4;
            }
        } else if entity.touching_lava.load(Relaxed) && entity.lava_height.load() > 0.1 {
            velo.x *= 0.95;
            velo.z *= 0.95;
            if velo.y < 0.06 {
                velo.y += 5.0e-4;
            }
        } else {
            velo.y -= <Self as EntityBase>::get_gravity(self);
        }

        velo
    }

    fn update_no_physics_and_push_out(&self) {
        let entity = &self.entity;
        let pos = entity.pos.load();
        let bounding_box = entity.bounding_box.load();

        let no_physics = !entity
            .world
            .load()
            .is_space_empty(bounding_box.expand(-1.0e-7, -1.0e-7, -1.0e-7));

        entity.no_physics.store(no_physics, Ordering::Relaxed);

        if no_physics {
            entity.push_out_of_blocks(Vector3::new(
                pos.x,
                f64::midpoint(bounding_box.min.y, bounding_box.max.y),
                pos.z,
            ));
        }
    }

    /// a resting item only moves every 4th `tickCount`, offset by its id.
    fn should_tick_move(&self, move_velo: Vector3<f64>) -> bool {
        let entity = &self.entity;

        !entity.on_ground.load(Relaxed)
            || move_velo.horizontal_length_squared() > 1.0e-5
            || entity
                .tick_count
                .load(Ordering::Relaxed)
                .wrapping_add(entity.entity_id)
                % 4
                == 0
    }

    fn move_and_apply_friction(&self, caller: &dyn EntityBase, move_velo: Vector3<f64>) {
        let entity = &self.entity;

        entity.move_entity(caller, move_velo);
        entity.tick_block_collisions(caller);

        // air drag
        let air_drag = 0.98;
        let mut friction = air_drag;
        let on_ground = entity.on_ground.load(Relaxed);

        let mut velo = entity.velocity.load();
        if on_ground {
            let block_affecting_velo = entity.get_block_with_y_offset(0.999_999).1;
            friction *= f64::from(block_affecting_velo.slipperiness);
        }

        velo = velo.multiply(friction, air_drag, friction);

        // a landing item bounces back up with half its speed
        if on_ground && velo.y < 0.0 {
            velo.y *= -0.5;
        }
        if on_ground && velo.y.abs() <= 0.0 && velo.horizontal_length_squared() < 1.0e-12 {
            velo.x = 0.0;
            velo.z = 0.0;
        }

        entity.velocity.store(velo);
    }

    #[inline]
    fn can_rest(&self, world: &World) -> bool {
        let entity = &self.entity;
        let pos = entity.pos.load();
        entity.on_ground.load(Relaxed)
            && !entity.no_physics.load(Relaxed)
            && !entity.first_tick.load(Relaxed)
            && entity.velocity.load() == Vector3::default()
            && pos == entity.last_pos.load()
            && entity.yaw.load().to_bits() == entity.last_yaw.load().to_bits()
            && !entity.touching_water.load(Relaxed)
            && !entity.touching_lava.load(Relaxed)
            && !entity.is_in_powder_snow.load(Relaxed)
            && !entity.was_in_powder_snow.load(Relaxed)
            && entity.fire_ticks.load(Relaxed) <= 0
            && !entity.has_visual_fire.load(Relaxed)
            && (entity.flags.load(Relaxed) & 1) == 0
            && !entity.has_portal_manager.load(Relaxed)
            && entity.portal_cooldown.load(Relaxed) == 0
            && entity.riding_cooldown.load(Relaxed) == 0
            && !entity.has_vehicle_flag.load(Relaxed)
            && !entity.has_passengers_flag.load(Relaxed)
            && entity.movement_multiplier.load() == Vector3::default()
            && pos.y >= f64::from(world.get_bottom_y()) - 64.0
            && world.collidable_entity_count.load(Relaxed) == 0
            && !entity.removed.load(Relaxed)
    }

    #[inline]
    fn is_resting(&self, world: &World) -> bool {
        self.resting_block_gen.load(Relaxed) == world.block_change_gen.load(Relaxed)
            && self.can_rest(world)
    }

    fn process_age_and_merge(&self) -> bool {
        let entity = &self.entity;

        // merge rate on `tickCount`: 2 while the item changes block cell, else 40.
        let moved =
            BlockPos::floored_v(entity.last_pos.load()) != BlockPos::floored_v(entity.pos.load());
        let rate = if moved { 2 } else { 40 };
        if entity.tick_count.load(Ordering::Relaxed) % rate == 0 {
            self.merge_with_neighbours();
            if entity.removed.load(Ordering::SeqCst) {
                return false;
            }
        }

        // Vanilla leaves `Age == -32768` alone. Other negatives (extended lifetime) count up to 6000.
        let age = self.item_age.load(Ordering::Relaxed);
        if age == INFINITE_LIFETIME {
            return true;
        }
        let age = self.item_age.fetch_add(1, Ordering::Relaxed) + 1;
        if age >= LIFETIME {
            let entity_id = entity.entity_id;
            let world = entity.world.load_full();
            if !world.cancelled_by_plugin(|| {
                crate::plugin::api::events::entity::item_despawn::ItemDespawnEvent::new(entity_id)
            }) && let Some(e) = world.get_entity_by_id(entity_id)
            {
                e.get_entity().remove();
            }
            return false;
        }

        true
    }

    /// Vanilla `ItemEntity.tick` `needsSync`: fluid contact or velocity change.
    fn mark_needs_sync(&self, caller: &dyn EntityBase, original_velo: Vector3<f64>, moved: bool) {
        let entity = &self.entity;

        // Vanilla runs `updateFluidInteraction` again here, but the fluid damage only
        // comes from the block effects, so it must not be applied a second time.
        // If the item did not move since `entity.tick()` and was not already in fluid,
        // its bounding box occupies the exact same dry blocks.
        let in_fluid = if moved
            || entity.touching_water.load(Ordering::Relaxed)
            || entity.touching_lava.load(Ordering::Relaxed)
        {
            !entity.update_fluid_interaction(caller).is_empty()
        } else {
            false
        };

        if in_fluid || entity.velocity.load().sub(&original_velo).length_squared() > 0.01 {
            entity.velocity_dirty.store(true, Ordering::SeqCst);
        }
    }
}

impl EntityBase for ItemEntity {
    fn dampens_vibrations(&self) -> bool {
        self.item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .item
            .has_tag(&pumpkin_data::tag::Item::MINECRAFT_DAMPENS_VIBRATIONS)
    }

    /// Vanilla `ItemEntity.getOwner`: the thrower.
    fn get_owner_entity(&self) -> Option<Arc<dyn EntityBase>> {
        let uuid = self.thrower.load()?;
        let world = self.entity.world.load();
        world.get_entity_by_uuid(uuid).or_else(|| {
            world
                .get_player_by_uuid(uuid)
                .map(|player| player as Arc<dyn EntityBase>)
        })
    }

    fn audited_reach(&self) -> Option<AuditedReach> {
        let entity = &self.entity;
        let world = entity.world.load();
        if self.is_resting(&world) {
            let next_tick = entity.tick_count.load(Relaxed).wrapping_add(1);
            let entities = if next_tick % 40 == 0 {
                MERGE_DISTANCE
            } else {
                -1.0
            };
            let y = entity.pos.load().y;
            return Some(AuditedReach {
                bounding_box: entity.bounding_box.load(),
                motion: (0.0, 0.0),
                entities,
                players: 0.0,
                block_reads: 1.0,
                route: None,
                changes_blocks: false,
                pushable: false,
                full_column_block_reads: false,
                global: self.item_tick.load().is_some_and(|hook| hook.applies(y))
                    || y < f64::from(ITEM_BELOW_MAX_Y.load(Relaxed)),
                links: entity_islands::links_of_simple(self),
            });
        }
        let pushes =
            super::MAX_PUSH_OUT_SPEED + super::max_fluid_push_speed(world.dimension.fast_lava);
        let velocity = entity.velocity.load();
        let horizontal = velocity.x.hypot(velocity.z) + pushes;
        let vertical = velocity.y.abs() + pushes + self.get_gravity() + SURFACE_UPWARD_ACCELERATION;
        let mut links = entity_islands::links_of_simple(self);
        // Entering water splashes, wherever the item ends up.
        if world.has_game_event_listeners.load(Relaxed) {
            let moved = entity
                .bounding_box
                .load()
                .expand(horizontal, vertical, horizontal);
            super::mob::game_event_listener_links(&world, false, &moved, &mut links);
        }
        let next_tick = entity.tick_count.load(Relaxed).wrapping_add(1);
        let on_ground = entity.on_ground.load(Relaxed);
        let moved_block =
            BlockPos::floored_v(entity.last_pos.load()) != BlockPos::floored_v(entity.pos.load());
        let will_merge = !on_ground
            || velocity.horizontal_length_squared() > 1.0e-5
            || moved_block
            || next_tick % 40 == 0;
        let entities = if will_merge || world.collidable_entity_count.load(Relaxed) > 0 {
            MERGE_DISTANCE
        } else {
            -1.0
        };
        let mut reach = AuditedReach {
            bounding_box: entity.bounding_box.load(),
            motion: (horizontal, vertical),
            entities,
            players: 0.0,
            block_reads: 2.0,
            route: None,
            changes_blocks: false,
            pushable: false,
            full_column_block_reads: false,
            global: false,
            links,
        };
        reach.scan_contact_blocks(&world);
        Some(reach)
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        let entity = &self.entity;
        if self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            entity.remove();
            return;
        }

        let world = entity.world.load();
        let block_gen = world.block_change_gen.load(Relaxed);
        if self.resting_block_gen.load(Relaxed) == block_gen && self.can_rest(&world) {
            self.decrement_pickup_delay();
            let _ = self.process_age_and_merge();
            return;
        }
        if self.resting_block_gen.load(Relaxed) != u64::MAX {
            self.resting_block_gen.store(u64::MAX, Relaxed);
        }

        // Vanilla `super.tick()`: `xo/yo/zo`, fluids, fire, portals and the void.
        entity.tick(caller, server);
        if entity.removed.load(Relaxed) {
            return;
        }

        self.decrement_pickup_delay();

        let original_velo = entity.velocity.load();
        entity
            .velocity
            .store(self.apply_fluid_drag_or_gravity(original_velo));

        self.update_no_physics_and_push_out();

        let move_velo = entity.velocity.load(); // In case push_out_of_blocks modifies it

        let moved = self.should_tick_move(move_velo);
        if moved {
            self.move_and_apply_friction(caller, move_velo);
        }

        if self.process_age_and_merge() {
            self.mark_needs_sync(caller, original_velo, moved);
            if moved
                && world.block_change_gen.load(Relaxed) == block_gen
                && self.can_rest(&world)
                && world
                    .is_box_pure_air(entity.bounding_box.load().expand(-1.0e-7, -1.0e-7, -1.0e-7))
            {
                self.resting_block_gen.store(block_gen, Relaxed);
            }
        }
    }

    fn teleport(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: Arc<World>,
    ) {
        self.resting_block_gen.store(u64::MAX, Relaxed);
        if let Some(transferred) = self
            .entity
            .teleport_and_return(position, yaw, pitch, &world)
        {
            if let Some(new_item) = transferred.cast_any().downcast_ref::<Self>() {
                new_item.merge_with_neighbours();
            }
        } else if Arc::ptr_eq(&self.entity.world.load(), &world) {
            self.merge_with_neighbours();
        }
    }

    fn init_data_tracker(&self) {
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::item::ITEM,
            ItemStackSerializer::from(
                self.item_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone(),
            ),
        );
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        // Vanilla `ItemEntity.hurtServer`.
        let entity = &self.entity;
        if entity.is_invulnerable_to(&damage_type, cause) {
            return false;
        }
        let world = entity.world.load_full();
        if !world.level_info.load().game_rules.mob_griefing
            && cause.is_some_and(|cause| cause.get_mob().is_some())
        {
            return false;
        }
        // E.g. netherite ignores fire, the nether star explosions.
        let can_be_hurt = self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .can_be_hurt_by(damage_type);
        if !can_be_hurt {
            return false;
        }

        let damage = match world.plugin_event(|| {
            crate::plugin::api::events::entity::entity_damage::EntityDamageEvent::new(
                world.clone(),
                entity.entity_id,
                damage_type,
                amount,
            )
        }) {
            Some(event) if event.cancelled => return false,
            Some(event) => event.damage,
            None => amount,
        };

        // Vanilla `markHurt`: resend the motion.
        entity.velocity_dirty.store(true, Ordering::SeqCst);

        // Vanilla keeps item health as an int: `(int)(health - damage)`.
        let destroyed = loop {
            let current = self.health.load(Relaxed);
            let new = (current - damage).trunc();
            if self
                .health
                .compare_exchange(current, new, AcqRel, Relaxed)
                .is_ok()
            {
                break current > 0.0 && new <= 0.0;
            }
        };

        world.emit_game_event(GameEvent::EntityDamage.name(), entity.pos.load());
        if destroyed {
            self.on_destroyed(&world);
            entity.remove();
        }
        true
    }

    fn receives_player_touch(&self) -> bool {
        true
    }

    fn on_player_collision(&self, player: &Arc<Player>) {
        // Vanilla `playerTouch`: pickup only when `pickupDelay == 0`.
        if self.pickup_delay.load(Ordering::Relaxed) != 0 {
            return;
        }

        // No event while the pickup cannot happen, this runs every tick of contact.
        let (item_name, count) = {
            let stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if stack.is_empty() || !(player.is_creative() || player.inventory.can_hold_any(&stack))
            {
                return;
            }
            (stack.item.registry_key.to_string(), stack.item_count)
        };
        if self.entity.world.load().cancelled_by_plugin(|| {
            crate::plugin::api::events::entity::entity_pickup_item::EntityPickupItemEvent::new(
                player.entity_id(),
                item_name,
                count,
            )
        }) {
            return;
        }

        // Inserted in place under the lock; an empty stack was already destroyed or merged away.
        let (item_id, count_before, inserted, count_after, is_empty) = {
            let mut stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A plugin or another thread may have removed the entity while the event fired.
            if stack.is_empty() || self.entity.removed.load(Ordering::SeqCst) {
                return;
            }
            let (item_id, count_before) = (stack.item.id, stack.item_count);
            let inserted = player.inventory.insert_stack_anywhere(&mut stack);
            // Vanilla `Inventory.add`: the loop ends on a pass that inserts nothing, so creative
            // voids whatever is left of a stack that did not fully fit, even after a partial insert.
            if !stack.is_empty() && player.is_creative() {
                stack.set_count(0);
            }
            (
                item_id,
                count_before,
                inserted,
                stack.item_count,
                stack.is_empty(),
            )
        };

        if inserted || player.is_creative() {
            player.inventory_changed.store(true, Ordering::Relaxed);

            // TODO: vanilla `playerTouch` reports the full original count (stat and pickup animation) even when
            // only part fit, so the rest is counted again on the next touch. Here only the removed part counts.
            // A creative stack that fit nowhere is voided, so `count_after` is already 0.
            let amount_picked_up = count_before - count_after;

            if amount_picked_up > 0 {
                if inserted
                    && let Some(thrower) = self
                        .thrower
                        .load()
                        .and_then(|uuid| self.entity.world.load().get_entity_by_uuid(uuid))
                {
                    player.trigger_advancement(AdvancementTrigger::ThrownItemPickedUpByPlayer {
                        thrower_type: format!(
                            "minecraft:{}",
                            thrower.get_entity().entity_type.resource_name
                        ),
                    });
                }
                player.increment_stat(
                    StatisticCategory::PickedUp,
                    item_id as i32,
                    amount_picked_up as i32,
                );
            }

            player
                .living_entity
                .send_pickup_animation(&self.entity, amount_picked_up.into());

            player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .send_content_updates();

            if is_empty {
                self.entity.remove();
            } else {
                self.on_count_changed();
            }
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn get_item_entity(&self) -> Option<&ItemEntity> {
        Some(self)
    }

    fn get_gravity(&self) -> f64 {
        0.04
    }

    fn bedrock_y_offset(&self) -> f64 {
        0.125
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        let item = self
            .item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(item_compound) = item.to_nbt() {
            nbt.put_compound("Item", item_compound);
        }

        // Vanilla writes these as shorts: `(short) this.age` / `(short) this.pickupDelay`.
        nbt.put_short("Age", self.item_age.load(Ordering::Relaxed) as i16);
        nbt.put_short(
            "PickupDelay",
            self.pickup_delay.load(Ordering::Relaxed) as i16,
        );
        nbt.put_short("Health", self.health.load(Relaxed) as i16);
        if let Some(thrower) = self.thrower.load() {
            nbt.put_uuid("Thrower", thrower);
        }
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        self.resting_block_gen.store(u64::MAX, Relaxed);
        self.thrower.store(nbt.get_uuid("Thrower"));
        // Restore the item stack from the "Item" compound
        if let Some(item_compound) = nbt.get_compound("Item")
            && let Some(stack) = ItemStack::read_item_stack(item_compound)
        {
            // `new_empty` had no item yet to derive this from.
            Self::update_fire_immune(&self.entity, &stack);
            *self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        }

        // Vanilla stores `Age` / `PickupDelay` as shorts, including -32768 and -6000.
        self.item_age.store(
            i32::from(nbt.get_numeric_short("Age").unwrap_or(0)),
            Ordering::Relaxed,
        );
        self.pickup_delay.store(
            i32::from(nbt.get_numeric_short("PickupDelay").unwrap_or(0)),
            Ordering::Relaxed,
        );

        // Vanilla stores Health as a short
        if let Some(health) = nbt.get_numeric_short("Health") {
            self.health.store(health as f32, Relaxed);
        }
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn send_bedrock_spawn_packet(&self, client: &crate::net::bedrock::BedrockClient) {
        let entity = &self.entity;
        let runtime_id = entity.entity_id as u64;
        let data = {
            let item_stack = self
                .item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let packet = CAddItemActor {
                target_actor_id: VarLong(runtime_id as i64),
                target_runtime_id: VarULong(runtime_id),
                item: ItemStackWrapper::from(&*item_stack),
                position: self.bedrock_pos().to_f32_lossy(),
                velocity: entity.velocity.load().to_f32_lossy(),
                entity_data: entity.bedrock_metadata(),
                is_from_fishing: false,
            };
            client.serialize_packet(&packet).ok()
        };
        if let Some(data) = data {
            client.try_enqueue_packet(data);
        }
    }

    fn send_java_spawn_packet(&self, client: &crate::net::java::JavaClient) {
        let spawn_packet = self.entity.create_spawn_packet();
        if let Ok(data) = client.serialize_packet(&spawn_packet) {
            client.try_enqueue_packet(data);
        }

        let metadata = Metadata::new(
            pumpkin_data::tracked_data::item::ITEM,
            ItemStackSerializer::from(
                self.item_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone(),
            ),
        );
        let mut data = Vec::new();
        if metadata
            .write(&mut data, &pumpkin_data::packet::CURRENT_MC_VERSION)
            .is_ok()
        {
            data.push(255);
            let meta_packet = CSetEntityMetadata::new(self.entity.entity_id.into(), data.into());
            if let Ok(meta_data) = client.serialize_packet(&meta_packet) {
                client.try_enqueue_packet(meta_data);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ItemEntity;
    use pumpkin_data::data_component_impl::{CustomDataImpl, CustomNameImpl};
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_data::{Enchantment, damage::DamageType};
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::text::TextComponent;

    #[test]
    fn different_counts_merge_up_to_max_stack() {
        let stone = |count| ItemStack::new(count, &Item::STONE);
        assert!(ItemEntity::are_mergeable(&stone(1), &stone(5)));
        assert!(ItemEntity::are_mergeable(&stone(32), &stone(32)));
        assert!(!ItemEntity::are_mergeable(&stone(33), &stone(32)));
    }

    #[test]
    fn unstackable_items_never_merge() {
        let sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        assert!(!ItemEntity::are_mergeable(&sword, &sword.clone()));
    }

    #[test]
    fn different_components_never_merge() {
        let plain = ItemStack::new(1, &Item::STONE);

        let mut named = plain.clone();
        named.set_data_component(CustomNameImpl {
            name: TextComponent::text("a"),
        });
        let mut renamed = plain.clone();
        renamed.set_data_component(CustomNameImpl {
            name: TextComponent::text("b"),
        });
        assert!(!ItemEntity::are_mergeable(&plain, &named));
        assert!(!ItemEntity::are_mergeable(&named, &renamed));
        assert!(ItemEntity::are_mergeable(&named, &named.clone()));

        let mut enchanted = plain.clone();
        enchanted.add_enchantment(&Enchantment::UNBREAKING, 1);
        let mut stronger = plain.clone();
        stronger.add_enchantment(&Enchantment::UNBREAKING, 2);
        assert!(!ItemEntity::are_mergeable(&plain, &enchanted));
        assert!(!ItemEntity::are_mergeable(&enchanted, &stronger));

        let mut data = NbtCompound::new();
        data.put_string("id", "a".to_string());
        let mut tagged = plain.clone();
        tagged.set_data_component(CustomDataImpl::new(data));
        assert!(!ItemEntity::are_mergeable(&plain, &tagged));
    }

    #[test]
    fn damage_resistant_items() {
        let sword = ItemStack::new(1, &Item::NETHERITE_SWORD);
        assert!(!sword.can_be_hurt_by(DamageType::LAVA));
        assert!(sword.can_be_hurt_by(DamageType::CACTUS));

        let star = ItemStack::new(1, &Item::NETHER_STAR);
        assert!(!star.can_be_hurt_by(DamageType::EXPLOSION));
        assert!(star.can_be_hurt_by(DamageType::LAVA));
    }
}
