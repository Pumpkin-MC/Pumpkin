use super::{EnderDragonEntity, EnderDragonPhase, Phase};
use std::sync::{Arc, PoisonError, atomic::Ordering};

use pumpkin_data::{entity::EntityType, world::WorldEvent};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::entity::{
    Entity, EntityBase, ai::pathfinder::path::Path, player::Player,
    projectile::dragon_fireball::DragonFireballEntity,
};

const FIREBALL_CHARGE_AMOUNT: i32 = 5;

impl EnderDragonEntity {
    fn strafe_target(&self, mut target: Vector3<f64>) -> Vector3<f64> {
        let pos = self.get_entity().pos.load();
        let dx = target.x - pos.x;
        let dz = target.z - pos.z;
        let distance = dx.hypot(dz);
        target.y += (f64::from(0.4f32) + distance / 80.0 - 1.0).min(10.0);
        target
    }

    pub(super) fn strafe_player(&self, player: &Arc<Player>) {
        self.set_phase(EnderDragonPhase::Strafing);
        *self
            .phase_manager
            .attack_target
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(player);
        let pos = player.get_entity().pos.load();
        let start = self.closest_node(self.get_entity().pos.load());
        let end = self.closest_node(pos);
        let target = self.strafe_target(Vector3::new(pos.x.floor(), pos.y, pos.z.floor()));
        let mut flight = self
            .phase_manager
            .get_phase(EnderDragonPhase::Strafing)
            .flight();
        flight.path = self.find_path(start, end, Some(BlockPos::containing_vec(target)));
        flight.navigate(self);
    }

    fn shoot_fireball(&self, target: &Entity) {
        let entity = self.get_entity();
        let world = entity.world.load();
        let view = self.head_look_vector();
        let head = &self.parts[0].entity;
        let pos = head.pos.load();
        let start = Vector3::new(
            pos.x - view.x,
            pos.y + f64::from(head.height()) * 0.5 + 0.5,
            pos.z - view.z,
        );
        let mut aim = target.pos.load();
        aim.y += f64::from(target.height()) * 0.5;
        if !entity.is_silent() {
            world.sync_world_event(WorldEvent::SoundDragonFireball, entity.block_pos.load(), 0);
        }

        let projectile = Entity::new(world.clone(), start, &EntityType::DRAGON_FIREBALL);
        let fireball =
            DragonFireballEntity::new_shot(projectile, entity, (aim - start).normalize());
        fireball.get_entity().set_rotation(0.0, 0.0);
        world.spawn_entity(Arc::new(fireball));
    }
}

impl Phase {
    pub(super) fn strafe(&self, dragon: &EnderDragonEntity) {
        let target = dragon
            .phase_manager
            .attack_target
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade();
        let Some(player) =
            target.filter(|player| Arc::ptr_eq(&player.world(), &dragon.get_entity().world.load()))
        else {
            tracing::warn!("Skipping dragon strafe because no player was found");
            dragon.set_phase(EnderDragonPhase::Circling);
            return;
        };
        let player = player.get_entity();
        let pos = player.pos.load();
        if self.flight().path.as_ref().is_some_and(Path::is_done) {
            self.flight().target = Some(dragon.strafe_target(pos));
        }
        if self.outside_target_range(dragon) {
            self.flight()
                .circle(dragon, dragon.crystals_alive().is_some_and(|n| n > 0));
        }

        let entity = dragon.get_entity();
        if entity.pos.load().squared_distance_to_vec(&pos) < 4096.0
            && entity.has_line_of_sight(player)
        {
            let charge = self.ticks.fetch_add(1, Ordering::Relaxed) + 1;
            if charge >= FIREBALL_CHARGE_AMOUNT && (0.0..10.0).contains(&dragon.angle_to(pos)) {
                dragon.shoot_fireball(player);
                self.ticks.store(0, Ordering::Relaxed);
                self.flight().path = None;
                dragon.set_phase(EnderDragonPhase::Circling);
            }
        } else if self.ticks.load(Ordering::Relaxed) > 0 {
            self.ticks.fetch_sub(1, Ordering::Relaxed);
        }
    }
}
