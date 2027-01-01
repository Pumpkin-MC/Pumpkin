use super::poi;
use pumpkin_data::{
    Block, BlockDirection, BlockState, BlockStateId,
    block_properties::{HorizontalAxis, NetherPortalLikeProperties},
    fluid::Fluid,
    tag,
    tag::Taggable,
};
use pumpkin_util::math::{
    boundingbox::{BoundingBox, EntityDimensions},
    position::BlockPos,
    vector2::Vector2,
    vector3::Vector3,
};
use pumpkin_world::{
    chunk::{
        ChunkHeightmapType,
        io::{FileIO, LoadedData},
    },
    level::UnloadHold,
    world::BlockFlags,
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

use crate::{
    entity::EntityBase,
    world::{World, poi_scan},
};

const NETHER_PORTAL_RADIUS: i32 = 16;
const OVERWORLD_PORTAL_RADIUS: i32 = 128;
const CREATE_PORTAL_RADIUS: i32 = 16;

#[derive(Debug, Clone)]
pub struct PortalSearchResult {
    pub lower_corner: BlockPos,
    pub axis: HorizontalAxis,
    pub width: u32,
    pub height: u32,
}

impl PortalSearchResult {
    /// The largest rectangle of the portal block at `pos`, vanilla
    /// `BlockUtil.getLargestRectangleAround`. `None` if `pos` holds no portal.
    pub(super) async fn load_around(
        world: &World,
        pos: BlockPos,
    ) -> Result<Option<Self>, Vector2<i32>> {
        // The rectangle only reaches along the portal axis. Fetch exactly the missing
        // columns and abort if a previously fetched chunk disappears during a later load.
        let mut fetched = FxHashSet::default();
        loop {
            let missing = {
                let _hold = world.level.hold_unloads();
                match Self::around_loaded(world, pos) {
                    Ok(portal) => return Ok(portal),
                    Err(chunk) => chunk,
                }
            };
            if !fetched.insert(missing) {
                return Err(missing);
            }
            world
                .level
                .try_get_or_fetch_chunk(missing, |_| ())
                .await
                .ok_or(missing)?;
        }
    }

    fn around_loaded(world: &World, pos: BlockPos) -> Result<Option<Self>, Vector2<i32>> {
        let get_state = |pos: &BlockPos| match world.get_block_state_id_if_loaded(pos) {
            Some(state) => Ok(state),
            None if world.is_in_build_limit(*pos) => Err(pos.chunk_position()),
            None => Ok(BlockStateId::AIR),
        };
        let state = get_state(&pos)?;
        if state.to_block() != &Block::NETHER_PORTAL {
            return Ok(None);
        }
        let axis = NetherPortalLikeProperties::from_state_id(state).axis;
        Self::largest_rectangle(pos, axis, |pos| Ok(get_state(pos)? == state)).map(Some)
    }

    fn largest_rectangle<E>(
        center: BlockPos,
        axis: HorizontalAxis,
        is_portal: impl Fn(&BlockPos) -> Result<bool, E>,
    ) -> Result<Self, E> {
        let right = match axis {
            HorizontalAxis::X => BlockDirection::East,
            HorizontalAxis::Z => BlockDirection::South,
        }
        .to_offset();
        let up = BlockDirection::Up.to_offset();
        let limit = |start: BlockPos, direction: Vector3<i32>, limit: i32| -> Result<i32, E> {
            for step in 1..=limit {
                if !is_portal(&start.offset(direction * step))? {
                    return Ok(step - 1);
                }
            }
            Ok(limit)
        };

        let max_width = NetherPortal::MAX_WIDTH as i32;
        let max_height = NetherPortal::MAX_HEIGHT as i32;
        let left_count = limit(center, right * -1, max_width)?;
        let right_count = limit(center, right, max_width)?;

        // How far each column reaches below and above the center row. A column never reaches
        // further than its neighbour towards the center.
        let center_reach = (
            limit(center, up * -1, max_height)?,
            limit(center, up, max_height)?,
        );
        let reach_along = |direction: Vector3<i32>, count: i32| {
            let mut last = center_reach;
            (1..=count)
                .map(|step| {
                    let column = center.offset(direction * step);
                    last = (limit(column, up * -1, last.0)?, limit(column, up, last.1)?);
                    Ok(last)
                })
                .collect::<Result<Vec<_>, E>>()
        };
        let mut columns = reach_along(right * -1, left_count)?;
        columns.reverse();
        columns.push(center_reach);
        columns.extend(reach_along(right, right_count)?);

        let mut best = (0, 0, 0, 0);
        for below in 0..=center_reach.0 {
            let heights: Vec<i32> = columns
                .iter()
                .map(|&(down, up)| if below <= down { up + 1 + below } else { 0 })
                .collect();
            let (start, width, height) = Self::max_rectangle(&heights);
            if width * height > best.2 * best.3 {
                best = (start, below, width, height);
            }
        }
        let (start, below, width, height) = best;
        Ok(Self {
            lower_corner: center.offset(right * (start - left_count) + up * -below),
            axis,
            width: width as u32,
            height: height as u32,
        })
    }

    /// The start, width and height of the largest rectangle standing on the base of `heights`.
    /// Vanilla `BlockUtil.getMaxRectangleLocation`, including which of equal ones wins.
    fn max_rectangle(heights: &[i32]) -> (i32, i32, i32) {
        let mut best = (0, 0, 0);
        let mut stack = vec![0];
        for column in 1..=heights.len() {
            let height = heights.get(column).copied().unwrap_or(0);
            while let Some(&top) = stack.last() {
                if height >= heights[top] {
                    break;
                }
                stack.pop();
                let start = stack.last().map_or(0, |previous| previous + 1);
                let width = (column - start) as i32;
                if heights[top] * width > best.1 * best.2 {
                    best = (start as i32, width, heights[top]);
                }
            }
            stack.push(column);
        }
        best
    }

    #[must_use]
    pub fn get_teleport_position(&self) -> Vector3<f64> {
        let x = f64::from(self.lower_corner.0.x);
        let y = f64::from(self.lower_corner.0.y);
        let z = f64::from(self.lower_corner.0.z);

        match self.axis {
            HorizontalAxis::X => Vector3::new(x + f64::from(self.width) / 2.0, y, z + 0.5),
            HorizontalAxis::Z => Vector3::new(x + 0.5, y, z + f64::from(self.width) / 2.0),
        }
    }

    /// The yaw turn when teleporting from a portal on `source_axis` to this one.
    /// Vanilla `createDimensionTransition` turns by 90 for either change of axis.
    #[must_use]
    pub fn teleport_yaw_turn(&self, source_axis: HorizontalAxis) -> f32 {
        if source_axis == self.axis { 0.0 } else { 90.0 }
    }

    #[must_use]
    pub fn entity_pos_in_portal(
        &self,
        entity_pos: Vector3<f64>,
        dimensions: &EntityDimensions,
    ) -> Vector3<f64> {
        let portal_width = f64::from(self.width) - f64::from(dimensions.width);
        let portal_height = f64::from(self.height) - f64::from(dimensions.height);
        let lower = self.lower_corner.0;

        let axis_progress = if portal_width > 0.0 {
            let axis_coord = match self.axis {
                HorizontalAxis::X => entity_pos.x,
                HorizontalAxis::Z => entity_pos.z,
            };
            let lower_axis = match self.axis {
                HorizontalAxis::X => f64::from(lower.x),
                HorizontalAxis::Z => f64::from(lower.z),
            };
            let offset = axis_coord - (lower_axis + f64::from(dimensions.width) / 2.0);
            (offset / portal_width).clamp(0.0, 1.0)
        } else {
            0.5
        };

        let y_progress = if portal_height > 0.0 {
            let offset = entity_pos.y - f64::from(lower.y);
            (offset / portal_height).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let perp_offset = match self.axis {
            HorizontalAxis::X => entity_pos.z - (f64::from(lower.z) + 0.5),
            HorizontalAxis::Z => entity_pos.x - (f64::from(lower.x) + 0.5),
        };

        Vector3::new(axis_progress, y_progress, perp_offset)
    }

    #[must_use]
    pub fn calculate_exit_position(
        &self,
        relative_pos: Vector3<f64>,
        dimensions: &EntityDimensions,
    ) -> Vector3<f64> {
        let portal_width = f64::from(self.width) - f64::from(dimensions.width);
        let portal_height = f64::from(self.height) - f64::from(dimensions.height);
        let lower = self.lower_corner.0;

        // Vanilla keeps the signed difference even when the entity is larger than the exit.
        let axis_offset = f64::from(dimensions.width) / 2.0 + portal_width * relative_pos.x;
        let y_offset = portal_height * relative_pos.y;

        match self.axis {
            HorizontalAxis::X => Vector3::new(
                f64::from(lower.x) + axis_offset,
                f64::from(lower.y) + y_offset,
                f64::from(lower.z) + 0.5 + relative_pos.z,
            ),
            HorizontalAxis::Z => Vector3::new(
                f64::from(lower.x) + 0.5 + relative_pos.z,
                f64::from(lower.y) + y_offset,
                f64::from(lower.z) + axis_offset,
            ),
        }
    }

    /// Vanilla `PortalShape.findCollisionFreePosition`.
    pub async fn find_collision_free_position(
        world: &World,
        entity: &dyn EntityBase,
        bottom_center: Vector3<f64>,
        dimensions: &EntityDimensions,
    ) -> Option<Vector3<f64>> {
        if dimensions.width > 4.0 || dimensions.height > 4.0 {
            return Some(bottom_center);
        }
        let width = f64::from(dimensions.width);
        let height = f64::from(dimensions.height);
        let center = bottom_center.add_raw(0.0, height / 2.0, 0.0);
        let allowed_centers = BoundingBox::of_size(center, width, 0.0, width)
            .expand_towards(0.0, 1.0, 0.0)
            .expand_all(1.0e-6);
        let size = Vector3::new(width, height, width);
        let bounds = allowed_centers.expand(size.x, size.y, size.z);
        let _hold =
            NetherPortal::load_chunks(world, bounds.min_block_pos(), bounds.max_block_pos())
                .await?;
        let free = world.find_free_position(entity, &allowed_centers, center, size);
        Some(free.map_or(bottom_center, |position| {
            position.add_raw(0.0, -height / 2.0, 0.0)
        }))
    }
}

pub struct NetherPortal {
    axis: HorizontalAxis,
    found_portal_blocks: u32,
    negative_direction: BlockDirection,
    lower_conor: BlockPos,
    width: u32,
    height: u32,
}

impl NetherPortal {
    const MIN_WIDTH: u32 = 2;
    const MAX_WIDTH: u32 = 21;
    const MAX_HEIGHT: u32 = 21;
    const MIN_HEIGHT: u32 = 3;

    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.width >= Self::MIN_WIDTH
            && self.width <= Self::MAX_WIDTH
            && self.height >= Self::MIN_HEIGHT
            && self.height <= Self::MAX_HEIGHT
    }

    #[must_use]
    pub const fn was_already_valid(&self) -> bool {
        self.is_valid() && self.found_portal_blocks == self.width * self.height
    }

    pub fn create(&self, world: &Arc<World>) {
        let mut props = NetherPortalLikeProperties::default(&Block::NETHER_PORTAL);
        props.axis = self.axis;
        let state = props.to_state_id(&Block::NETHER_PORTAL);
        let blocks = BlockPos::iterate(
            self.lower_conor,
            self.lower_conor
                .offset_dir(BlockDirection::Up.to_offset(), self.height as i32 - 1)
                .offset_dir(self.negative_direction.to_offset(), self.width as i32 - 1),
        );

        for pos in blocks {
            world.set_block_state(
                &pos,
                state,
                BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
            );
            world
                .portal_poi
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .add_portal(pos);
            world.mark_poi_active();
        }
    }

    pub fn get_new_portal(
        world: &World,
        pos: &BlockPos,
        first_axis: HorizontalAxis,
    ) -> Option<Self> {
        if let Some(portal) = Self::get_on_axis(world, pos, first_axis)
            && portal.is_valid()
            && portal.found_portal_blocks == 0
        {
            return Some(portal);
        }
        let next_axis = if first_axis == HorizontalAxis::X {
            HorizontalAxis::Z
        } else {
            HorizontalAxis::X
        };
        if let Some(portal) = Self::get_on_axis(world, pos, next_axis)
            && portal.is_valid()
            && portal.found_portal_blocks == 0
        {
            return Some(portal);
        }
        None
    }

    pub fn get_on_axis(world: &World, pos: &BlockPos, axis: HorizontalAxis) -> Option<Self> {
        let direction = if axis == HorizontalAxis::X {
            BlockDirection::West
        } else {
            BlockDirection::South
        };
        let cornor = Self::get_lower_cornor(world, direction, pos)?;
        let width = Self::get_width(world, &cornor, direction);
        if !(Self::MIN_WIDTH..=Self::MAX_WIDTH).contains(&width) {
            return None;
        }
        let mut found_portal_blocks = 0;
        let height = Self::get_height(world, &cornor, direction, width, &mut found_portal_blocks)?;
        Some(Self {
            axis,
            found_portal_blocks,
            negative_direction: direction,
            lower_conor: cornor,
            width,
            height,
        })
    }

    fn get_lower_cornor(
        world: &World,
        direction: BlockDirection,
        pos: &BlockPos,
    ) -> Option<BlockPos> {
        let limit_y = (pos.0.y - Self::MAX_HEIGHT as i32).max(world.min_y);
        let mut pos = *pos;
        while pos.0.y > limit_y {
            let (block, state) = world.get_block_and_state(&pos.down());
            if !Self::valid_state_inside_portal(block, state) {
                break;
            }
            pos = pos.down();
        }
        let neg_dir = direction.opposite();
        let width = (Self::get_width(world, &pos, neg_dir) as i32) - 1;
        if width < 0 {
            return None;
        }
        Some(pos.offset_dir(neg_dir.to_offset(), width))
    }

    fn get_width(
        world: &World,
        original_lower_corner: &BlockPos,
        negative_dir: BlockDirection,
    ) -> u32 {
        let mut lower_corner;
        for i in 0..=Self::MAX_WIDTH {
            lower_corner = original_lower_corner.offset_dir(negative_dir.to_offset(), i as i32);
            let (block, block_state) = world.get_block_and_state(&lower_corner);
            if !Self::valid_state_inside_portal(block, block_state) {
                if !Self::is_frame(block) {
                    break;
                }
                return i;
            }
            let block = world.get_block(&lower_corner.down());
            if !Self::is_frame(block) {
                break;
            }
        }
        0
    }

    fn get_height(
        world: &World,
        lower_corner: &BlockPos,
        negative_dir: BlockDirection,
        width: u32,
        found_portal_blocks: &mut u32,
    ) -> Option<u32> {
        let height = Self::get_potential_height(
            world,
            lower_corner,
            negative_dir,
            width,
            found_portal_blocks,
        );
        if !(Self::MIN_HEIGHT..=Self::MAX_HEIGHT).contains(&height)
            || !Self::is_horizontal_frame_valid(world, lower_corner, negative_dir, width, height)
        {
            return None;
        }
        Some(height)
    }

    fn get_potential_height(
        world: &World,
        lower_corner: &BlockPos,
        negative_dir: BlockDirection,
        width: u32,
        found_portal_blocks: &mut u32,
    ) -> u32 {
        for i in 0..Self::MAX_HEIGHT as i32 {
            let mut pos = lower_corner
                .offset_dir(BlockDirection::Up.to_offset(), i)
                .offset_dir(negative_dir.to_offset(), -1);
            if !Self::is_frame(world.get_block(&pos)) {
                return i as u32;
            }

            pos = lower_corner
                .offset_dir(BlockDirection::Up.to_offset(), i)
                .offset_dir(negative_dir.to_offset(), width as i32);
            if !Self::is_frame(world.get_block(&pos)) {
                return i as u32;
            }

            for j in 0..width {
                pos = lower_corner
                    .offset_dir(BlockDirection::Up.to_offset(), i)
                    .offset_dir(negative_dir.to_offset(), j as i32);
                let (block, block_state) = world.get_block_and_state(&pos);
                if !Self::valid_state_inside_portal(block, block_state) {
                    return i as u32;
                }
                if block == &Block::NETHER_PORTAL {
                    *found_portal_blocks += 1;
                }
            }
        }
        21
    }

    fn is_horizontal_frame_valid(
        world: &World,
        lower_corner: &BlockPos,
        dir: BlockDirection,
        width: u32,
        height: u32,
    ) -> bool {
        let mut pos;
        for i in 0..width {
            pos = lower_corner
                .offset_dir(BlockDirection::Up.to_offset(), height as i32)
                .offset_dir(dir.to_offset(), i as i32);
            if !Self::is_frame(world.get_block(&pos)) {
                return false;
            }
        }
        true
    }

    fn valid_state_inside_portal(block: &Block, state: &BlockState) -> bool {
        state.is_air()
            || block.has_tag(&tag::Block::MINECRAFT_FIRE)
            || block == &Block::NETHER_PORTAL
    }

    #[must_use]
    pub fn is_frame(block: &Block) -> bool {
        block.has_tag(&tag::Block::MINECRAFT_NETHER_PORTAL_FRAME)
    }

    /// Vanilla `PortalForcer.findClosestPortalPosition`. Also loads the chunks its portal reaches.
    ///
    /// # Errors
    /// Returns the coordinates of a chunk that could not be loaded to resolve the exit.
    pub async fn find_closest_portal(
        world: &Arc<World>,
        target_pos: BlockPos,
        to_nether: bool,
        checked_chunks: &mut FxHashSet<Vector2<i32>>,
    ) -> Result<Option<(BlockPos, PortalSearchResult)>, Vector2<i32>> {
        let radius = if to_nether {
            NETHER_PORTAL_RADIUS
        } else {
            OVERWORLD_PORTAL_RADIUS
        };

        let mut candidates =
            Self::portal_candidates(world, target_pos, radius, checked_chunks).await?;
        candidates.retain(|pos| world.is_in_build_limit(*pos) && Self::is_in_border(world, pos));

        candidates.sort_by_key(|pos| {
            let chunk = pos.chunk_position();
            // Vanilla visits chunk X within each Z row and keeps the first tied POI.
            (
                pos.0
                    .squared_distance_to(target_pos.0.x, target_pos.0.y, target_pos.0.z),
                pos.0.y,
                chunk.y,
                chunk.x,
            )
        });

        for pos in candidates {
            if let Some(portal) = PortalSearchResult::load_around(world, pos).await?
                && Self::is_in_border(world, &pos)
            {
                return Ok(Some((pos, portal)));
            }
        }
        Ok(None)
    }

    /// Scans the saved chunks around `center` for points of interest, once per session. Worlds
    /// from elsewhere can lack the records. Reads from disk, so no chunk is generated.
    async fn portal_candidates(
        world: &Arc<World>,
        center: BlockPos,
        radius: i32,
        checked_chunks: &mut FxHashSet<Vector2<i32>>,
    ) -> Result<Vec<BlockPos>, Vector2<i32>> {
        let level = &world.level;
        let unchecked: Vec<_> = Self::chunks_between(
            center.add(-radius, 0, -radius),
            center.add(radius, 0, radius),
        )
        .filter(|pos| !checked_chunks.contains(pos))
        .collect();
        let saved: Vec<_> = unchecked
            .iter()
            .copied()
            .filter(|pos| !level.is_chunk_loaded(pos))
            .collect();
        let mut records = FxHashMap::default();
        if !saved.is_empty() {
            // fetch_chunks emits one reply per requested position. A failed I/O task
            // can drop a reply, which must not be mistaken for an absent chunk.
            let (sender, mut receiver) = tokio::sync::mpsc::channel(saved.len());
            level
                .chunk_saver
                .fetch_chunks(&level.level_folder, &saved, sender)
                .await;
            while let Ok(result) = receiver.try_recv() {
                let (pos, chunk) = match result {
                    LoadedData::Loaded(chunk) => (Vector2::new(chunk.x, chunk.z), Some(chunk)),
                    LoadedData::Missing(pos) => (pos, None),
                    LoadedData::Error((pos, error)) => {
                        tracing::warn!("Failed to read chunk {pos:?} for portals: {error}");
                        return Err(pos);
                    }
                };
                records.insert(pos, chunk);
            }
            if let Some(pos) = saved.into_iter().find(|pos| !records.contains_key(pos)) {
                return Err(pos);
            }
        }
        // Both scanning palettes and looking up cold POI regions can block a runtime worker.
        let world = Arc::clone(world);
        let (checked, candidates) = tokio::task::spawn_blocking(move || {
            for &pos in &unchecked {
                let mut storage = world
                    .portal_poi
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // Scan the current chunk if loaded, even when it was absent on disk.
                if world
                    .level
                    .read_chunk_sync(&pos, |chunk| poi_scan::scan_chunk(&mut storage, chunk))
                    .is_none()
                {
                    // A previously loaded chunk disappeared with no saved copy to scan.
                    if let Some(chunk) = records.remove(&pos).ok_or(pos)? {
                        poi_scan::scan_chunk(&mut storage, &chunk);
                    }
                }
                if storage.has_any_poi() {
                    world.mark_poi_active();
                }
            }
            let candidates = world
                .portal_poi
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_in_square(center, radius, Some(poi::POI_TYPE_NETHER_PORTAL));
            Ok::<_, Vector2<i32>>((unchecked, candidates))
        })
        .await
        .map_err(|error| {
            tracing::warn!("Failed to scan portal records near {center:?}: {error}");
            center.chunk_position()
        })??;
        checked_chunks.extend(checked);
        Ok(candidates)
    }

    async fn load_chunks(world: &World, min: BlockPos, max: BlockPos) -> Option<UnloadHold<'_>> {
        for chunk in Self::chunks_between(min, max) {
            world.level.try_get_or_fetch_chunk(chunk, |_| ()).await?;
        }
        // Earlier chunks may have unloaded while a later fetch was pending.
        let hold = world.level.hold_unloads();
        world
            .has_chunks_at(min.0.x, min.0.z, max.0.x, max.0.z)
            .then_some(hold)
    }

    fn chunks_between(min: BlockPos, max: BlockPos) -> impl Iterator<Item = Vector2<i32>> {
        let min = min.chunk_position();
        let max = max.chunk_position();
        (min.x..=max.x).flat_map(move |x| (min.y..=max.y).map(move |z| Vector2::new(x, z)))
    }

    fn is_in_border(world: &World, pos: &BlockPos) -> bool {
        world
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(f64::from(pos.0.x), f64::from(pos.0.z))
    }

    /// Vanilla `PortalForcer.createPortal`.
    pub async fn create_portal(
        world: &Arc<World>,
        origin: BlockPos,
        axis: HorizontalAxis,
    ) -> Option<PortalSearchResult> {
        // A frame reaches one block before its column and up to two after it.
        let (before, after) = (CREATE_PORTAL_RADIUS + 1, CREATE_PORTAL_RADIUS + 2);
        let min = origin.add(-before, 0, -before);
        let max = origin.add(after, 0, after);
        let loaded_chunks = Self::chunks_between(min, max)
            .filter(|chunk| world.level.is_chunk_loaded(chunk))
            .collect();
        let _hold = Self::load_chunks(world, min, max).await?;

        let min_y = world.dimension.min_y;
        let max_placeable_y =
            min_y + world.dimension.height.min(world.dimension.logical_height) - 1;
        let (direction, clockwise) = Self::frame_directions(axis);

        let mut search = FrameSearch {
            world,
            direction,
            clockwise,
            max_placeable_y,
            loaded_chunks,
        };
        let lower_corner = if let Some(pos) = search.find_position(origin) {
            pos
        } else {
            let min_start_y = (min_y + 1).max(70);
            let max_start_y = max_placeable_y - 9;
            if max_start_y < min_start_y {
                return None;
            }
            let start = origin.offset(direction * -1);
            let (x, z) = world
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clamp_to_bound(f64::from(start.0.x), f64::from(start.0.z));
            let pos = BlockPos::new(
                x.floor() as i32,
                origin.0.y.clamp(min_start_y, max_start_y),
                z.floor() as i32,
            );
            // The border may have moved the fallback beyond the preloaded search area.
            let end = pos.offset(direction);
            if !world.has_chunks_at(pos.0.x - 1, pos.0.z - 1, end.0.x + 1, end.0.z + 1) {
                return None;
            }
            Self::build_platform(world, pos, direction, clockwise);
            pos
        };

        Self::build_portal_frame(world, lower_corner, axis);
        Some(PortalSearchResult {
            lower_corner,
            axis,
            width: 2,
            height: 3,
        })
    }

    /// The positive direction of `axis` and the direction clockwise of it.
    fn frame_directions(axis: HorizontalAxis) -> (Vector3<i32>, Vector3<i32>) {
        let (direction, clockwise) = match axis {
            HorizontalAxis::X => (BlockDirection::East, BlockDirection::South),
            HorizontalAxis::Z => (BlockDirection::South, BlockDirection::West),
        };
        (direction.to_offset(), clockwise.to_offset())
    }

    /// Vanilla `BlockPos.spiralAround` with `EAST` and `SOUTH`. The order decides between
    /// equally close spots.
    fn spiral_around(center: BlockPos, radius: i32) -> impl Iterator<Item = BlockPos> {
        const DIRECTIONS: [BlockDirection; 4] = [
            BlockDirection::East,
            BlockDirection::South,
            BlockDirection::West,
            BlockDirection::North,
        ];
        let mut cursor = center;
        std::iter::once(center).chain((0..=4 * radius).flat_map(move |leg| {
            let direction = DIRECTIONS[leg as usize % DIRECTIONS.len()].to_offset();
            // The last leg only closes the square.
            let length = if leg == 4 * radius {
                2 * radius
            } else {
                leg / 2 + 1
            };
            let start = cursor;
            cursor = start.offset(direction * length);
            (1..=length).map(move |step| start.offset(direction * step))
        }))
    }

    fn build_platform(
        world: &Arc<World>,
        lower_corner: BlockPos,
        direction: Vector3<i32>,
        clockwise: Vector3<i32>,
    ) {
        for side in -1..2 {
            for width in 0..2 {
                for height in -1..3 {
                    let block = if height < 0 {
                        &Block::OBSIDIAN
                    } else {
                        &Block::AIR
                    };
                    world.set_block_state(
                        &lower_corner
                            .offset(direction * width + clockwise * side)
                            .add(0, height, 0),
                        block.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            }
        }
    }

    fn build_portal_frame(world: &Arc<World>, lower_corner: BlockPos, axis: HorizontalAxis) {
        let (direction, _) = Self::frame_directions(axis);
        for width in -1..3 {
            for height in -1..4 {
                if width == -1 || width == 2 || height == -1 || height == 3 {
                    world.set_block_state(
                        &lower_corner.offset(direction * width).add(0, height, 0),
                        Block::OBSIDIAN.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            }
        }

        let mut props = NetherPortalLikeProperties::default(&Block::NETHER_PORTAL);
        props.axis = axis;
        let portal_state = props.to_state_id(&Block::NETHER_PORTAL);
        for width in 0..2 {
            for height in 0..3 {
                world.set_block_state(
                    &lower_corner.offset(direction * width).add(0, height, 0),
                    portal_state,
                    BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
                );
            }
        }
    }
}

/// The search for a spot to build a new portal at.
struct FrameSearch<'a> {
    world: &'a World,
    direction: Vector3<i32>,
    clockwise: Vector3<i32>,
    max_placeable_y: i32,
    /// The chunks vanilla would have loaded so far. It loads them on the first block read, and
    /// skips the surface of the column that does so.
    loaded_chunks: FxHashSet<Vector2<i32>>,
}

impl FrameSearch<'_> {
    /// The closest spot with room on both sides of the frame, else the closest that fits it.
    fn find_position(&mut self, origin: BlockPos) -> Option<BlockPos> {
        let world = self.world;
        let min_y = world.dimension.min_y;
        let mut closest_full: Option<(BlockPos, i32)> = None;
        let mut closest_partial: Option<(BlockPos, i32)> = None;

        for column in NetherPortal::spiral_around(origin, CREATE_PORTAL_RADIUS) {
            if !NetherPortal::is_in_border(world, &column)
                || !NetherPortal::is_in_border(world, &column.offset(self.direction))
            {
                continue;
            }
            let at = |y| BlockPos::new(column.0.x, y, column.0.z);

            // `get_heightmap_height` is the top block, vanilla's `getHeight` the one above it,
            // or the bottom of the world if the chunk is not loaded yet.
            let height = if self.loaded_chunks.contains(&column.chunk_position()) {
                world.get_heightmap_height(
                    ChunkHeightmapType::MotionBlocking,
                    column.0.x,
                    column.0.z,
                ) + 1
            } else {
                min_y
            };
            let mut next_y = height.min(self.max_placeable_y);
            while next_y >= min_y {
                let first_empty_y = next_y;
                next_y -= 1;
                if !self.can_portal_replace(&at(first_empty_y)) {
                    continue;
                }
                while next_y >= min_y && self.can_portal_replace(&at(next_y)) {
                    next_y -= 1;
                }
                let pos = at(next_y + 1);

                let gap = first_empty_y - pos.0.y;
                if pos.0.y + 4 > self.max_placeable_y
                    || (1..3).contains(&gap)
                    || !self.can_host_frame(pos, 0)
                {
                    continue;
                }

                let distance = origin.0.squared_distance_to(pos.0.x, pos.0.y, pos.0.z);
                let is_closer = |closest: &Option<(BlockPos, i32)>| {
                    closest.is_none_or(|(_, closest)| distance < closest)
                };
                if self.can_host_frame(pos, -1)
                    && self.can_host_frame(pos, 1)
                    && is_closer(&closest_full)
                {
                    closest_full = Some((pos, distance));
                } else if closest_full.is_none() && is_closer(&closest_partial) {
                    closest_partial = Some((pos, distance));
                }
            }
        }

        closest_full.or(closest_partial).map(|(pos, _)| pos)
    }

    fn get_block_state(&mut self, pos: &BlockPos) -> &'static BlockState {
        if pos.0.y >= self.world.dimension.min_y {
            self.loaded_chunks.insert(pos.chunk_position());
        }
        self.world.get_block_state(pos)
    }

    fn can_portal_replace(&mut self, pos: &BlockPos) -> bool {
        let state = self.get_block_state(pos);
        state.replaceable() && Fluid::of_block_state(state.id) == &Fluid::EMPTY
    }

    fn can_host_frame(&mut self, origin: BlockPos, offset: i32) -> bool {
        (-1..3).all(|width| {
            let column = origin.offset(self.direction * width + self.clockwise * offset);
            self.get_block_state(&column.down()).is_solid()
                && (0..4).all(|height| self.can_portal_replace(&column.add(0, height, 0)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::r#type::from_type;
    use crate::test_support::TestServer;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::boundingbox::EntityDimensions;
    use pumpkin_world::chunk::ChunkData;

    type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

    #[test]
    fn portal_teleport_position_x_axis() {
        let portal = PortalSearchResult {
            lower_corner: BlockPos::new(10, 64, 5),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let pos = portal.get_teleport_position();
        // Width is 2 along X, so center X is 10 + 1.0 = 11.0, Y is 64.0, Z is 5.5
        assert_eq!(pos, Vector3::new(11.0, 64.0, 5.5));
    }

    #[test]
    fn portal_teleport_position_z_axis() {
        let portal = PortalSearchResult {
            lower_corner: BlockPos::new(5, 64, 10),
            axis: HorizontalAxis::Z,
            width: 2,
            height: 3,
        };
        let pos = portal.get_teleport_position();
        // Width is 2 along Z, so center X is 5.5, Y is 64.0, Z is 10 + 1.0 = 11.0
        assert_eq!(pos, Vector3::new(5.5, 64.0, 11.0));
    }

    #[test]
    fn portal_relative_exit_position() {
        let src_portal = PortalSearchResult {
            lower_corner: BlockPos::new(100, 64, 200),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let dest_portal = PortalSearchResult {
            lower_corner: BlockPos::new(12, 70, 25),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let dimensions = EntityDimensions {
            width: 0.6,
            height: 1.8,
            eye_height: 1.62,
        };

        // Player is at the center of the source portal
        let player_pos = src_portal.get_teleport_position();
        let rel_pos = src_portal.entity_pos_in_portal(player_pos, &dimensions);
        let exit_pos = dest_portal.calculate_exit_position(rel_pos, &dimensions);

        // Should exit near the center of the destination portal
        assert!((exit_pos.x - 13.0).abs() < 0.01);
        assert!((exit_pos.y - 70.0).abs() < 0.01);
        assert!((exit_pos.z - 25.5).abs() < 0.01);
    }

    #[test]
    fn portal_cross_axis_x_to_z() {
        let src_portal = PortalSearchResult {
            lower_corner: BlockPos::new(100, 64, 200),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let dest_portal = PortalSearchResult {
            lower_corner: BlockPos::new(12, 70, 25),
            axis: HorizontalAxis::Z,
            width: 2,
            height: 3,
        };
        let dimensions = EntityDimensions {
            width: 0.6,
            height: 1.8,
            eye_height: 1.62,
        };

        // Player is at the center of the source X portal
        let player_pos = src_portal.get_teleport_position();
        let rel_pos = src_portal.entity_pos_in_portal(player_pos, &dimensions);
        let exit_pos = dest_portal.calculate_exit_position(rel_pos, &dimensions);

        // In Z portal: X is perpendicular (12 + 0.5 = 12.5), Z is along portal (25 + 1.0 = 26.0)
        assert!((exit_pos.x - 12.5).abs() < 0.01);
        assert!((exit_pos.y - 70.0).abs() < 0.01);
        assert!((exit_pos.z - 26.0).abs() < 0.01);
    }

    #[test]
    fn oversized_entity_keeps_its_relative_position_at_a_smaller_exit() {
        let exit = PortalSearchResult {
            lower_corner: BlockPos::new(10, 64, 5),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let dimensions = EntityDimensions {
            width: 4.0,
            height: 4.0,
            eye_height: 2.6,
        };
        let offset = Vector3::new(0.0, 1.0, 0.0);
        assert_eq!(
            exit.calculate_exit_position(offset, &dimensions),
            Vector3::new(12.0, 63.0, 5.5)
        );
    }

    #[test]
    fn portal_yaw_rotation() {
        let x_portal = PortalSearchResult {
            lower_corner: BlockPos::new(0, 64, 0),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let z_portal = PortalSearchResult {
            lower_corner: BlockPos::new(0, 64, 0),
            axis: HorizontalAxis::Z,
            width: 2,
            height: 3,
        };

        // Same axis -> no rotation
        assert_eq!(x_portal.teleport_yaw_turn(HorizontalAxis::X), 0.0);
        assert_eq!(z_portal.teleport_yaw_turn(HorizontalAxis::Z), 0.0);

        // Cross axis -> vanilla turns by +90 either way
        assert_eq!(z_portal.teleport_yaw_turn(HorizontalAxis::X), 90.0);
        assert_eq!(x_portal.teleport_yaw_turn(HorizontalAxis::Z), 90.0);
    }

    fn load_empty_chunks(world: &World) {
        for x in -3..=3 {
            for z in -3..=3 {
                world
                    .level
                    .loaded_chunks
                    .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
            }
        }
    }

    #[tokio::test]
    async fn an_unloaded_exit_column_is_not_treated_as_air() {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        load_empty_chunks(&world);
        let west = BlockPos::new(15, 64, 0);
        let center = BlockPos::new(16, 64, 0);
        for pos in BlockPos::iterate(west, BlockPos::new(17, 66, 0)) {
            world.set_block_state(
                &pos,
                Block::NETHER_PORTAL.default_state.id,
                BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
            );
        }

        let complete = PortalSearchResult::around_loaded(&world, center)
            .unwrap()
            .unwrap();
        assert_eq!(complete.width, 3);

        let unloaded = west.chunk_position();
        world.level.loaded_chunks.remove(&unloaded);
        assert!(
            matches!(PortalSearchResult::around_loaded(&world, center), Err(chunk) if chunk == unloaded)
        );
    }

    #[tokio::test]
    async fn equally_close_portals_use_vanilla_chunk_order() {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::THE_NETHER);
        load_empty_chunks(&world);
        let west = BlockPos::new(-16, 64, 0);
        let north = BlockPos::new(0, 64, -16);
        NetherPortal::build_portal_frame(&world, west, HorizontalAxis::Z);
        NetherPortal::build_portal_frame(&world, north, HorizontalAxis::X);

        let (found, _) = NetherPortal::find_closest_portal(
            &world,
            BlockPos::new(0, 64, 0),
            true,
            &mut FxHashSet::default(),
        )
        .await
        .unwrap()
        .unwrap();

        assert_eq!(found, north);
    }

    fn write_unreadable_chunk(world: &World, pos: Vector2<i32>) -> TestResult<()> {
        use pumpkin_nbt::{Nbt, compound::NbtCompound};
        use pumpkin_world::chunk::{
            format::pump::PumpFile,
            io::{RegionFile, region_chunk_index, region_of},
        };

        world.level.loaded_chunks.remove(&pos);
        let region_pos = region_of(pos);
        let path = world
            .level
            .level_folder
            .region_folder
            .join(PumpFile::file_name(region_pos));
        let mut region = PumpFile::open(&path, region_pos)?;
        let mut chunk = NbtCompound::new();
        chunk.put_int("DataVersion", i32::MAX);
        let encoded = PumpFile::encode_chunk(Nbt::new(String::new(), chunk).write(), &())?;
        region.stage_chunk(region_chunk_index(pos), encoded);
        region.flush(true)?;
        Ok(())
    }

    #[tokio::test]
    async fn an_unreadable_chunk_leaves_portal_records_unchecked() -> TestResult<()> {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let unreadable = Vector2::new(2, 0);
        write_unreadable_chunk(&world, unreadable)?;

        let mut checked_chunks = FxHashSet::default();
        let target = BlockPos::new(0, 64, 0);
        let result =
            NetherPortal::find_closest_portal(&world, target, false, &mut checked_chunks).await;

        assert!(matches!(result, Err(chunk) if chunk == unreadable));
        assert!(!checked_chunks.contains(&unreadable));
        Ok(())
    }

    fn portal_worlds() -> TestResult<(TestServer, Arc<World>, Arc<World>)> {
        let server = TestServer::start(async |folder| {
            let server = crate::entity::ai::test_support::server(folder).await?;
            server
                .try_create_world_with_seed("portal_test".into(), Dimension::THE_NETHER, None)
                .unwrap();
            Ok(server)
        })?;
        let overworld = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let nether = server.get_world_from_dimension(&Dimension::THE_NETHER);
        load_empty_chunks(&nether);
        load_empty_chunks(&overworld);
        Ok((server, overworld, nether))
    }

    #[tokio::test]
    async fn living_entities_reset_portal_depth_but_items_keep_it() -> TestResult<()> {
        use crate::world::portal::{PortalDestination, PortalType};

        let (_server, overworld, nether) = portal_worlds()?;
        let entry = BlockPos::new(8, 64, 8);
        NetherPortal::build_portal_frame(&overworld, entry, HorizontalAxis::X);
        NetherPortal::build_portal_frame(&nether, BlockPos::new(1, 64, 1), HorizontalAxis::Z);
        for (kind, expected_x) in [(&EntityType::COW, 1.5), (&EntityType::ITEM, 1.8)] {
            let entity = from_type(
                kind,
                Vector3::new(9.0, 64.0, 8.8),
                &overworld,
                uuid::Uuid::new_v4(),
            );
            let Some(PortalDestination::Ready(exit)) = PortalType::Nether
                .get_portal_destination(&overworld, nether.clone(), entity.as_ref(), entry, None)
                .await
            else {
                return Err("missing portal destination".into());
            };
            assert!((exit.position.x - expected_x).abs() < 1e-6);
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_unreadable_diagonal_chunk_does_not_hide_a_valid_portal() -> TestResult<()> {
        let (_server, _, nether) = portal_worlds()?;
        let entry = BlockPos::new(15, 64, 15);
        NetherPortal::build_portal_frame(&nether, entry, HorizontalAxis::X);
        write_unreadable_chunk(&nether, Vector2::new(2, 2))?;

        let (found, _) =
            NetherPortal::find_closest_portal(&nether, entry, true, &mut FxHashSet::default())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(found, entry);
        Ok(())
    }

    #[tokio::test]
    async fn an_unreadable_exit_chunk_aborts_travel_without_creating_a_portal() -> TestResult<()> {
        let (_server, overworld, nether) = portal_worlds()?;
        for pos in BlockPos::iterate(BlockPos::new(15, 64, 0), BlockPos::new(32, 66, 0)) {
            nether.set_block_state(
                &pos,
                Block::NETHER_PORTAL.default_state.id,
                BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
            );
        }

        // The unreadable end of the portal is outside both the POI and creation searches.
        let unreadable = BlockPos::new(32, 64, 0).chunk_position();
        write_unreadable_chunk(&nether, unreadable)?;

        let entry = BlockPos::new(0, 64, 0);
        let cow = from_type(
            &EntityType::COW,
            entry.0.to_f64(),
            &overworld,
            uuid::Uuid::new_v4(),
        );
        let transition = crate::world::portal::PortalType::Nether
            .get_portal_destination(&overworld, nether.clone(), cow.as_ref(), entry, None)
            .await;

        assert!(transition.is_none());
        assert!(nether.get_block_state(&BlockPos::new(-1, 70, 0)).is_air());
        Ok(())
    }

    #[tokio::test]
    async fn new_portal_stands_on_open_ground_and_is_found_again() {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        load_empty_chunks(&world);
        for pos in BlockPos::iterate(BlockPos::new(0, 64, 0), BlockPos::new(15, 64, 15)) {
            world.set_block_state(
                &pos,
                Block::STONE.default_state.id,
                BlockFlags::NOTIFY_LISTENERS,
            );
        }
        let origin = BlockPos::new(8, 80, 8);

        let created = NetherPortal::create_portal(&world, origin, HorizontalAxis::Z)
            .await
            .unwrap();
        assert_eq!(created.lower_corner, BlockPos::new(8, 65, 8));
        assert_eq!(created.axis, HorizontalAxis::Z);

        let (_, found) =
            NetherPortal::find_closest_portal(&world, origin, false, &mut FxHashSet::default())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(found.lower_corner, created.lower_corner);
        assert_eq!((found.width, found.height), (2, 3));
    }

    #[tokio::test]
    async fn links_to_the_largest_rectangle_of_a_portal_without_a_frame() {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        load_empty_chunks(&world);
        let mut props = NetherPortalLikeProperties::default(&Block::NETHER_PORTAL);
        props.axis = HorizontalAxis::X;
        let portal = props.to_state_id(&Block::NETHER_PORTAL);
        // A 3x2 block of portal with a 1x3 tower on its left column.
        let base = BlockPos::iterate(BlockPos::new(4, 70, 4), BlockPos::new(6, 71, 4));
        let tower = BlockPos::iterate(BlockPos::new(4, 72, 4), BlockPos::new(4, 74, 4));
        for pos in base.chain(tower) {
            world.set_block_state(
                &pos,
                portal,
                BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
            );
        }

        // The base row spans all three columns, where 3x2 beats the 1x5 tower.
        let (_, found) = NetherPortal::find_closest_portal(
            &world,
            BlockPos::new(4, 60, 4),
            false,
            &mut FxHashSet::default(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(found.lower_corner, BlockPos::new(4, 70, 4));
        assert_eq!((found.width, found.height), (3, 2));
    }

    #[tokio::test]
    async fn soul_fire_lights_a_frame_on_the_second_axis() {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        load_empty_chunks(&world);
        for pos in BlockPos::iterate(BlockPos::new(8, 64, 4), BlockPos::new(8, 68, 7)) {
            let is_interior = (65..68).contains(&pos.0.y) && (5..7).contains(&pos.0.z);
            if !is_interior {
                world.set_block_state(
                    &pos,
                    Block::OBSIDIAN.default_state.id,
                    BlockFlags::NOTIFY_LISTENERS,
                );
            }
        }

        world.set_block_state(
            &BlockPos::new(8, 65, 5),
            Block::SOUL_FIRE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );

        let portal = PortalSearchResult::around_loaded(&world, BlockPos::new(8, 67, 6))
            .unwrap()
            .unwrap();
        assert_eq!(portal.lower_corner, BlockPos::new(8, 65, 5));
        assert_eq!(portal.axis, HorizontalAxis::Z);
        assert_eq!((portal.width, portal.height), (2, 3));
    }

    #[tokio::test]
    async fn the_first_column_of_an_unloaded_chunk_is_skipped() {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        load_empty_chunks(&world);
        for pos in BlockPos::iterate(BlockPos::new(0, 64, 0), BlockPos::new(15, 64, 15)) {
            world.set_block_state(
                &pos,
                Block::STONE.default_state.id,
                BlockFlags::NOTIFY_LISTENERS,
            );
        }
        let (direction, clockwise) = NetherPortal::frame_directions(HorizontalAxis::Z);
        let mut search = FrameSearch {
            world: &world,
            direction,
            clockwise,
            max_placeable_y: 319,
            loaded_chunks: FxHashSet::default(),
        };

        // The spiral goes east next, which wins against the other columns as close.
        assert_eq!(
            search.find_position(BlockPos::new(8, 80, 8)),
            Some(BlockPos::new(9, 65, 8))
        );
    }

    #[tokio::test]
    async fn a_blocked_exit_moves_up_to_the_free_space() {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        load_empty_chunks(&world);
        for pos in BlockPos::iterate(BlockPos::new(2, 64, 2), BlockPos::new(6, 64, 6)) {
            world.set_block_state(
                &pos,
                Block::SMOOTH_STONE_SLAB.default_state.id,
                BlockFlags::NOTIFY_LISTENERS,
            );
        }
        let start = Vector3::new(4.5, 64.0, 4.5);
        let cow = from_type(&EntityType::COW, start, &world, uuid::Uuid::new_v4());
        let dimensions = cow.get_entity().entity_dimension.load();

        let free = PortalSearchResult::find_collision_free_position(
            &world,
            cow.as_ref(),
            start,
            &dimensions,
        )
        .await
        .unwrap();
        assert!((free.y - 64.5).abs() < 1.0e-5, "{free:?}");
        assert!((free.x - start.x).abs() < 1.0e-5 && (free.z - start.z).abs() < 1.0e-5);
    }
}
