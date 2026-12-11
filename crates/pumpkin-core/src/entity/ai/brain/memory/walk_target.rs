use std::sync::Arc;

use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::EntityBase;

use super::position_tracker::{BlockPosTracker, EntityTracker, PositionTracker};

#[derive(Debug)]
pub struct WalkTarget {
    target: Arc<dyn PositionTracker>,
    speed_modifier: f32,
    close_enough_dist: i32,
    exact_reach_sq: Option<f64>,
}

impl WalkTarget {
    #[must_use]
    pub const fn new(
        target: Arc<dyn PositionTracker>,
        speed_modifier: f32,
        close_enough_dist: i32,
    ) -> Self {
        Self {
            target,
            speed_modifier,
            close_enough_dist,
            exact_reach_sq: None,
        }
    }

    #[must_use]
    pub fn with_exact_reach(mut self, max_distance: f64) -> Self {
        self.exact_reach_sq = Some(max_distance * max_distance);
        self
    }

    #[must_use]
    pub fn from_block_pos(target: BlockPos, speed_modifier: f32, close_enough_dist: i32) -> Self {
        Self::new(
            Arc::new(BlockPosTracker::new(target)),
            speed_modifier,
            close_enough_dist,
        )
    }

    #[must_use]
    pub fn from_vec(target: Vector3<f64>, speed_modifier: f32, close_enough_dist: i32) -> Self {
        Self::new(
            Arc::new(BlockPosTracker::new(BlockPos::floored_v(target))),
            speed_modifier,
            close_enough_dist,
        )
    }

    #[must_use]
    pub fn from_entity(
        target: Arc<dyn EntityBase>,
        speed_modifier: f32,
        close_enough_dist: i32,
    ) -> Self {
        Self::new(
            Arc::new(EntityTracker::new(target, false)),
            speed_modifier,
            close_enough_dist,
        )
    }

    #[must_use]
    pub fn target(&self) -> &Arc<dyn PositionTracker> {
        &self.target
    }

    #[must_use]
    pub const fn speed_modifier(&self) -> f32 {
        self.speed_modifier
    }

    #[must_use]
    pub const fn close_enough_dist(&self) -> i32 {
        self.close_enough_dist
    }

    #[must_use]
    pub const fn exact_reach_sq(&self) -> Option<f64> {
        self.exact_reach_sq
    }
}
