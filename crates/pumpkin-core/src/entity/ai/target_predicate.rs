use pumpkin_data::data_component_impl::MobVisibilityImpl;
use pumpkin_util::Difficulty;

use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use crate::world::World;
use std::sync::Arc;

pub const MIN_DISTANCE: f64 = 2.0;

thread_local! {
    static PARALLEL_VISIBILITY_CAP_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Caps mob visibility scaling to `1.0x` on the current worker thread while executing
/// parallel entity islands planned before any `mob_visibility > 1.0` item was equipped.
pub(crate) struct ParallelVisibilityCapGuard(std::marker::PhantomData<*const ()>);

impl ParallelVisibilityCapGuard {
    #[must_use]
    pub(crate) fn enter() -> Self {
        PARALLEL_VISIBILITY_CAP_DEPTH.with(|depth| depth.set(depth.get() + 1));
        Self(std::marker::PhantomData)
    }
}

impl Drop for ParallelVisibilityCapGuard {
    fn drop(&mut self) {
        PARALLEL_VISIBILITY_CAP_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

fn caps_mob_visibility_to_base() -> bool {
    PARALLEL_VISIBILITY_CAP_DEPTH.with(|depth| depth.get() > 0)
}

// Once any entity equips a visibility-amplifying item (> 1.0), fall back to MAX_VISIBILITY,
// unless this worker is executing a parallel island planned before that equip.
pub(crate) fn max_player_distance(range: f64) -> f64 {
    let scale = if caps_mob_visibility_to_base()
        || !pumpkin_inventory::entity_equipment::has_high_mob_visibility_equipped()
    {
        1.0
    } else {
        f64::from(MobVisibilityImpl::MAX_VISIBILITY)
    };
    (range * scale).max(MIN_DISTANCE)
}

pub type PredicateFn = dyn Fn(&LivingEntity, &World) -> bool + Send + Sync;

pub struct TargetPredicate {
    pub attackable: bool,
    pub base_max_distance: f64,
    pub respects_visibility: bool,
    pub use_distance_scaling_factor: bool,
    pub predicate: Option<Arc<PredicateFn>>,
}

impl Default for TargetPredicate {
    fn default() -> Self {
        Self {
            attackable: true,
            base_max_distance: -1.0,
            respects_visibility: true,
            use_distance_scaling_factor: true,
            predicate: None,
        }
    }
}

impl TargetPredicate {
    fn new(attackable: bool) -> Self {
        Self {
            attackable,
            ..Default::default()
        }
    }

    #[must_use]
    pub fn create_attackable() -> Self {
        Self::new(true)
    }

    #[must_use]
    pub fn create_non_attackable() -> Self {
        Self::new(false)
    }

    #[must_use]
    pub fn copy(&self) -> Self {
        Self {
            attackable: self.attackable,
            base_max_distance: self.base_max_distance,
            respects_visibility: self.respects_visibility,
            use_distance_scaling_factor: self.use_distance_scaling_factor,
            predicate: self.predicate.clone(),
        }
    }

    #[must_use]
    pub const fn set_base_max_distance(mut self, base_max_distance: f64) -> Self {
        self.base_max_distance = base_max_distance;
        self
    }

    #[must_use]
    pub const fn ignore_visibility(mut self) -> Self {
        self.respects_visibility = false;
        self
    }

    #[must_use]
    pub const fn ignore_distance_scaling_factor(mut self) -> Self {
        self.use_distance_scaling_factor = false;
        self
    }

    pub fn set_predicate<F>(&mut self, predicate: F)
    where
        F: Fn(&LivingEntity, &World) -> bool + Send + Sync + 'static,
    {
        self.predicate = Some(Arc::new(predicate));
    }

    pub fn test(
        &self,
        world: &World,
        tester: Option<&dyn EntityBase>,
        target: &dyn EntityBase,
    ) -> bool {
        self.test_with_alliance(world, tester, target, |tester, target| {
            tester.is_allied_to(target)
        })
    }

    pub fn test_with_alliance(
        &self,
        world: &World,
        tester: Option<&dyn EntityBase>,
        target: &dyn EntityBase,
        is_allied: impl FnOnce(&dyn EntityBase, &dyn EntityBase) -> bool,
    ) -> bool {
        let Some(target_living) = target.get_living_entity() else {
            return false;
        };

        if tester.is_some_and(|t| t.get_entity().entity_id == target.get_entity().entity_id) {
            return false;
        }

        if !target.can_be_seen_by_anyone() {
            return false;
        }

        // Vanilla runs the selector before the attack, range and sight checks.
        if let Some(predicate) = &self.predicate
            && !predicate(target_living, world)
        {
            return false;
        }

        let Some(tester) = tester else {
            // Without a tester only the plain "can be seen as enemy" rule applies.
            return !(self.attackable
                && (!target.can_be_seen_as_enemy()
                    || world.level_info.load().difficulty == Difficulty::Peaceful));
        };
        let Some(tester_living) = tester.get_living_entity() else {
            return false;
        };

        if self.attackable
            && (!tester.get_mob().map_or_else(
                || tester_living.can_attack(target),
                |mob| mob.can_attack(target),
            ) || is_allied(tester, target))
        {
            return false;
        }

        if self.base_max_distance > 0.0 {
            let dist_sq = tester
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&target.get_entity().pos.load());

            let modifier = if self.use_distance_scaling_factor {
                let limit = max_player_distance(self.base_max_distance);
                if dist_sq > limit * limit {
                    return false;
                }
                let vis = target_living.visibility_percent(Some(tester.get_entity().entity_type));
                if caps_mob_visibility_to_base() {
                    vis.min(1.0)
                } else {
                    vis
                }
            } else {
                1.0
            };
            let max_dist = (self.base_max_distance * modifier).max(MIN_DISTANCE);
            if dist_sq > max_dist * max_dist {
                return false;
            }
        }

        if self.respects_visibility
            && let Some(mob) = tester.get_mob()
            && !mob.has_line_of_sight(target.get_entity())
        {
            return false;
        }

        true
    }
}
