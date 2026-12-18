use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use super::{goal_utils, random_pos};
use crate::entity::ai::brain::BrainState;
use crate::entity::ai::pathfinder::pathfinding_context::PathfindingContext;
use crate::entity::mob::Mob;
use crate::world::World;

/// Like [`super::default_random_pos::get_pos`], but the candidate is pushed up out of solid blocks
/// and water is rejected.
#[must_use]
pub fn get_pos(mob: &dyn Mob, horizontal_dist: i32, vertical_dist: i32) -> Option<Vector3<f64>> {
    get_pos_with_brain(mob, horizontal_dist, vertical_dist, None)
}

#[must_use]
pub fn get_pos_with_brain(
    mob: &dyn Mob,
    horizontal_dist: i32,
    vertical_dist: i32,
    brain: Option<&BrainState>,
) -> Option<Vector3<f64>> {
    get_pos_weighted(mob, horizontal_dist, vertical_dist, |pos| {
        goal_utils::walk_target_value(mob, &pos, brain)
    })
}

#[must_use]
pub fn get_pos_weighted(
    mob: &dyn Mob,
    horizontal_dist: i32,
    vertical_dist: i32,
    weight: impl Fn(BlockPos) -> f64,
) -> Option<Vector3<f64>> {
    let restrict = goal_utils::mob_restricted(mob, f64::from(horizontal_dist));
    let world = mob.get_entity().world.load_full();
    let block_pos = mob.get_entity().block_pos.load();
    let mut context = PathfindingContext::new(
        Vector3::new(block_pos.0.x, block_pos.0.y, block_pos.0.z),
        world.clone(),
    );
    let mut rng = mob.get_random();

    random_pos::generate_random_pos(
        || {
            let direction =
                random_pos::generate_random_direction(&mut rng, horizontal_dist, vertical_dist);
            let pos = toward_direction(
                mob,
                &world,
                f64::from(horizontal_dist),
                restrict,
                direction,
                &mut rng,
            )?;
            move_pos_up_out_of_solid(mob, &world, &mut context, pos)
        },
        |pos| weight(*pos),
    )
}

#[must_use]
pub fn get_pos_towards(
    mob: &dyn Mob,
    horizontal_dist: i32,
    vertical_dist: i32,
    towards_pos: Vector3<f64>,
) -> Option<Vector3<f64>> {
    get_pos_in_direction(
        mob,
        0.0,
        f64::from(horizontal_dist),
        vertical_dist,
        towards_pos - mob.get_entity().pos.load(),
        None,
    )
}

#[must_use]
pub fn get_pos_away(
    mob: &dyn Mob,
    horizontal_dist: i32,
    vertical_dist: i32,
    away_from: Vector3<f64>,
) -> Option<Vector3<f64>> {
    get_pos_away_with_brain(mob, horizontal_dist, vertical_dist, away_from, None)
}

#[must_use]
pub fn get_pos_away_with_brain(
    mob: &dyn Mob,
    horizontal_dist: i32,
    vertical_dist: i32,
    away_from: Vector3<f64>,
    brain: Option<&BrainState>,
) -> Option<Vector3<f64>> {
    get_pos_away_between_with_brain(
        mob,
        0.0,
        f64::from(horizontal_dist),
        vertical_dist,
        away_from,
        brain,
    )
}

/// A position between `min_horizontal_dist` and `max_horizontal_dist` away from `away_from`.
#[must_use]
pub fn get_pos_away_between(
    mob: &dyn Mob,
    min_horizontal_dist: f64,
    max_horizontal_dist: f64,
    vertical_dist: i32,
    away_from: Vector3<f64>,
) -> Option<Vector3<f64>> {
    get_pos_away_between_with_brain(
        mob,
        min_horizontal_dist,
        max_horizontal_dist,
        vertical_dist,
        away_from,
        None,
    )
}

#[must_use]
pub fn get_pos_away_between_with_brain(
    mob: &dyn Mob,
    min_horizontal_dist: f64,
    max_horizontal_dist: f64,
    vertical_dist: i32,
    away_from: Vector3<f64>,
    brain: Option<&BrainState>,
) -> Option<Vector3<f64>> {
    let mut away_direction = mob.get_entity().pos.load() - away_from;
    if away_direction.length() == 0.0 {
        let mut rng = mob.get_random();
        away_direction = Vector3::new(rng.random::<f64>() - 0.5, 0.0, rng.random::<f64>() - 0.5);
    }
    get_pos_in_direction(
        mob,
        min_horizontal_dist,
        max_horizontal_dist,
        vertical_dist,
        away_direction,
        brain,
    )
}

fn get_pos_in_direction(
    mob: &dyn Mob,
    min_horizontal_dist: f64,
    max_horizontal_dist: f64,
    vertical_dist: i32,
    direction: Vector3<f64>,
    brain: Option<&BrainState>,
) -> Option<Vector3<f64>> {
    let restrict = goal_utils::mob_restricted(mob, max_horizontal_dist);
    let world = mob.get_entity().world.load_full();
    let block_pos = mob.get_entity().block_pos.load();
    let mut context = PathfindingContext::new(
        Vector3::new(block_pos.0.x, block_pos.0.y, block_pos.0.z),
        world.clone(),
    );
    let mut rng = mob.get_random();

    random_pos::generate_random_pos(
        || {
            let offset = random_pos::generate_random_direction_within_radians(
                &mut rng,
                min_horizontal_dist,
                max_horizontal_dist,
                vertical_dist,
                0,
                direction.x,
                direction.z,
                std::f64::consts::FRAC_PI_2,
            )?;
            let pos =
                toward_direction(mob, &world, max_horizontal_dist, restrict, offset, &mut rng)?;
            move_pos_up_out_of_solid(mob, &world, &mut context, pos)
        },
        |pos| goal_utils::walk_target_value(mob, pos, brain),
    )
}

#[must_use]
pub fn move_pos_up_out_of_solid(
    mob: &dyn Mob,
    world: &World,
    context: &mut PathfindingContext,
    pos: BlockPos,
) -> Option<BlockPos> {
    let max_y = world.dimension.min_y + world.dimension.height - 1;
    let pos = random_pos::move_up_out_of_solid(pos, max_y, |candidate| {
        goal_utils::is_solid(world, candidate)
    });
    (!goal_utils::is_water(world, &pos) && !goal_utils::has_malus(mob, context, &pos))
        .then_some(pos)
}

/// Unlike the default variant, the malus check is left to [`move_pos_up_out_of_solid`].
pub fn toward_direction(
    mob: &dyn Mob,
    world: &World,
    horizontal_dist: f64,
    restrict: bool,
    direction: Vector3<i32>,
    rng: &mut impl rand::RngExt,
) -> Option<BlockPos> {
    let pos =
        random_pos::generate_random_pos_toward_direction(mob, horizontal_dist, rng, direction);
    (!goal_utils::is_outside_limits(&pos, world)
        && !goal_utils::is_restricted(restrict, mob, &pos)
        && !goal_utils::is_not_stable(mob, world, &pos))
    .then_some(pos)
}
