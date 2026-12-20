use crate::world::{Explosion, World};
use crossbeam::atomic::AtomicCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase, RemovalReason};
use crate::world::game_event::GameEventContext;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::{
    data_component_impl::CustomNameImpl, item::Item, item_stack::ItemStack, tracked_data,
};
use pumpkin_protocol::codec::var_int::VarInt;

pub struct VehicleEntity {
    pub entity: Entity,
    pub hurt_time: AtomicI32,
    pub hurt_dir: AtomicI32,
    pub damage: AtomicCell<f32>,
}

impl VehicleEntity {
    pub const fn new(entity: Entity) -> Self {
        Self {
            entity,
            hurt_time: AtomicI32::new(0),
            hurt_dir: AtomicI32::new(1),
            damage: AtomicCell::new(0.0),
        }
    }

    /// Vanilla `AbstractMinecart`/`AbstractBoat.tick` start: wobble fades, plugins see the tick.
    pub fn tick(&self) {
        let hurt_time = self.get_hurt_time();
        if hurt_time > 0 {
            self.set_hurt_time(hurt_time - 1);
        }
        let damage = self.get_damage();
        if damage > 0.0 {
            self.set_damage(damage - 1.0);
        }

        let update_event =
            crate::plugin::api::events::vehicle::vehicle_update::VehicleUpdateEvent::new(
                self.entity.entity_id,
            );
        if let Some(server) = self.entity.world.load().server.upgrade() {
            server.plugin_manager.fire_blocking(&server, update_event);
        }
    }

    pub async fn create(&self) {
        let create_event =
            crate::plugin::api::events::vehicle::vehicle_create::VehicleCreateEvent::new(
                self.entity.entity_id,
            );
        if let Some(server) = self.entity.world.load().server.upgrade() {
            server.plugin_manager.fire(&server, create_event).await;
        }
    }

    pub async fn move_vehicle(
        &self,
        from: pumpkin_util::math::vector3::Vector3<f64>,
        to: pumpkin_util::math::vector3::Vector3<f64>,
    ) {
        let move_event = crate::plugin::api::events::vehicle::vehicle_move::VehicleMoveEvent::new(
            self.entity.entity_id,
            from,
            to,
        );
        if let Some(server) = self.entity.world.load().server.upgrade() {
            server.plugin_manager.fire(&server, move_event).await;
        }
    }

    pub async fn collide_entity(&self, collided_entity_id: i32) {
        let base_event =
            crate::plugin::api::events::vehicle::vehicle_collision::VehicleCollisionEvent::new(
                self.entity.entity_id,
            );
        let collide_event = crate::plugin::api::events::vehicle::vehicle_entity_collision::VehicleEntityCollisionEvent::new(
            self.entity.entity_id,
            collided_entity_id,
        );
        if let Some(server) = self.entity.world.load().server.upgrade() {
            server.plugin_manager.fire(&server, base_event).await;
            server.plugin_manager.fire(&server, collide_event).await;
        }
    }

    pub async fn collide_block(&self, block_pos: pumpkin_util::math::position::BlockPos) {
        let base_event =
            crate::plugin::api::events::vehicle::vehicle_collision::VehicleCollisionEvent::new(
                self.entity.entity_id,
            );
        let collide_event = crate::plugin::api::events::vehicle::vehicle_block_collision::VehicleBlockCollisionEvent::new(
            self.entity.entity_id,
            block_pos,
        );
        if let Some(server) = self.entity.world.load().server.upgrade() {
            server.plugin_manager.fire(&server, base_event).await;
            server.plugin_manager.fire(&server, collide_event).await;
        }
    }

    pub fn set_damage(&self, damage: f32) {
        self.damage.store(damage);
        self.entity
            .set_synced_data(tracked_data::boat::ID_DAMAGE, damage);
    }

    pub fn get_damage(&self) -> f32 {
        self.damage.load()
    }

    pub fn set_hurt_time(&self, hurt_time: i32) {
        self.hurt_time.store(hurt_time, Ordering::Relaxed);
        self.entity
            .set_synced_data(tracked_data::boat::ID_HURT, VarInt(hurt_time));
    }

    pub fn get_hurt_time(&self) -> i32 {
        self.hurt_time.load(Ordering::Relaxed)
    }

    pub fn set_hurt_dir(&self, hurt_dir: i32) {
        self.hurt_dir.store(hurt_dir, Ordering::Relaxed);
        self.entity
            .set_synced_data(tracked_data::boat::ID_HURTDIR, VarInt(hurt_dir));
    }

    pub fn get_hurt_dir(&self) -> i32 {
        self.hurt_dir.load(Ordering::Relaxed)
    }

    /// Vanilla `hurtServer`/`activateMinecart` wobble: flips the side, restarts the shake.
    pub fn wobble(&self, damage: f32) {
        self.set_hurt_dir(-self.get_hurt_dir());
        self.set_hurt_time(10);
        self.set_damage(damage);
        self.entity.mark_hurt();
    }

    pub(super) fn is_alive_in(&self, world: &Arc<World>) -> bool {
        self.entity.is_alive() && Arc::ptr_eq(world, &self.entity.world.load())
    }

    /// Vanilla `VehicleEntity.ignoreExplosion` checks the owner, including projectile shooters.
    pub(super) fn ignore_explosion(explosion: &Explosion<'_>, world: &World) -> bool {
        explosion
            .indirect_source()
            .is_some_and(|source| source.get_mob().is_some())
            && !world.level_info.load().game_rules.mob_griefing
    }

    /// Vanilla `Entity.kill`: removes the vehicle and lets listeners know it died.
    pub fn kill(&self) {
        self.kill_in(&self.entity.world.load_full());
    }

    /// Only the caller that claimed removal may announce death and drop the vehicle.
    fn kill_in(&self, world: &Arc<World>) -> bool {
        if !self.is_alive_in(world)
            || !world.remove_entity_with_reason(&self.entity, RemovalReason::Killed)
        {
            return false;
        }
        world.emit_game_event_with_context(
            GameEvent::EntityDie.name(),
            self.entity.pos.load(),
            &GameEventContext::new(Some(&self.entity), None),
        );
        true
    }

    /// Vanilla `VehicleEntity.destroy` drops the named vehicle at its exact position.
    pub(super) fn destroy(
        &self,
        world: &Arc<World>,
        source: Option<&dyn EntityBase>,
        item: Option<&'static Item>,
        has_container: bool,
    ) -> bool {
        if !self.destroy_event_allows(source) || !self.kill_in(world) {
            return false;
        }
        if world.level_info.load().game_rules.entity_drops
            && let Some(item) = item
        {
            let mut stack = ItemStack::new(1, item);
            if let Some(name) = self.entity.custom_name.load().as_ref() {
                stack.set_data_component(CustomNameImpl { name: name.clone() });
            }
            world.spawn_item_at(self.entity.pos.load(), stack);
        }
        // Both chest boats and container carts alert piglins even when drops are disabled.
        if has_container && let Some(player) = source.and_then(EntityBase::get_player) {
            crate::entity::mob::piglin_ai::PiglinAi::anger_nearby_piglins(world, player, true);
        }
        true
    }

    /// Creative hits discard the vehicle without a hull drop or a death event.
    pub(super) fn discard(&self, world: &Arc<World>, source: Option<&dyn EntityBase>) -> bool {
        if !self.destroy_event_allows(source) || !self.is_alive_in(world) {
            return false;
        }
        self.entity.remove();
        true
    }

    pub fn kill_and_drop_self(&self) {
        let world = self.entity.world.load_full();
        if !self.kill_in(&world) {
            return;
        }
        let entity_drops = world.level_info.load().game_rules.entity_drops;

        if entity_drops {
            let resource_name = self.entity.entity_type.resource_name;
            let key = format!("minecraft:entities/{resource_name}");
            if let Some(loot_table) = pumpkin_data::loot_table::get_loot_table(&key) {
                let pos = self.entity.block_pos.load();
                let seed: i64 = rand::random();
                for stack in crate::world::loot::generate_loot_with_context(
                    loot_table,
                    seed,
                    &crate::world::loot::LootContextParameters {
                        world: Some(&world),
                        ..Default::default()
                    },
                ) {
                    world.drop_stack(&pos, stack);
                }
            }
        }
    }

    pub fn damage_with_context(&self, amount: f32, source: Option<&dyn EntityBase>) -> bool {
        if !self.entity.is_alive() {
            return true;
        }
        let world = self.entity.world.load_full();
        if !self.damage_event_allows(amount, source) {
            return false;
        }
        if !self.is_alive_in(&world) {
            // A removed vehicle absorbed the hit. Returning false would deflect the arrow.
            return self.entity.is_removed();
        }
        // This legacy entry point only receives the direct source. The entity
        // implementations also check the damage type and resolve projectile owners.
        let cause = source;
        let destroys = self.hurt(amount, cause, false);
        if destroys {
            if !self.is_alive_in(&world)
                || !self.destroy_event_allows(source)
                || !self.is_alive_in(&world)
            {
                return self.entity.is_removed();
            }
            self.kill_and_drop_self();
        } else if creative_attacker(cause) {
            return (self.is_alive_in(&world) && self.discard(&world, source))
                || self.entity.is_removed();
        }
        true
    }

    /// Fires `VehicleDamageEvent`, `false` when a plugin cancelled the hit.
    pub fn damage_event_allows(&self, amount: f32, source: Option<&dyn EntityBase>) -> bool {
        let attacker_id = source.map(|s| s.get_entity().entity_id);
        let mut damage_event =
            crate::plugin::api::events::vehicle::vehicle_damage::VehicleDamageEvent::new(
                self.entity.entity_id,
                amount,
                attacker_id,
            );
        if let Some(server) = self.entity.world.load().server.upgrade() {
            damage_event = server.plugin_manager.fire_blocking(&server, damage_event);
        }
        !damage_event.cancelled
    }

    /// Fires `VehicleDestroyEvent`, `false` when a plugin kept the vehicle.
    pub fn destroy_event_allows(&self, source: Option<&dyn EntityBase>) -> bool {
        let attacker_id = source.map(|s| s.get_entity().entity_id);
        let mut destroy_event =
            crate::plugin::api::events::vehicle::vehicle_destroy::VehicleDestroyEvent::new(
                self.entity.entity_id,
                attacker_id,
            );
        if let Some(server) = self.entity.world.load().server.upgrade() {
            destroy_event = server.plugin_manager.fire_blocking(&server, destroy_event);
        }
        !destroy_event.cancelled
    }

    /// Vanilla `VehicleEntity.hurtServer` after the invulnerability check: the wobble, then
    /// `true` when the hit destroys the vehicle. A creative attacker that doesn't destroy it
    /// discards it instead.
    pub fn hurt(
        &self,
        amount: f32,
        cause: Option<&dyn EntityBase>,
        should_source_destroy: bool,
    ) -> bool {
        let damage = self.apply_damage_wobble(amount, cause);
        should_source_destroy || (!creative_attacker(cause) && damage > 40.0)
    }

    /// Vanilla `VehicleEntity.hurtServer` wobble without destroying the vehicle.
    fn apply_damage_wobble(&self, amount: f32, cause: Option<&dyn EntityBase>) -> f32 {
        let new_strength = self.get_damage() + amount * 10.0;
        self.wobble(new_strength);
        self.entity.world.load().emit_game_event_with_context(
            GameEvent::EntityDamage.name(),
            self.entity.pos.load(),
            &GameEventContext::new(cause, None),
        );
        new_strength
    }
}

/// Vanilla `source.getEntity() instanceof Player player && player.getAbilities().instabuild`.
pub fn creative_attacker(cause: Option<&dyn EntityBase>) -> bool {
    cause
        .and_then(EntityBase::get_player)
        .is_some_and(Player::is_creative)
}
