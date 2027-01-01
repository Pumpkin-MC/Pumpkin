use super::{Controls, Goal, GoalReach, to_goal_ticks};

use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::{ai::goal::ParentHandle, mob::Mob};
use crate::world::World;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

const GIVE_UP_TICKS: i32 = 1200;
const STAY_TICKS: i32 = 1200;
const INTERVAL_TICKS: i32 = 200;

/// Mirrors vanilla Minecraft's `net.minecraft.world.entity.ai.goal.MoveToBlockGoal`.
pub struct MoveToTargetPosGoal<M: MoveToTargetPos> {
    goal_control: Controls,
    pub move_to_target_pos: ParentHandle<M>,
    pub speed: f64,
    pub cooldown: i32,
    pub trying_time: i32,
    pub safe_waiting_time: i32,
    pub target_pos: BlockPos,
    pub reached: bool,
    pub range: i32,
    pub max_y_difference: i32,
    pub lowest_y: i32,
}

impl<M: MoveToTargetPos> MoveToTargetPosGoal<M> {
    #[must_use]
    pub fn new(
        move_to_target_pos: ParentHandle<M>,
        speed: f64,
        range: i32,
        max_y_difference: i32,
    ) -> Self {
        Self {
            goal_control: Controls::MOVE | Controls::JUMP,
            move_to_target_pos,
            speed,
            cooldown: 0,
            trying_time: 0,
            safe_waiting_time: 0,
            target_pos: BlockPos::new(0, 0, 0),
            reached: false,
            range,
            max_y_difference,
            lowest_y: 0,
        }
    }

    #[must_use]
    pub fn with_default(move_to_target_pos: ParentHandle<M>, speed: f64, range: i32) -> Self {
        Self::new(move_to_target_pos, speed, range, 1)
    }

    pub fn get_interval(mob: &dyn Mob) -> i32 {
        to_goal_ticks(INTERVAL_TICKS + mob.get_random().random_range(0..INTERVAL_TICKS))
    }

    pub fn find_target_pos(&mut self, mob: &dyn Mob) -> bool {
        let block_pos = mob.get_entity().block_pos.load();
        let mut block_pos_mut = BlockPos::new(0, 0, 0);
        let world = mob.get_entity().world.load_full();
        let Some(move_to_target_pos) = self.move_to_target_pos.get() else {
            return false;
        };
        if !move_to_target_pos.has_candidate_in_range(
            &world,
            block_pos,
            self.range,
            self.lowest_y,
            self.max_y_difference,
        ) {
            return false;
        }

        let mut k = self.lowest_y;
        while k <= self.max_y_difference {
            for l in 0..self.range {
                let mut m = 0;
                while m <= l {
                    let mut n = if m < l && m > -l { l } else { 0 };
                    while n <= l {
                        block_pos_mut.0.x = block_pos.0.x + m;
                        block_pos_mut.0.y = block_pos.0.y + k - 1;
                        block_pos_mut.0.z = block_pos.0.z + n;
                        let can_target = move_to_target_pos.is_target_pos(&world, block_pos_mut);

                        if mob
                            .get_mob_entity()
                            .is_in_position_target_range_pos(&block_pos_mut)
                            && can_target
                        {
                            self.target_pos = block_pos_mut;
                            return true;
                        }

                        n = if n > 0 { -n } else { 1 - n };
                    }
                    m = if m > 0 { -m } else { 1 - m };
                }
            }
            k = if k > 0 { -k } else { 1 - k };
        }

        false
    }

    #[must_use]
    pub fn get_target_pos(&self) -> BlockPos {
        self.move_to_target_pos.get().map_or_else(
            || self.target_pos.up(),
            |m| m.get_move_to_target(self.target_pos),
        )
    }

    #[must_use]
    pub const fn is_reached_target(&self) -> bool {
        self.reached
    }

    pub fn move_mob_to_block(&self, mob: &dyn Mob) {
        let target = self.target_pos.up();
        let steered = mob.get_mob_entity().steered();
        let mut navigator = steered.navigator();

        navigator.set_progress(NavigatorGoal {
            current_progress: mob.get_entity().pos.load(),
            destination: Vector3::new(
                target.0.x as f64 + 0.5,
                target.0.y as f64,
                target.0.z as f64 + 0.5,
            ),
            speed: self.speed,
        });
    }
}

// Contains overridable functions
pub trait MoveToTargetPos: Send + Sync {
    fn is_target_pos(&self, world: &World, block_pos: BlockPos) -> bool;

    /// Fast coarse pre-filter before scanning every block in range; returning `false`
    /// guarantees `is_target_pos` is `false` for every block in the search volume.
    fn has_candidate_in_range(
        &self,
        _world: &World,
        _center: BlockPos,
        _range: i32,
        _lowest_y: i32,
        _max_y_difference: i32,
    ) -> bool {
        true
    }

    fn get_move_to_target(&self, target_pos: BlockPos) -> BlockPos {
        target_pos.up()
    }

    fn get_desired_distance_to_target(&self) -> f64 {
        1.0
    }

    fn should_recalculate_path(&self, trying_time: i32) -> bool {
        trying_time % 40 == 0
    }

    fn next_start_tick(&self, mob: &dyn Mob) -> i32
    where
        Self: Sized,
    {
        MoveToTargetPosGoal::<Self>::get_interval(mob)
    }
}

impl<M: MoveToTargetPos> Goal for MoveToTargetPosGoal<M> {
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        let block_reads = if running {
            let pos = mob.get_entity().pos.load();
            let target = self.target_pos.0.to_f64();
            (target.x - pos.x)
                .abs()
                .max((target.y - pos.y).abs())
                .max((target.z - pos.z).abs())
                + 2.0
        } else if self.cooldown <= 0 {
            f64::from(self.range.max(self.max_y_difference)) + 2.0
        } else {
            0.0
        };
        Some(GoalReach {
            speed: self.speed,
            block_reads,
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if self.cooldown > 0 {
            self.cooldown -= 1;
            return false;
        }
        self.cooldown = self.move_to_target_pos.get().map_or_else(
            || Self::get_interval(mob),
            |move_to_target_pos| move_to_target_pos.next_start_tick(mob),
        );
        self.find_target_pos(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let world = mob.get_entity().world.load_full();
        let can_target = self
            .move_to_target_pos
            .get()
            .is_some_and(|move_to_target_pos| {
                move_to_target_pos.is_target_pos(&world, self.target_pos)
            });
        self.trying_time >= -self.safe_waiting_time
            && self.trying_time <= GIVE_UP_TICKS
            && can_target
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.move_mob_to_block(mob);
        self.trying_time = 0;
        let bound = mob.get_random().random_range(0..STAY_TICKS) + STAY_TICKS;
        self.safe_waiting_time = mob.get_random().random_range(0..bound) + STAY_TICKS;
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let target = self.get_target_pos();
        let target_center = Vector3::new(
            target.0.x as f64 + 0.5,
            target.0.y as f64 + 0.5,
            target.0.z as f64 + 0.5,
        );
        let Some(move_to_target_pos) = self.move_to_target_pos.get() else {
            return;
        };
        let desired_distance = move_to_target_pos.get_desired_distance_to_target();

        if target_center.squared_distance_to_vec(&mob.get_entity().pos.load())
            < desired_distance * desired_distance
        {
            self.reached = true;
            self.trying_time -= 1;
        } else {
            self.reached = false;
            self.trying_time += 1;
            if move_to_target_pos.should_recalculate_path(self.trying_time) {
                let steered = mob.get_mob_entity().steered();
                let mut navigator = steered.navigator();

                navigator.set_progress(NavigatorGoal {
                    current_progress: mob.get_entity().pos.load(),
                    destination: Vector3::new(
                        target.0.x as f64 + 0.5,
                        target.0.y as f64,
                        target.0.z as f64 + 0.5,
                    ),
                    speed: self.speed,
                });
            }
        }
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn controls(&self) -> Controls {
        self.goal_control
    }
}
