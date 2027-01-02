//! Block and entity collision queries on `World` (vanilla `CollisionGetter`).

use super::World;
use crate::entity::{Entity, EntityBase};
use pumpkin_data::block_properties::blocks_movement;
use pumpkin_data::fluid::FluidState;
use pumpkin_data::{Block, BlockStateId, fluid::Fluid};
use pumpkin_data::{BlockDirection, BlockState, HorizontalFacingExt};
use pumpkin_util::math::{
    boundingbox::BoundingBox, position::BlockPos, vector2::Vector2, vector3::Vector3,
};
use pumpkin_world::chunk::{
    ChunkData,
    palette::{BlockPalette, PalettedContainer},
};

impl World {
    pub fn contains_any_liquid(&self, bounding_box: BoundingBox) -> bool {
        let min_x = bounding_box.min.x.floor() as i32;
        let max_x = bounding_box.max.x.ceil() as i32;
        let min_y = bounding_box.min.y.floor() as i32;
        let max_y = bounding_box.max.y.ceil() as i32;
        let min_z = bounding_box.min.z.floor() as i32;
        let max_z = bounding_box.max.z.ceil() as i32;

        for x in min_x..max_x {
            for y in min_y..max_y {
                for z in min_z..max_z {
                    let pos = BlockPos::new(x, y, z);
                    if self.get_fluid_and_fluid_state(&pos).0.id != Fluid::EMPTY.id {
                        return true;
                    }
                }
            }
        }

        false
    }

    // FlowingFluid.getFlow()
    pub fn get_fluid_velocity(
        &self,
        pos0: BlockPos,
        fluid0: &Fluid,
        state0: &FluidState,
    ) -> Vector3<f64> {
        let mut velo = Vector3::default();

        for dir in BlockDirection::horizontal() {
            let offset = dir.to_offset();
            let pos = pos0.offset(offset);

            let (neighbor_fluid, neighbor_state) = self.get_fluid_and_fluid_state(&pos);

            if neighbor_fluid.matches_type(fluid0) {
                let mut neighbor_height = neighbor_state.height;
                let mut amplitude = 0.0;

                if neighbor_height == 0.0 {
                    let state_id = self.get_block_state_id(&pos);
                    let block_id = state_id.to_block_id();
                    let block_state = state_id.to_state();

                    let blocks_movement = blocks_movement(block_state, block_id);

                    if !blocks_movement {
                        let down_pos = pos.down();
                        let (down_fluid, down_state) = self.get_fluid_and_fluid_state(&down_pos);

                        if down_fluid.matches_type(fluid0) {
                            neighbor_height = down_state.height;
                            if neighbor_height > 0.0 {
                                amplitude = f64::from(state0.height)
                                    - (f64::from(neighbor_height) - 0.888_888_9);
                            }
                        }
                    }
                } else if neighbor_height > 0.0 {
                    amplitude = f64::from(state0.height) - f64::from(neighbor_height);
                }

                if amplitude != 0.0 {
                    velo.x += f64::from(offset.x) * amplitude;
                    velo.z += f64::from(offset.z) * amplitude;
                }
            }
        }

        if state0.falling {
            for dir in BlockDirection::horizontal() {
                let pos = pos0.offset(dir.to_offset());

                if self.is_solid_face(fluid0.id, pos, dir.to_block_direction())
                    || self.is_solid_face(fluid0.id, pos.up(), dir.to_block_direction())
                {
                    if velo.length_squared() != 0.0 {
                        velo = velo.normalize();
                    }

                    velo.y -= 6.0;
                    break;
                }
            }
        }

        if velo.length_squared() == 0.0 {
            velo
        } else {
            velo.normalize()
        }
    }

    // FlowingFluid.isSolidFace()
    fn is_solid_face(&self, fluid0_id: u16, pos: BlockPos, direction: BlockDirection) -> bool {
        let id = self.get_block_state_id(&pos);

        let fluid = Fluid::from_state_id(id).unwrap_or(&Fluid::EMPTY);

        if Fluid::same_fluid_type(fluid.id, fluid0_id) {
            return false;
        }

        if direction == BlockDirection::Up {
            return true;
        }

        let block = Block::from_state_id(id);
        let state = BlockState::from_id(id);

        // Doesn't count blue ice or packed ice

        if block == &Block::ICE || block == &Block::FROSTED_ICE {
            return false;
        }

        state.is_side_solid(direction)
    }

    pub fn check_outline<F>(
        bounding_box: &BoundingBox,
        pos: BlockPos,
        state: &BlockState,
        use_outline_shape: bool,
        mut using_outline_shape: F,
    ) -> bool
    where
        F: FnMut(&BoundingBox),
    {
        if state.outline_shapes.is_empty() {
            // Apparently we need this for air and moving pistons

            return true;
        }

        let mut inside = false;
        'shapes: for shape in state.get_block_outline_shapes_at(&pos) {
            let outline_shape = shape.at_pos(pos);

            if outline_shape.intersects(bounding_box) {
                inside = true;

                if !use_outline_shape {
                    break 'shapes;
                }

                using_outline_shape(&outline_shape);
            }
        }

        inside
    }

    pub fn check_collision<F>(
        bounding_box: &BoundingBox,
        pos: BlockPos,
        state: &BlockState,
        use_collision_shape: bool,
        mut on_collision: F,
    ) -> bool
    where
        F: FnMut(&BoundingBox),
    {
        if state.is_air() || !state.is_solid() {
            return false;
        }

        let mut shapes = state
            .get_block_collision_shapes_at(&pos)
            .map(|shape| shape.at_pos(pos));

        if use_collision_shape {
            let mut collided = false;
            for collision_shape in shapes {
                if collision_shape.intersects(bounding_box) {
                    collided = true;
                    // Convert to BB and trigger the callback
                    on_collision(&collision_shape);
                }
            }
            collided
        } else {
            shapes.any(|s| s.intersects(bounding_box))
        }
    }

    // For adjusting movement
    pub fn get_block_collisions(
        &self,
        bounding_box: BoundingBox,
        entity: &dyn EntityBase,
    ) -> (Vec<BoundingBox>, Vec<(usize, BlockPos)>) {
        const MIN_HORIZ: i32 = -30_000_000;
        const MAX_HORIZ: i32 = 29_999_999;

        let mut collisions = Vec::new();
        let mut positions = Vec::new();

        let min = BlockPos::floored_v(bounding_box.min.add_raw(0.0, -0.50001, 0.0));
        let max = bounding_box.max_block_pos();
        let min_x = min.0.x.min(max.0.x).max(MIN_HORIZ);
        let max_x = min.0.x.max(max.0.x).min(MAX_HORIZ);
        let min_y = min.0.y.min(max.0.y).max(self.get_bottom_y());
        let max_y = min.0.y.max(max.0.y).min(self.get_top_y());
        let min_z = min.0.z.min(max.0.z).max(MIN_HORIZ);
        let max_z = min.0.z.max(max.0.z).min(MAX_HORIZ);
        let ignored = entity.ignored_block_collisions();
        let has_liquid_collision = entity
            .get_mob()
            .and_then(crate::entity::mob::Mob::liquid_collision_shape)
            .is_some();

        if min_x <= max_x && min_y <= max_y && min_z <= max_z {
            let top_y = self.get_top_y();
            let min_cx = min_x >> 4;
            let max_cx = max_x >> 4;
            let min_cz = min_z >> 4;
            let max_cz = max_z >> 4;

            for cz in min_cz..=max_cz {
                let z0 = (cz << 4).max(min_z);
                let z1 = ((cz << 4) + 15).min(max_z);
                for cx in min_cx..=max_cx {
                    let x0 = (cx << 4).max(min_x);
                    let x1 = ((cx << 4) + 15).min(max_x);
                    self.level.read_chunk_sync(&Vector2::new(cx, cz), |chunk| {
                        Self::collect_chunk_block_collisions(
                            chunk,
                            &bounding_box,
                            entity,
                            ignored,
                            has_liquid_collision,
                            top_y,
                            [x0, min_y, z0],
                            [x1, max_y, z1],
                            &mut collisions,
                            &mut positions,
                        );
                    });
                }
            }

            // Preserve `BlockPos::iterate` `(z, y, x)` collider order so `collide_along`
            // epsilon early-exits and `find_free_position` tie-breaks match exactly.
            if positions.len() > 1 {
                Self::sort_block_collisions_zyx(&mut collisions, &mut positions);
            }
        }

        // TODO: a saved moving block is indexed only once its chunk turns active and restores
        // it, so a loaded but inactive chunk gives no moving block collisions until then.
        for pos in self.moving_blocks.near(&bounding_box) {
            let mut collided = false;
            for shape in self.moving_piston_collision_shapes(&pos) {
                let shape = shape.at_pos(pos);
                if shape.intersects(&bounding_box) {
                    collided = true;
                    collisions.push(shape);
                }
            }
            if collided {
                positions.push((collisions.len(), pos));
            }
        }

        (collisions, positions)
    }

    /// Returns `true` when every block in `[min..=max]` is air (or unloaded / outside build limits).
    pub(crate) fn is_box_all_air(&self, min: BlockPos, max: BlockPos) -> bool {
        self.all_blocks_in_box(min, max, |state_id| {
            state_id == BlockStateId::AIR || BlockState::from_id(state_id).is_air()
        })
    }

    /// Returns `true` when no block in `[min..=max]` contains a non-empty fluid.
    pub(crate) fn is_box_fluid_free(&self, min: BlockPos, max: BlockPos) -> bool {
        self.all_blocks_in_box(min, max, |state_id| {
            state_id == BlockStateId::AIR
                || pumpkin_data::fluid::Fluid::fluid_state_of(state_id).0.id == Fluid::EMPTY.id
        })
    }

    fn all_blocks_in_box(
        &self,
        min: BlockPos,
        max: BlockPos,
        predicate: impl Fn(BlockStateId) -> bool,
    ) -> bool {
        const MIN_HORIZ: i32 = -30_000_000;
        const MAX_HORIZ: i32 = 29_999_999;

        let min_x = min.0.x.min(max.0.x).max(MIN_HORIZ);
        let max_x = min.0.x.max(max.0.x).min(MAX_HORIZ);
        let min_y = min.0.y.min(max.0.y).max(self.get_bottom_y());
        let max_y = min.0.y.max(max.0.y).min(self.get_top_y());
        let min_z = min.0.z.min(max.0.z).max(MIN_HORIZ);
        let max_z = min.0.z.max(max.0.z).min(MAX_HORIZ);

        if min_x > max_x || min_y > max_y || min_z > max_z {
            return true;
        }

        let min_cx = min_x >> 4;
        let max_cx = max_x >> 4;
        let min_cz = min_z >> 4;
        let max_cz = max_z >> 4;

        for cz in min_cz..=max_cz {
            let z0 = (cz << 4).max(min_z);
            let z1 = ((cz << 4) + 15).min(max_z);
            for cx in min_cx..=max_cx {
                let x0 = (cx << 4).max(min_x);
                let x1 = ((cx << 4) + 15).min(max_x);
                let passed = self
                    .level
                    .read_chunk_sync(&Vector2::new(cx, cz), |chunk| {
                        let section_min_y = chunk.section.min_y;
                        let sections = chunk
                            .section
                            .block_sections
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if sections.is_empty() || max_y < section_min_y {
                            return true;
                        }
                        let start_sec = ((min_y - section_min_y) >> 4).max(0) as usize;
                        let end_sec = (((max_y - section_min_y) >> 4).max(0) as usize)
                            .min(sections.len() - 1);
                        if start_sec > end_sec {
                            return true;
                        }
                        for (sec_idx, section) in sections
                            .iter()
                            .enumerate()
                            .take(end_sec + 1)
                            .skip(start_sec)
                        {
                            if let PalettedContainer::Homogeneous(id) = section {
                                if !predicate(*id) {
                                    return false;
                                }
                                continue;
                            }
                            let sec_base_y = section_min_y + (sec_idx * BlockPalette::SIZE) as i32;
                            let y0 = sec_base_y.max(min_y);
                            let y1 = (sec_base_y + BlockPalette::SIZE as i32 - 1).min(max_y);
                            for y in y0..=y1 {
                                let ry = (y - sec_base_y) as usize;
                                for z in z0..=z1 {
                                    let rz = (z & 15) as usize;
                                    for x in x0..=x1 {
                                        if !predicate(section.get((x & 15) as usize, ry, rz)) {
                                            return false;
                                        }
                                    }
                                }
                            }
                        }
                        true
                    })
                    .unwrap_or(true);
                if !passed {
                    return false;
                }
            }
        }
        true
    }

    fn sort_block_collisions_zyx(
        collisions: &mut Vec<BoundingBox>,
        positions: &mut [(usize, BlockPos)],
    ) {
        let mut ranges: Vec<(usize, usize, BlockPos)> = Vec::with_capacity(positions.len());
        let mut start = 0usize;
        for &(end, pos) in positions.iter() {
            ranges.push((start, end, pos));
            start = end;
        }
        if ranges
            .windows(2)
            .all(|w| (w[0].2.0.z, w[0].2.0.y, w[0].2.0.x) <= (w[1].2.0.z, w[1].2.0.y, w[1].2.0.x))
        {
            return;
        }
        ranges.sort_unstable_by_key(|&(_, _, pos)| (pos.0.z, pos.0.y, pos.0.x));
        let mut sorted_collisions = Vec::with_capacity(collisions.len());
        for (slot, (start, end, pos)) in positions.iter_mut().zip(ranges) {
            sorted_collisions.extend_from_slice(&collisions[start..end]);
            *slot = (sorted_collisions.len(), pos);
        }
        *collisions = sorted_collisions;
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal chunk-section collision helper avoids per-block chunk lock lookups"
    )]
    fn collect_chunk_block_collisions(
        chunk: &ChunkData,
        bounding_box: &BoundingBox,
        entity: &dyn EntityBase,
        ignored: Option<(BlockPos, Option<BlockPos>)>,
        has_liquid_collision: bool,
        top_y: i32,
        min: [i32; 3],
        max: [i32; 3],
        collisions: &mut Vec<BoundingBox>,
        positions: &mut Vec<(usize, BlockPos)>,
    ) {
        let section_min_y = chunk.section.min_y;
        let sections = chunk
            .section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sections.is_empty() || max[1] < section_min_y {
            return;
        }
        let start_sec = ((min[1] - section_min_y) >> 4).max(0) as usize;
        let end_sec = (((max[1] - section_min_y) >> 4).max(0) as usize).min(sections.len() - 1);
        if start_sec > end_sec {
            return;
        }

        for (sec_idx, section) in sections
            .iter()
            .enumerate()
            .take(end_sec + 1)
            .skip(start_sec)
        {
            if matches!(
                section,
                PalettedContainer::Homogeneous(id)
                    if *id == BlockStateId::AIR || BlockState::from_id(*id).is_air()
            ) {
                continue;
            }
            let sec_base_y = section_min_y + (sec_idx * BlockPalette::SIZE) as i32;
            let y0 = sec_base_y.max(min[1]);
            let y1 = (sec_base_y + BlockPalette::SIZE as i32 - 1).min(max[1]);
            for y in y0..=y1 {
                let ry = (y - sec_base_y) as usize;
                for z in min[2]..=max[2] {
                    let rz = (z & 15) as usize;
                    for x in min[0]..=max[0] {
                        let rx = (x & 15) as usize;
                        let state_id = section.get(rx, ry, rz);
                        if state_id == BlockStateId::AIR {
                            continue;
                        }
                        let pos = BlockPos::new(x, y, z);
                        if ignored.is_some_and(|(below, slope)| pos == below || slope == Some(pos))
                        {
                            continue;
                        }
                        let (block, state) = BlockState::from_id_with_block(state_id);
                        if state.is_air() || block == &Block::MOVING_PISTON {
                            continue;
                        }
                        let mut collided = false;
                        if block == &Block::POWDER_SNOW {
                            if let Some(shape) =
                                crate::block::blocks::powder_snow::collision_shape_for_entity(
                                    entity, &pos,
                                )
                            {
                                let shape = shape.at_pos(pos);
                                if shape.intersects(bounding_box) {
                                    collided = true;
                                    collisions.push(shape);
                                }
                            }
                        } else if block == &Block::LAVA || block == &Block::WATER {
                            if has_liquid_collision {
                                let above_state = Self::section_above_state(
                                    &sections, sec_idx, section, rx, ry, rz, y, top_y,
                                );
                                if let Some(shape) = Self::liquid_collision_shape_for_entity(
                                    entity,
                                    &pos,
                                    state.id,
                                    above_state,
                                ) {
                                    let shape = shape.at_pos(pos);
                                    if shape.intersects(bounding_box) {
                                        collided = true;
                                        collisions.push(shape);
                                    }
                                }
                            }
                        } else if !state.collision_shapes.is_empty() {
                            for shape in state.get_block_collision_shapes_at(&pos) {
                                let shape = shape.at_pos(pos);
                                if shape.intersects(bounding_box) {
                                    collided = true;
                                    collisions.push(shape);
                                }
                            }
                        }
                        if collided {
                            positions.push((collisions.len(), pos));
                        }
                    }
                }
            }
        }
    }

    /// Reads the block above `(rx, ry, rz)` from held `sections` without re-entering chunk locks.
    #[expect(
        clippy::too_many_arguments,
        reason = "internal helper carries section slice and local coordinates"
    )]
    #[inline]
    fn section_above_state(
        sections: &[BlockPalette],
        sec_idx: usize,
        section: &BlockPalette,
        rx: usize,
        ry: usize,
        rz: usize,
        y: i32,
        top_y: i32,
    ) -> BlockStateId {
        if y >= top_y {
            BlockStateId::AIR
        } else if ry + 1 < BlockPalette::SIZE {
            section.get(rx, ry + 1, rz)
        } else {
            sections
                .get(sec_idx + 1)
                .map_or(BlockStateId::AIR, |next| next.get(rx, 0, rz))
        }
    }

    fn liquid_collision_shape_for_entity(
        entity: &dyn EntityBase,
        position: &BlockPos,
        state_id: BlockStateId,
        above_state_id: BlockStateId,
    ) -> Option<BoundingBox> {
        if pumpkin_data::block_properties::WaterLikeProperties::from_state_id(state_id).level != 0 {
            return None;
        }
        let mob = entity.get_mob()?;
        let shape = mob.liquid_collision_shape()?;
        let fluid = pumpkin_data::fluid::Fluid::from_state_id(state_id)?;
        let above_fluid = pumpkin_data::fluid::Fluid::of_block_state(above_state_id);
        (entity.get_entity().is_above_shape(&shape, position)
            && mob.can_stand_on_fluid(fluid)
            && !above_fluid.matches_type(fluid))
        .then_some(shape)
    }

    /// Vanilla `findFreePosition`: the point in `allowed_centers` closest to `preferred_center`
    /// where a box of `size` touches no block inside the world border.
    pub fn find_free_position(
        &self,
        source: &dyn EntityBase,
        allowed_centers: &BoundingBox,
        preferred_center: Vector3<f64>,
        size: Vector3<f64>,
    ) -> Option<Vector3<f64>> {
        let (collisions, _) =
            self.get_block_collisions(allowed_centers.expand(size.x, size.y, size.z), source);
        let mut free_spots = vec![*allowed_centers];
        {
            let border = self
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for shape in collisions {
                if !border.contains(shape.min.x, shape.min.z)
                    || !border.contains(shape.max.x - 1.0E-5, shape.max.z - 1.0E-5)
                {
                    continue;
                }
                let blocked = shape.expand(size.x / 2.0, size.y / 2.0, size.z / 2.0);
                free_spots = free_spots
                    .iter()
                    .flat_map(|spot| spot.subtract(&blocked))
                    .collect();
            }
        }
        free_spots
            .iter()
            .map(|spot| spot.closest_point_to(preferred_center))
            .min_by(|a, b| {
                (*a - preferred_center)
                    .length_squared()
                    .total_cmp(&(*b - preferred_center).length_squared())
            })
    }

    pub fn is_space_empty(&self, bounding_box: BoundingBox) -> bool {
        let min = bounding_box.min_block_pos();
        let max = bounding_box.max_block_pos();

        for pos in BlockPos::iterate(min, max) {
            let state = self.get_block_state(&pos);
            let collided = Self::check_collision(&bounding_box, pos, state, false, |_| ());

            if collided {
                return false;
            }
        }
        true
    }

    /// Vanilla `CollisionGetter.noBlockCollision` for `bounding_box`.
    pub fn no_block_collision(&self, bounding_box: BoundingBox) -> bool {
        // Vanilla scans one block past the box so shapes that overhang their block are found.
        let min = bounding_box
            .min_block_pos()
            .offset(Vector3::new(-1, -1, -1));
        let max = bounding_box.max_block_pos().offset(Vector3::new(1, 1, 1));
        BlockPos::iterate(min, max).all(|position| {
            self.get_block_state(&position)
                .get_block_collision_shapes_at(&position)
                .all(|shape| !shape.at_pos(position).intersects(&bounding_box))
        })
    }

    /// No other entity that blocks building overlaps `entity`, ignoring its own vehicle group.
    pub fn is_unobstructed(&self, entity: &Entity) -> bool {
        let bounds = entity.bounding_box.load();
        let root_vehicle = entity.root_vehicle_id();
        let unobstructed = |other: &dyn EntityBase| {
            let other = other.get_entity();
            !other.is_alive() || !other.blocks_building || other.root_vehicle_id() == root_vehicle
        };
        self.get_entities_at_box(&bounds)
            .iter()
            .all(|other| unobstructed(other.as_ref()))
            && self
                .get_players_at_box(&bounds)
                .iter()
                .all(|player| player.is_spectator() || unobstructed(player.as_ref()))
    }

    /// A living, non-spectator player is within `range` of `pos`; a negative range matches any.
    pub fn has_nearby_alive_player(&self, pos: Vector3<f64>, range: f64) -> bool {
        self.entity_index
            .has_nearby_alive_player(&self.players.load(), pos, range)
    }

    pub(crate) fn loaded_and_entity_can_stand_on_face(
        &self,
        pos: &BlockPos,
        entity: &dyn EntityBase,
        face: BlockDirection,
    ) -> bool {
        let Some(state) = self.get_block_state_if_loaded(pos) else {
            return false;
        };
        if state.id.to_block() == &Block::POWDER_SNOW {
            crate::block::blocks::powder_snow::collision_shape_for_entity(entity, pos).is_some_and(
                |shape| BlockState::collision_shape_is_face_full(std::iter::once(shape), face),
            )
        } else {
            state.is_collision_face_full(face)
        }
    }

    pub fn no_collision(&self, source: &dyn EntityBase, bounding_box: BoundingBox) -> bool {
        self.is_space_empty(bounding_box)
            && self.no_entity_collision(Some(source), bounding_box)
            && self.no_border_collision(source, bounding_box)
    }

    pub fn no_entity_collision(
        &self,
        source: Option<&dyn EntityBase>,
        bounding_box: BoundingBox,
    ) -> bool {
        let average_size = ((bounding_box.max.x - bounding_box.min.x)
            + (bounding_box.max.y - bounding_box.min.y)
            + (bounding_box.max.z - bounding_box.min.z))
            / 3.0;
        if average_size < 1.0E-7 {
            return true;
        }

        let area = bounding_box.expand_all(1.0E-7);
        !self.get_all_at_box(&area).iter().any(|entity| {
            let other = entity.get_entity();
            !entity.is_spectator()
                && source.is_none_or(|source| other.entity_id != source.get_entity().entity_id)
                && entity.is_collidable(source)
                && source
                    .is_none_or(|source| !source.get_entity().is_passenger_of_same_vehicle(other))
        })
    }

    pub fn no_border_collision(&self, source: &dyn EntityBase, bounding_box: BoundingBox) -> bool {
        let border = self
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !border.is_inside_close_to_border(source.get_entity(), &bounding_box)
            || border.collision_shape_contains(&bounding_box)
    }

    /// Vanilla's `BlockView.getDismountHeight()`.
    /// Returns the Y surface height for dismounting at the given block position,
    /// or `f64::NEG_INFINITY` if no valid surface exists.
    pub fn get_dismount_height(&self, pos: &BlockPos) -> f64 {
        let state = self.get_block_state(pos);
        let max_y = state
            .get_block_collision_shapes_at(pos)
            .map(|s| s.max.y)
            .fold(f64::NEG_INFINITY, f64::max);
        if max_y != f64::NEG_INFINITY {
            return max_y;
        }
        // No collision at pos — check block below
        let below = BlockPos(Vector3::new(pos.0.x, pos.0.y - 1, pos.0.z));
        let below_state = self.get_block_state(&below);
        let below_max_y = below_state
            .get_block_collision_shapes_at(&below)
            .map(|s| s.max.y)
            .fold(f64::NEG_INFINITY, f64::max);
        if below_max_y >= 1.0 {
            below_max_y - 1.0
        } else {
            f64::NEG_INFINITY
        }
    }
}
