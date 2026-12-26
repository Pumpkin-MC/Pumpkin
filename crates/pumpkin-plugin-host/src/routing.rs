//! Checks additional regions reached through a player, a mount or a ray.

use crate::HostResult;
use pumpkin_core::{entity::Entity, world::World};
use pumpkin_scheduler::{RegionContext, RegionInvocation, RegionRoute, SchedulerError};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};

pub fn regional(world: &World) -> bool {
    world
        .server
        .upgrade()
        .is_some_and(|server| server.advanced_config.world.region_tick_scheduler)
}

fn enter(world: &World, route: RegionRoute) -> HostResult<RegionInvocation<()>, String> {
    let context = RegionContext::current().ok_or("Live resource access requires a region task")?;
    context
        .with_region(route, || {
            let selected = RegionContext::current().ok_or(SchedulerError::InactiveRegionContext)?;
            world.regions().owner(route)?.enter(&selected)
        })
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string())
}

pub fn enter_entity(entity: &Entity) -> HostResult<RegionInvocation<()>, String> {
    if entity.is_removed() {
        return Err("Entity has been removed".into());
    }
    let world = entity.world.load_full();
    let route = world
        .regions()
        .published_region_for_member(entity.region_member())
        .ok_or("Entity has no published region owner")?;
    enter(&world, route)
}

pub fn check_area(world: &World, min: BlockPos, max: BlockPos) -> HostResult<(), String> {
    if regional(world) {
        let a = min.chunk_position();
        let b = max.chunk_position();
        let routes = world
            .regions()
            .owners_in_area(
                Vector2::new(a.x.min(b.x), a.y.min(b.y)),
                Vector2::new(a.x.max(b.x), a.y.max(b.y)),
            )
            .ok_or("Area has unpublished region owners")?;
        for route in routes {
            enter(world, route)?;
        }
    }
    Ok(())
}

pub fn check_trace(
    world: &World,
    start: Vector3<f64>,
    end: Vector3<f64>,
) -> HostResult<(), String> {
    if !start.is_finite() || !end.is_finite() {
        return Err("Ray endpoints must be finite".into());
    }
    if start == end {
        return Ok(());
    }
    check_area(
        world,
        BlockPos::floored_v(Vector3::new(
            start.x.min(end.x) - 1.0,
            start.y.min(end.y) - 1.0,
            start.z.min(end.z) - 1.0,
        )),
        BlockPos::floored_v(Vector3::new(
            start.x.max(end.x) + 1.0,
            start.y.max(end.y) + 1.0,
            start.z.max(end.z) + 1.0,
        )),
    )
}

pub fn enter_block_update(
    world: &World,
    pos: BlockPos,
) -> HostResult<Vec<RegionInvocation<()>>, String> {
    if !regional(world) {
        return Ok(Vec::new());
    }
    // Neighbor updates can reach loaded chunks beyond the target.
    let min = BlockPos::new(
        pos.0.x.saturating_sub(17),
        pos.0.y,
        pos.0.z.saturating_sub(17),
    );
    let max = BlockPos::new(
        pos.0.x.saturating_add(17),
        pos.0.y,
        pos.0.z.saturating_add(17),
    );
    world
        .regions()
        .block_update_owners(
            pos.chunk_position(),
            min.chunk_position(),
            max.chunk_position(),
        )
        .ok_or("A region needed for this block update is unavailable")?
        .into_iter()
        .map(|route| enter(world, route))
        .collect()
}
