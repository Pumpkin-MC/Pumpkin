use super::{Controls, Goal, GoalReach, to_goal_ticks};
use crate::entity::ai::goal::ParentHandle;
use crate::entity::ai::goal::move_to_target_pos::{MoveToTargetPos, MoveToTargetPosGoal};
use crate::entity::mob::Mob;
use crate::world::World;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::particle::Particle;
use pumpkin_data::{Block, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;
use rand::RngExt;
use std::sync::Arc;

const MAX_COOLDOWN: i32 = 20;

pub struct StepAndDestroyBlockGoal<S: Stepping, M: MoveToTargetPos> {
    pub stepping: ParentHandle<S>,
    pub move_to_target_pos_goal: MoveToTargetPosGoal<M>,
    target_block: &'static Block,
    counter: i32,
}

impl<S: Stepping, M: MoveToTargetPos> StepAndDestroyBlockGoal<S, M> {
    // if stepping is set to None then will use itself for stepping
    #[must_use]
    pub fn new(
        stepping: ParentHandle<S>,
        move_to_target_pos: ParentHandle<M>,
        target_block: &'static Block,
        speed: f64,
        max_y_difference: i32,
    ) -> Self {
        let move_to_target_pos_goal =
            MoveToTargetPosGoal::new(move_to_target_pos, speed, 24, max_y_difference);

        Self {
            stepping,
            move_to_target_pos_goal,
            target_block,
            counter: 0,
        }
    }

    #[must_use]
    pub fn with_default(target_block: &'static Block, speed: f64, max_y_difference: i32) -> Self {
        Self::new(
            ParentHandle::none(),
            ParentHandle::none(),
            target_block,
            speed,
            max_y_difference,
        )
    }
    fn tweak_to_proper_pos(&self, pos: BlockPos, world: &World) -> Option<BlockPos> {
        if world.get_block(&pos).id == self.target_block.id {
            Some(pos)
        } else {
            let block_pos = [
                pos.down(),
                pos.west(),
                pos.east(),
                pos.north(),
                pos.south(),
                pos.down().down(),
            ];

            for pos in block_pos {
                if world.get_block(&pos).id == self.target_block.id {
                    return Some(pos);
                }
            }
            None
        }
    }

    pub fn has_target_block_in_range(
        &self,
        world: &World,
        center: BlockPos,
        range: i32,
        lowest_y: i32,
        max_y_difference: i32,
    ) -> bool {
        let min_cx = (center.0.x - range) >> 4;
        let max_cx = (center.0.x + range) >> 4;
        let min_cz = (center.0.z - range) >> 4;
        let max_cz = (center.0.z + range) >> 4;
        let min_cy = (center.0.y + lowest_y.min(-max_y_difference) - 1) >> 4;
        let max_cy = (center.0.y + max_y_difference) >> 4;
        let target_id = self.target_block.id;

        for cx in min_cx..=max_cx {
            for cz in min_cz..=max_cz {
                let found = world
                    .level
                    .read_chunk_sync(
                        &pumpkin_util::math::vector2::Vector2::new(cx, cz),
                        |chunk| {
                            let base_cy = chunk.section.min_y >> 4;
                            let blocks = chunk
                                .section
                                .block_sections
                                .read()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            for cy in min_cy..=max_cy {
                                let Ok(idx) = usize::try_from(cy - base_cy) else {
                                    continue;
                                };
                                if let Some(palette) = blocks.get(idx)
                                    && palette.contains_matching(|s| {
                                        Block::from_state_id(s).id == target_id
                                    })
                                {
                                    return true;
                                }
                            }
                            false
                        },
                    )
                    .unwrap_or(false);
                if found {
                    return true;
                }
            }
        }
        false
    }
}

pub trait Stepping: Send + Sync {
    fn tick_stepping(&self, _mob: &dyn Mob, _world: Arc<World>, _block_pos: BlockPos) {}

    fn on_destroy_block(&self, _mob: &dyn Mob, _world: Arc<World>, _block_pos: BlockPos) {}
}

impl<S: Stepping + Send + Sync, M: MoveToTargetPos + Send + Sync> Goal
    for StepAndDestroyBlockGoal<S, M>
{
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        let mut reach = self.move_to_target_pos_goal.tick_reach(mob, running)?;
        reach.changes_blocks |= running || self.move_to_target_pos_goal.reached;
        Some(reach)
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let world = mob.get_entity().world.load();
        let level_info = world.level_info.load();
        if !level_info.game_rules.mob_griefing {
            false
        } else if self.move_to_target_pos_goal.cooldown > 0 {
            self.move_to_target_pos_goal.cooldown -= 1;
            false
        } else if self.move_to_target_pos_goal.find_target_pos(mob) {
            self.move_to_target_pos_goal.cooldown = to_goal_ticks(MAX_COOLDOWN);
            true
        } else {
            self.move_to_target_pos_goal.cooldown = MoveToTargetPosGoal::<M>::get_interval(mob);
            false
        }
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.move_to_target_pos_goal.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.move_to_target_pos_goal.start(mob);
        self.counter = 0;
    }

    fn stop(&mut self, mob: &dyn Mob) {
        // Assuming fall_distance is AtomicF32/f32
        mob.get_mob_entity()
            .living_entity
            .entity
            .fall_distance
            .store(1.0);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.move_to_target_pos_goal.tick(mob);
        let mob_entity = mob.get_mob_entity();
        let world = mob.get_entity().world.load_full();
        let block_pos = mob.get_entity().block_pos.load();

        let Some(tweak_pos) = self.tweak_to_proper_pos(block_pos, &world) else {
            return;
        };
        if !self.move_to_target_pos_goal.reached {
            return;
        }
        let counter = self.counter;

        if counter > 0 {
            let velocity = mob_entity.living_entity.entity.velocity.load();
            mob_entity
                .living_entity
                .entity
                .set_velocity(Vector3::new(velocity.x, 0.3, velocity.z));
            let mut rng = mob.get_random();
            let mut spread = || (rng.random::<f32>() - 0.5) * 0.08;
            world.spawn_item_particle(
                tweak_pos.0.to_f64() + Vector3::new(0.5, 0.7, 0.5),
                Vector3::new(spread(), spread(), spread()),
                0.15,
                3,
                &ItemStack::new(1, &Item::EGG),
            );
        }

        if counter % 2 == 0 {
            let velocity = mob_entity.living_entity.entity.velocity.load();
            mob_entity
                .living_entity
                .entity
                .set_velocity(Vector3::new(velocity.x, -0.3, velocity.z));
            if counter % 6 == 0 {
                if let Some(stepping) = self.stepping.get() {
                    stepping.tick_stepping(
                        mob,
                        world.clone(),
                        self.move_to_target_pos_goal.target_pos,
                    );
                } else {
                    self.tick_stepping(mob, world.clone(), self.move_to_target_pos_goal.target_pos);
                }
            }
        }

        if counter > 60 {
            // Replace with air, no drops.
            world.set_block_state(&tweak_pos, BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
            world.spawn_particle(
                tweak_pos.0.to_f64() + Vector3::new(0.5, 0.0, 0.5),
                Vector3::new(0.02, 0.02, 0.02),
                0.15,
                20,
                Particle::Poof,
            );
            if let Some(stepping) = self.stepping.get() {
                stepping.on_destroy_block(mob, world, tweak_pos);
            } else {
                self.on_destroy_block(mob, world, tweak_pos);
            }
        }

        self.counter += 1;
    }

    fn should_run_every_tick(&self) -> bool {
        self.move_to_target_pos_goal.should_run_every_tick()
    }

    fn controls(&self) -> Controls {
        self.move_to_target_pos_goal.controls()
    }
}

impl<S: Stepping + Send + Sync, M: MoveToTargetPos + Send + Sync> MoveToTargetPos
    for StepAndDestroyBlockGoal<S, M>
{
    fn is_target_pos(&self, world: &World, block_pos: BlockPos) -> bool {
        world.get_block(&block_pos).id == self.target_block.id
            && world.get_block_state(&block_pos.up()).is_air()
            && world.get_block_state(&block_pos.up_height(2)).is_air()
    }
}

impl<S: Stepping + Send + Sync, M: MoveToTargetPos + Send + Sync> Stepping
    for StepAndDestroyBlockGoal<S, M>
{
    fn tick_stepping(&self, _mob: &dyn Mob, _world: Arc<World>, _block_pos: BlockPos) {}

    fn on_destroy_block(&self, _mob: &dyn Mob, _world: Arc<World>, _block_pos: BlockPos) {}
}
