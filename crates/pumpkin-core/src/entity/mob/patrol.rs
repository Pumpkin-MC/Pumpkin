use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::ai::goal::{Controls, Goal};
use crate::entity::mob::Mob;
use crate::entity::mob::raider::create_ominous_banner;
use crate::entity::mob::spawn::EntitySpawnReason;
use pumpkin_world::chunk::ChunkHeightmapType;
use rand::RngExt;

pub struct PatrolData {
    pub patrol_target: AtomicCell<Option<BlockPos>>,
    pub patrol_leader: AtomicBool,
    pub patrolling: AtomicBool,
}

impl Default for PatrolData {
    fn default() -> Self {
        Self {
            patrol_target: AtomicCell::new(None),
            patrol_leader: AtomicBool::new(false),
            patrolling: AtomicBool::new(false),
        }
    }
}

pub trait PatrollingMonster: Mob {
    fn get_patrol_data(&self) -> &PatrolData;

    fn can_be_leader(&self) -> bool {
        true
    }

    fn is_patrol_leader(&self) -> bool {
        self.get_patrol_data().patrol_leader.load(Ordering::Relaxed)
    }

    fn set_patrol_leader(&self, is_leader: bool) {
        self.get_patrol_data()
            .patrol_leader
            .store(is_leader, Ordering::Relaxed);
        self.set_patrolling(true);
    }

    fn is_patrolling(&self) -> bool {
        self.get_patrol_data().patrolling.load(Ordering::Relaxed)
    }

    fn set_patrolling(&self, patrolling: bool) {
        self.get_patrol_data()
            .patrolling
            .store(patrolling, Ordering::Relaxed);
    }

    fn get_patrol_target(&self) -> Option<BlockPos> {
        self.get_patrol_data().patrol_target.load()
    }

    fn set_patrol_target(&self, target: BlockPos) {
        self.get_patrol_data().patrol_target.store(Some(target));
        self.set_patrolling(true);
    }

    fn has_patrol_target(&self) -> bool {
        self.get_patrol_data().patrol_target.load().is_some()
    }

    fn can_join_patrol(&self) -> bool {
        self.as_raider()
            .is_none_or(|raider| !raider.has_active_raid())
    }

    fn find_patrol_target(&self) {
        let block_pos = self.get_mob_entity().living_entity.entity.block_pos.load();
        let dx: i32 = self.get_random().random_range(-500..500);
        let dz: i32 = self.get_random().random_range(-500..500);
        let target = BlockPos(Vector3::new(
            block_pos.0.x + dx,
            block_pos.0.y,
            block_pos.0.z + dz,
        ));
        self.set_patrol_target(target);
    }

    fn finalize_patrol_spawn(&self, reason: EntitySpawnReason) {
        if !matches!(
            reason,
            EntitySpawnReason::Patrol | EntitySpawnReason::Event | EntitySpawnReason::Structure
        ) && rand::random::<f32>() < 0.06
            && self.can_be_leader()
        {
            self.get_patrol_data()
                .patrol_leader
                .store(true, Ordering::Relaxed);
        }

        if self.is_patrol_leader() {
            self.get_mob_entity()
                .set_item_slot_and_drop_when_killed(&EquipmentSlot::HEAD, create_ominous_banner());
        }

        if reason == EntitySpawnReason::Patrol {
            self.set_patrolling(true);
        }
    }

    fn write_patrol_nbt(&self, nbt: &mut NbtCompound) {
        let data = self.get_patrol_data();
        if let Some(target) = data.patrol_target.load() {
            nbt.put(
                "patrol_target",
                pumpkin_nbt::tag::NbtTag::IntArray(vec![target.0.x, target.0.y, target.0.z]),
            );
        }
        nbt.put_bool("PatrolLeader", data.patrol_leader.load(Ordering::Relaxed));
        nbt.put_bool("Patrolling", data.patrolling.load(Ordering::Relaxed));
    }

    fn read_patrol_nbt(&self, nbt: &NbtCompound) {
        let data = self.get_patrol_data();
        let target = match nbt.get_int_array("patrol_target") {
            Some([x, y, z]) => Some(BlockPos::new(*x, *y, *z)),
            _ => nbt.get_int("PatrolTargetX").and_then(|x| {
                Some(BlockPos::new(
                    x,
                    nbt.get_int("PatrolTargetY")?,
                    nbt.get_int("PatrolTargetZ")?,
                ))
            }),
        };
        data.patrol_target.store(target);
        if let Some(leader) = nbt.get_bool("PatrolLeader") {
            data.patrol_leader.store(leader, Ordering::Relaxed);
        }
        if let Some(patrolling) = nbt.get_bool("Patrolling") {
            data.patrolling.store(patrolling, Ordering::Relaxed);
        }
    }
}

pub struct LongDistancePatrolGoal {
    speed_modifier: f64,
    leader_speed_modifier: f64,
    cooldown_until: i64,
}

impl LongDistancePatrolGoal {
    #[must_use]
    pub const fn new(speed_modifier: f64, leader_speed_modifier: f64) -> Self {
        Self {
            speed_modifier,
            leader_speed_modifier,
            cooldown_until: -1,
        }
    }
    fn move_to_surface(mob: &dyn Mob, x: i32, z: i32, speed: f64) -> Option<BlockPos> {
        let world = mob.get_entity().world.load();
        let y = world.get_heightmap_height(ChunkHeightmapType::MotionBlockingNoLeaves, x, z) + 1;
        let target = BlockPos::new(x, y, z);
        let steered = mob.get_mob_entity().steered();
        let living = &steered.mob_entity().living_entity;
        let mut navigation = steered.navigator();
        let path = navigation.create_path(living, target.0.to_f64(), 0);
        navigation
            .move_to_path(path, speed, living)
            .then_some(target)
    }
}

impl Goal for LongDistancePatrolGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        mob.as_patrolling_monster()
            .is_some_and(|patrol| patrol.is_patrolling() && patrol.has_patrol_target())
            && mob.get_mob_entity().get_target().is_none()
            && mob.get_controlling_passenger().is_none()
            && mob.get_entity().world.load().get_world_age() >= self.cooldown_until
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(patrol) = mob.as_patrolling_monster() else {
            return;
        };
        let Some(target) = patrol.get_patrol_target() else {
            return;
        };
        if !mob.get_mob_entity().steered().navigator().is_done() {
            return;
        }

        let entity = mob.get_entity();
        let world = entity.world.load();
        let area = entity.bounding_box.load().expand(16.0, 16.0, 16.0);
        let companions: Vec<_> = world
            .get_entities_at_box(&area)
            .into_iter()
            .filter(|other| {
                other.get_entity().entity_id != entity.entity_id
                    && other
                        .get_mob()
                        .and_then(Mob::as_patrolling_monster)
                        .is_some_and(PatrollingMonster::can_join_patrol)
            })
            .collect();
        let pos = entity.pos.load();
        let leader = patrol.is_patrol_leader();
        if companions.is_empty() {
            patrol.set_patrolling(false);
            return;
        }
        if leader && target.dist_to_center_sqr(pos.x, pos.y, pos.z) < 100.0 {
            patrol.find_patrol_target();
            return;
        }

        let destination = target.to_f64();
        let delta = pos - destination;
        // Vanilla calls Vec3.yRot with the literal 90.0 radians.
        let sin = f64::from(pumpkin_util::math::sin(90.0));
        let cos = f64::from(pumpkin_util::math::cos(90.0));
        let rotated = Vector3::new(
            delta.x * cos + delta.z * sin,
            delta.y,
            delta.z * cos - delta.x * sin,
        );
        let next = (pos + (destination + rotated * 0.4 - pos).normalize() * 10.0).floor_to_i32();
        let speed = if leader {
            self.leader_speed_modifier
        } else {
            self.speed_modifier
        };
        if let Some(next) = Self::move_to_surface(mob, next.x, next.z, speed) {
            if leader {
                for other in companions {
                    if let Some(companion) = other.get_mob().and_then(Mob::as_patrolling_monster) {
                        companion.set_patrol_target(next);
                    }
                }
            }
        } else {
            let mut random = mob.get_random();
            let here = entity.block_pos.load();
            Self::move_to_surface(
                mob,
                here.0.x + random.random_range(-8..8),
                here.0.z + random.random_range(-8..8),
                self.speed_modifier,
            );
            self.cooldown_until = world.get_world_age() + 200;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{
        Entity, EntityBase,
        ai::test_support,
        mob::{illusioner::IllusionerEntity, pillager::PillagerEntity},
    };
    use pumpkin_data::{Block, entity::EntityType};
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;

    #[tokio::test]
    async fn captain_shares_its_next_surface_waypoint_with_a_nearby_illusioner()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
            }
        }
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
        let pos = Vector3::new(3.5, 64.0, 3.5);
        let captain = PillagerEntity::new(Entity::new(world.clone(), pos, &EntityType::PILLAGER));
        let recruit =
            IllusionerEntity::new(Entity::new(world.clone(), pos, &EntityType::ILLUSIONER));
        captain.set_patrol_leader(true);
        let end = BlockPos::new(80, 64, 3);
        captain.set_patrol_target(end);
        captain
            .get_entity()
            .on_ground
            .store(true, Ordering::Relaxed);
        world.spawn_entity(captain.clone());
        world.spawn_entity(recruit.clone());
        let mut goal = LongDistancePatrolGoal::new(0.7, 0.595);
        assert!(goal.can_start(captain.as_ref()));
        goal.tick(captain.as_ref());
        let next = recruit
            .get_patrol_target()
            .ok_or("recruit has no waypoint")?;
        assert!(recruit.is_patrolling() && next != end);
        assert_eq!(next.0.y, 64);
        let mut saved = NbtCompound::new();
        recruit.write_patrol_nbt(&mut saved);
        assert_eq!(
            saved.get_int_array("patrol_target"),
            Some([next.0.x, next.0.y, next.0.z].as_slice())
        );
        let mut legacy = NbtCompound::new();
        for (key, value) in [
            ("PatrolTargetX", 9),
            ("PatrolTargetY", 81),
            ("PatrolTargetZ", -4),
        ] {
            legacy.put_int(key, value);
        }
        recruit.read_patrol_nbt(&legacy);
        assert_eq!(recruit.get_patrol_target(), Some(BlockPos::new(9, 81, -4)));
        world.level.shutdown().await;
        Ok(())
    }
}
