use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::ai::brain::memory::codec::{block_pos_from_tag, block_pos_to_tag};
use crate::entity::ai::goal::{Controls, Goal};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::mob::Mob;
use crate::entity::mob::raider::create_ominous_banner;
use crate::entity::mob::spawn::EntitySpawnReason;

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
        true
    }

    fn find_patrol_target(&self) {
        let block_pos = self.get_mob_entity().living_entity.entity.block_pos.load();
        let dx: i32 = rand::random::<i32>().rem_euclid(1000) - 500;
        let dz: i32 = rand::random::<i32>().rem_euclid(1000) - 500;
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
        ) && self.can_be_leader()
            && rand::random::<f32>() < 0.06
        {
            self.set_patrol_leader(true);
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
            nbt.put("patrol_target", block_pos_to_tag(target));
        }
        nbt.put_bool("PatrolLeader", data.patrol_leader.load(Ordering::Relaxed));
        nbt.put_bool("Patrolling", data.patrolling.load(Ordering::Relaxed));
    }

    fn read_patrol_nbt(&self, nbt: &NbtCompound) {
        let data = self.get_patrol_data();
        let target = nbt
            .get("patrol_target")
            .and_then(block_pos_from_tag)
            .or_else(|| {
                Some(BlockPos(Vector3::new(
                    nbt.get_int("PatrolTargetX")?,
                    nbt.get_int("PatrolTargetY")?,
                    nbt.get_int("PatrolTargetZ")?,
                )))
            });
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
}

fn in_non_stopped_raid(mob: &dyn Mob) -> bool {
    let Some(raider) = mob.as_raider() else {
        return false;
    };
    let Some(raid_id) = raider.get_raider_data().raid_id.load() else {
        return false;
    };
    let world = mob.get_entity().world.load();
    world
        .raids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(raid_id)
        .is_some_and(|raid| !raid.is_stopped())
}

impl Goal for LongDistancePatrolGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(patrol) = mob.as_patrolling_monster() else {
            return false;
        };
        if in_non_stopped_raid(mob) {
            return false;
        }
        let world = mob.get_entity().world.load();
        let game_time = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .query_daytime();
        let is_on_cooldown = game_time < self.cooldown_until;

        let target = mob.get_mob_entity().get_target().clone();
        patrol.is_patrolling() && target.is_none() && patrol.has_patrol_target() && !is_on_cooldown
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let Some(patrol) = mob.as_patrolling_monster() else {
            return false;
        };
        if in_non_stopped_raid(mob) {
            return false;
        }
        let target = mob.get_mob_entity().get_target().clone();
        patrol.is_patrolling() && target.is_none() && patrol.has_patrol_target()
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(patrol) = mob.as_patrolling_monster() else {
            return;
        };
        let is_leader = patrol.is_patrol_leader();
        let entity = mob.get_entity();
        let pos = entity.pos.load();

        let Some(patrol_target) = patrol.get_patrol_target() else {
            return;
        };

        let dist_sq = pos.squared_distance_to_vec(&patrol_target.to_f64());
        if is_leader && dist_sq < 100.0 {
            patrol.find_patrol_target();
            if let Some(new_target) = patrol.get_patrol_target() {
                let bb = entity.bounding_box.load().expand(16.0, 16.0, 16.0);
                for cand in entity.world.load().get_entities_at_box(&bb) {
                    if cand.get_entity().entity_id == entity.entity_id {
                        continue;
                    }
                    if let Some(other_mob) = cand.get_mob()
                        && let Some(companion) = other_mob.as_patrolling_monster()
                        && companion.can_join_patrol()
                        && companion.is_patrolling()
                        && !companion.is_patrol_leader()
                    {
                        companion.set_patrol_target(new_target);
                    }
                }
            }
        } else {
            let speed = if is_leader {
                self.leader_speed_modifier
            } else {
                self.speed_modifier
            };
            let steered = mob.get_mob_entity().steered();
            let mut nav = steered.navigator();
            nav.set_progress(NavigatorGoal {
                current_progress: pos,
                destination: patrol_target.to_f64(),
                speed,
            });
        }
    }
}
