use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::data_component_impl::{CanBreakImpl, DataComponentImpl};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use uuid::Uuid;

use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::world::World;
use crate::world::game_event::GameEventContext;
use pumpkin_data::game_event::GameEvent;

/// Vanilla `EntityReference`: an entity known by UUID, found in any dimension.
#[derive(Default)]
pub struct EntityReference {
    uuid: AtomicCell<Option<Uuid>>,
    /// Vanilla keeps the resolved entity until it is removed. Players are always looked up,
    /// since leaving the server does not mark them removed.
    resolved: Mutex<Option<Weak<dyn EntityBase>>>,
}

impl EntityReference {
    #[must_use]
    pub const fn none() -> Self {
        Self {
            uuid: AtomicCell::new(None),
            resolved: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn new(entity: Option<&Entity>) -> Self {
        Self {
            uuid: AtomicCell::new(entity.map(|entity| entity.entity_uuid)),
            resolved: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn uuid(&self) -> Option<Uuid> {
        self.uuid.load()
    }

    #[must_use]
    pub fn matches(&self, entity: &Entity) -> bool {
        self.uuid() == Some(entity.entity_uuid)
    }

    #[must_use]
    pub fn get(&self, world: &World) -> Option<Arc<dyn EntityBase>> {
        let uuid = self.uuid()?;
        let mut resolved = self.resolved.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entity) = resolved.as_ref().and_then(Weak::upgrade)
            && !entity.get_entity().is_removed()
        {
            return Some(entity);
        }
        *resolved = None;
        if let Some(player) = self.get_player(world) {
            return Some(player);
        }
        let entity = world.get_entity_by_uuid(uuid).or_else(|| {
            world
                .server
                .upgrade()?
                .worlds
                .load()
                .iter()
                .find_map(|other| other.get_entity_by_uuid(uuid))
        })?;
        *resolved = Some(Arc::downgrade(&entity));
        Some(entity)
    }

    #[must_use]
    pub fn get_player(&self, world: &World) -> Option<Arc<Player>> {
        let uuid = self.uuid()?;
        world
            .get_player_by_uuid(uuid)
            .or_else(|| world.server.upgrade()?.get_player_by_uuid(uuid))
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound, key: &str) {
        if let Some(uuid) = self.uuid() {
            nbt.put_uuid(key, uuid);
        }
    }

    /// Updates only when `key` is present
    /// an invalid UUID clears it like vanilla.
    pub fn read_nbt(&self, nbt: &NbtCompound, key: &str) {
        if nbt.has(key) {
            self.set_uuid(nbt.get_uuid(key));
        }
    }

    /// Forgets the entity, e.g. `data remove`.
    pub fn clear(&self) {
        self.set_uuid(None);
    }

    pub fn set_uuid(&self, uuid: Option<Uuid>) {
        self.uuid.store(uuid);
        *self.resolved.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// State every projectile shares: who shot it, whether it has cleared them and whether the
/// shot was announced.
#[derive(Default)]
pub struct ProjectileOwner {
    owner: EntityReference,
    can_break: Mutex<Option<CanBreakImpl>>,
    left_owner: AtomicBool,
    has_been_shot: AtomicBool,
    /// Not saved, so a reload can deflect off the same entity again.
    last_deflected_by: AtomicCell<Option<i32>>,
}

impl ProjectileOwner {
    #[must_use]
    pub const fn none() -> Self {
        Self {
            owner: EntityReference::none(),
            can_break: Mutex::new(None),
            left_owner: AtomicBool::new(false),
            has_been_shot: AtomicBool::new(false),
            last_deflected_by: AtomicCell::new(None),
        }
    }

    #[must_use]
    pub fn new(owner: Option<&Entity>) -> Self {
        Self {
            owner: EntityReference::new(owner),
            ..Self::none()
        }
    }

    pub(super) fn with_pickup_item(mut self, stack: &ItemStack) -> Self {
        self.can_break = Mutex::new(stack.get_data_component::<CanBreakImpl>().cloned());
        self
    }

    pub(super) fn can_break(&self, world: &World, pos: &BlockPos) -> bool {
        self.can_break
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|predicate| {
                predicate.matches_state(world.get_block_state_id(pos), || {
                    world.get_block_entity_nbt(pos)
                })
            })
    }

    /// Start of every projectile tick: announces the shot once, then checks the owner.
    pub fn tick(&self, projectile: &Entity) {
        if !self.has_been_shot.swap(true, Relaxed) {
            let world = projectile.world.load();
            let owner = self.owner.get(&world);
            world.emit_game_event_with_context(
                GameEvent::ProjectileShoot.name(),
                projectile.pos.load(),
                &GameEventContext::from_source(owner.as_ref(), None),
            );
        }
        self.check_left_owner(projectile);
    }

    /// The entity that deflected the projectile last, which can't deflect it again in a row.
    #[must_use]
    pub fn last_deflected_by(&self) -> Option<i32> {
        self.last_deflected_by.load()
    }

    pub fn set_last_deflected_by(&self, entity: &Entity) {
        self.last_deflected_by.store(Some(entity.entity_id));
    }

    fn check_left_owner(&self, projectile: &Entity) {
        if self.left_owner.load(Relaxed) {
            return;
        }
        let outside = self
            .owner
            .get(&projectile.world.load())
            .is_none_or(|owner| Self::outside_owner_collision_range(projectile, &*owner));
        self.left_owner.store(outside, Relaxed);
    }

    /// Vanilla `isOutsideOwnerCollisionRange`: nothing of the owner's vehicle near the path.
    fn outside_owner_collision_range(projectile: &Entity, owner: &dyn EntityBase) -> bool {
        let velocity = projectile.velocity.load();
        let area = projectile
            .bounding_box
            .load()
            .expand_towards(velocity.x, velocity.y, velocity.z)
            .expand_all(1.0);
        let root = owner.get_entity().get_root_vehicle();
        !Self::any_self_or_passenger(root.as_deref().unwrap_or(owner), &|entity| {
            entity.get_entity().bounding_box.load().intersects(&area)
        })
    }

    fn any_self_or_passenger(
        entity: &dyn EntityBase,
        predicate: &dyn Fn(&dyn EntityBase) -> bool,
    ) -> bool {
        predicate(entity)
            || entity
                .get_entity()
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|passenger| Self::any_self_or_passenger(&**passenger, predicate))
    }

    /// Vanilla `canHitEntity` owner rule: the owner's vehicle group only once it has left.
    #[must_use]
    pub fn can_hit(&self, world: &World, entity: &Entity) -> bool {
        self.left_owner.load(Relaxed)
            || self
                .owner
                .get(world)
                .is_none_or(|owner| !owner.get_entity().is_passenger_of_same_vehicle(entity))
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.owner.write_nbt(nbt, "Owner");
        if let Some(predicate) = self
            .can_break
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            nbt.put("can_break", predicate.write_data());
        }
        if self.left_owner.load(Relaxed) {
            nbt.put_bool("LeftOwner", true);
        }
        nbt.put_bool("HasBeenShot", self.has_been_shot.load(Relaxed));
    }

    /// Updates only the keys present, so a partial read keeps the rest.
    pub fn read_nbt(&self, nbt: &NbtCompound) {
        self.owner.read_nbt(nbt, "Owner");
        if let Some(tag) = nbt.get("can_break") {
            *self
                .can_break
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = CanBreakImpl::read_data(tag);
        }
        if nbt.has("LeftOwner") {
            self.left_owner
                .store(nbt.get_bool("LeftOwner").unwrap_or(false), Relaxed);
        }
        if nbt.has("HasBeenShot") {
            self.has_been_shot
                .store(nbt.get_bool("HasBeenShot").unwrap_or(false), Relaxed);
        }
    }

    /// Resets the removed keys to vanilla's defaults.
    pub fn remove_nbt(&self, removed: &[Box<str>]) {
        for key in removed {
            match &**key {
                "Owner" => self.owner.clear(),
                "can_break" => {
                    *self
                        .can_break
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = None;
                }
                "LeftOwner" => self.left_owner.store(false, Relaxed),
                "HasBeenShot" => self.has_been_shot.store(false, Relaxed),
                _ => {}
            }
        }
    }
}

impl std::ops::Deref for ProjectileOwner {
    type Target = EntityReference;

    fn deref(&self) -> &EntityReference {
        &self.owner
    }
}
