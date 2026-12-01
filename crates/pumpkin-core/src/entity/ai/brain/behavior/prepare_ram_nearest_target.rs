use std::sync::Arc;

use pumpkin_data::entity::EntityStatus;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{BlockDirection, HorizontalFacingExt};
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use super::super::BrainTick;
use super::super::memory::position_tracker::EntityTracker;
use super::super::memory::walk_target::WalkTarget;
use super::super::memory::{MemoryModuleId, MemoryStatus, types};
use super::Behavior;
use crate::entity::EntityBase;
use crate::entity::ai::target_predicate::TargetPredicate;
use crate::entity::living::LivingEntity;
use crate::entity::mob::Mob;
use crate::world::World;

/// Vanilla `PrepareRamNearestTarget.TIME_OUT_DURATION`.
pub const TIME_OUT_DURATION: i32 = 160;

const ENTRY_CONDITIONS: [(MemoryModuleId, MemoryStatus); 4] = [
    (types::LOOK_TARGET.id(), MemoryStatus::Registered),
    (types::RAM_COOLDOWN_TICKS.id(), MemoryStatus::ValueAbsent),
    (
        types::NEAREST_VISIBLE_LIVING_ENTITIES.id(),
        MemoryStatus::ValuePresent,
    ),
    (types::RAM_TARGET.id(), MemoryStatus::ValueAbsent),
];

struct RamCandidate {
    start_position: BlockPos,
    target_position: BlockPos,
    target: Arc<dyn EntityBase>,
}

/// Walks to a clear horizontal line-of-sight launch position, lowers head, and commits `RAM_TARGET`.
pub struct PrepareRamNearestTarget {
    get_cooldown_on_fail: fn(&dyn Mob) -> i32,
    min_ram_distance: i32,
    max_ram_distance: i32,
    walk_speed: f32,
    ram_targeting: TargetPredicate,
    ram_prepare_time: i32,
    get_prepare_ram_sound: fn(&dyn Mob) -> Sound,
    reached_ram_position_timestamp: Option<i64>,
    ram_candidate: Option<RamCandidate>,
}

impl PrepareRamNearestTarget {
    #[must_use]
    pub const fn new(
        get_cooldown_on_fail: fn(&dyn Mob) -> i32,
        min_ram_distance: i32,
        max_ram_distance: i32,
        walk_speed: f32,
        ram_targeting: TargetPredicate,
        ram_prepare_time: i32,
        get_prepare_ram_sound: fn(&dyn Mob) -> Sound,
    ) -> Self {
        Self {
            get_cooldown_on_fail,
            min_ram_distance,
            max_ram_distance,
            walk_speed,
            ram_targeting,
            ram_prepare_time,
            get_prepare_ram_sound,
            reached_ram_position_timestamp: None,
            ram_candidate: None,
        }
    }

    fn choose_ram_position(&mut self, tick: &BrainTick<'_>, target: &Arc<dyn EntityBase>) {
        self.reached_ram_position_timestamp = None;
        self.ram_candidate = self
            .calculate_ramming_start_position(tick.mob, tick.world, target.as_ref())
            .map(|start_position| RamCandidate {
                start_position,
                target_position: target.get_entity().block_pos.load(),
                target: Arc::clone(target),
            });
    }

    fn calculate_ramming_start_position(
        &self,
        mob: &dyn Mob,
        world: &World,
        target: &dyn EntityBase,
    ) -> Option<BlockPos> {
        let target_pos = target.get_entity().block_pos.load();
        if !is_walkable_block(mob, world, target_pos) {
            return None;
        }

        let mut possible_positions = Vec::with_capacity(4);
        for direction in BlockDirection::horizontal_worldgen() {
            let offset = direction.to_block_direction().to_offset();
            let mut pos = target_pos;
            for _ in 0..self.max_ram_distance {
                let next = pos.offset(offset);
                if !is_walkable_block(mob, world, next) {
                    break;
                }
                pos = next;
            }
            if pos.manhattan_distance(target_pos) >= self.min_ram_distance {
                possible_positions.push(pos);
            }
        }

        let body_pos = mob.get_entity().block_pos.load();
        possible_positions.sort_by_key(|pos| body_pos.squared_distance(pos));

        let steered = mob.get_mob_entity().steered();
        let living = &steered.mob_entity().living_entity;
        let mut navigator = steered.navigator();
        possible_positions.into_iter().find(|&pos| {
            navigator
                .create_path(living, pos.0.to_f64(), 0)
                .is_some_and(|path| path.can_reach())
        })
    }
}

fn is_walkable_block(mob: &dyn Mob, world: &World, pos: BlockPos) -> bool {
    if !mob.is_stable_destination(world, &pos) {
        return false;
    }
    let steered = mob.get_mob_entity().steered();
    let living = &steered.mob_entity().living_entity;
    let mut navigator = steered.navigator();
    let path_type = navigator.get_path_type(living, pos);
    navigator.get_pathfinding_malus(path_type) == 0.0
}

fn get_edge_of_block(start_ram_pos: BlockPos, target_pos: BlockPos) -> Vector3<f64> {
    let x_offset = 0.5 * f64::from((target_pos.0.x - start_ram_pos.0.x).signum());
    let z_offset = 0.5 * f64::from((target_pos.0.z - start_ram_pos.0.z).signum());
    Vector3::new(
        f64::from(target_pos.0.x) + 0.5 + x_offset,
        f64::from(target_pos.0.y),
        f64::from(target_pos.0.z) + 0.5 + z_offset,
    )
}

fn defer_entity_status(tick: &mut BrainTick<'_>, status: EntityStatus) {
    let world = tick.world.clone();
    tick.defer(move |mob| {
        world.send_entity_status(mob.get_entity(), status, ActorEventID::None);
    });
}

impl Behavior for PrepareRamNearestTarget {
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        &ENTRY_CONDITIONS
    }

    fn min_duration(&self) -> i32 {
        TIME_OUT_DURATION
    }

    fn max_duration(&self) -> i32 {
        TIME_OUT_DURATION
    }

    fn can_still_use(&mut self, _tick: &mut BrainTick<'_>) -> bool {
        self.ram_candidate.as_ref().is_some_and(|candidate| {
            candidate
                .target
                .get_living_entity()
                .is_some_and(LivingEntity::is_alive)
        })
    }

    fn start(&mut self, tick: &mut BrainTick<'_>) {
        let target = tick
            .state
            .get(types::NEAREST_VISIBLE_LIVING_ENTITIES)
            .and_then(|visible| {
                visible.find_closest(&tick.visibility(), |entity| {
                    entity.get_living_entity().is_some_and(|living| {
                        self.ram_targeting.test(tick.world, Some(tick.mob), living)
                    })
                })
            });
        if let Some(target) = target {
            self.choose_ram_position(tick, &target);
        }
    }

    fn stop(&mut self, tick: &mut BrainTick<'_>, _timed_out: bool) {
        if !tick.state.has_memory_value(types::RAM_TARGET.id())
            && !tick.state.has_memory_value(types::RAM_COOLDOWN_TICKS.id())
        {
            defer_entity_status(tick, EntityStatus::EndRam);
            tick.state.set(
                types::RAM_COOLDOWN_TICKS,
                (self.get_cooldown_on_fail)(tick.mob),
            );
        }
        self.reached_ram_position_timestamp = None;
        self.ram_candidate = None;
    }

    fn tick(&mut self, tick: &mut BrainTick<'_>) {
        let Some(candidate) = self.ram_candidate.as_ref() else {
            return;
        };

        let start_position = candidate.start_position;
        let target_position = candidate.target_position;
        let target = Arc::clone(&candidate.target);

        tick.state.set(
            types::WALK_TARGET,
            WalkTarget::from_block_pos(start_position, self.walk_speed, 0),
        );
        tick.state.set(
            types::LOOK_TARGET,
            Arc::new(EntityTracker::new(Arc::clone(&target), true)),
        );

        let did_target_move = target.get_entity().block_pos.load() != target_position;
        if did_target_move {
            defer_entity_status(tick, EntityStatus::EndRam);
            tick.mob.get_mob_entity().steered().navigator().stop();
            self.choose_ram_position(tick, &target);
        } else {
            let entity = tick.mob.get_entity();
            let current_pos = entity.block_pos.load();
            if current_pos == start_position {
                defer_entity_status(tick, EntityStatus::StartRam);
                let timestamp = *self.reached_ram_position_timestamp.get_or_insert(tick.time);
                if tick.time - timestamp >= i64::from(self.ram_prepare_time) {
                    let ram_target = get_edge_of_block(current_pos, target_position);
                    let sound = (self.get_prepare_ram_sound)(tick.mob);
                    let pitch = tick.mob.get_mob_entity().living_entity.get_pitch();
                    let sound_world = tick.world.clone();
                    tick.defer_with_update(
                        move |mob| {
                            sound_world.play_sound_fine(
                                sound,
                                SoundCategory::Neutral,
                                &mob.get_entity().pos.load(),
                                1.0,
                                pitch,
                            );
                        },
                        move |tick, ()| {
                            tick.state.set(types::RAM_TARGET, ram_target);
                        },
                    );
                    self.ram_candidate = None;
                }
            }
        }
    }

    fn debug_name(&self) -> &'static str {
        "PrepareRamNearestTarget"
    }
}
