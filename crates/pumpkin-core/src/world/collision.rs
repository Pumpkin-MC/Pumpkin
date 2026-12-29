//! Block and entity collision queries on `World` (vanilla `CollisionGetter`).

use super::World;
use crate::entity::{Entity, EntityBase};
use pumpkin_data::fluid::FluidState;
use pumpkin_data::{Block, BlockStateId, fluid::Fluid};
use pumpkin_data::{BlockDirection, BlockState, HorizontalFacingExt};
use pumpkin_data::{entity::EntityType, tag::Taggable};
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};

use pumpkin_data::tag;
impl World {
    pub(crate) fn no_vehicle_collision(
        &self,
        source: &dyn EntityBase,
        bounds: BoundingBox,
    ) -> bool {
        self.get_block_collisions(bounds, source).0.is_empty()
            && self
                .vehicle_entity_colliders(source, bounds)
                .next()
                .is_none()
            && self.no_border_collision(source, bounds)
    }

    pub(crate) fn is_pushable_by_vehicle(&self, candidate: &dyn EntityBase) -> bool {
        let entity = candidate.get_entity();
        // Players always tick. Equines and parrots override LivingEntity.isPushable.
        if candidate.get_living_entity().is_some()
            && candidate.get_player().is_none()
            && ![
                &EntityType::HORSE,
                &EntityType::DONKEY,
                &EntityType::MULE,
                &EntityType::SKELETON_HORSE,
                &EntityType::ZOMBIE_HORSE,
                &EntityType::CAMEL,
                &EntityType::CAMEL_HUSK,
                &EntityType::LLAMA,
                &EntityType::TRADER_LLAMA,
                &EntityType::PARROT,
            ]
            .contains(&entity.entity_type)
        {
            let chunk = entity.chunk_pos.load();
            if !self
                .active_chunks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&chunk)
                || !self.level.is_chunk_loaded(&chunk)
            {
                return false;
            }
        }
        candidate.is_pushable()
    }

    pub(crate) fn has_vehicle_contact(&self, candidate: &Entity, bounds: &BoundingBox) -> bool {
        !candidate.is_removed()
            && std::ptr::eq(candidate.world.load().as_ref(), self)
            && bounds.intersects(&candidate.bounding_box.load())
    }

    pub(crate) fn vehicle_entity_colliders<'a>(
        &'a self,
        source: &'a dyn EntityBase,
        bounds: BoundingBox,
    ) -> impl Iterator<Item = BoundingBox> + 'a {
        let size = bounds.max - bounds.min;
        let candidates = if (size.x + size.y + size.z) / 3.0 < 1.0E-7 {
            Vec::new()
        } else {
            self.get_all_at_box(&bounds.expand_all(1.0E-7))
        };
        let common_vehicle = source.get_entity().uses_vehicle_collisions();
        candidates.into_iter().filter_map(move |candidate| {
            let other = candidate.get_entity();
            // A ridden horse can pass through a cart. Boats and carts also collide with carts.
            let collidable = candidate.is_collidable(Some(source))
                && (common_vehicle
                    || !other
                        .entity_type
                        .has_built_in_tag(&tag::EntityType::C_MINECARTS));
            let eligible =
                collidable || (common_vehicle && self.is_pushable_by_vehicle(candidate.as_ref()));
            (!other.is_removed()
                && !candidate.is_spectator()
                && other.entity_type != &EntityType::CUSHION
                && eligible
                && !source.is_passenger_of_same_vehicle(candidate.as_ref()))
            .then(|| other.bounding_box.load())
        })
    }

    pub(crate) fn add_vehicle_collision_shapes(
        &self,
        source: &dyn EntityBase,
        bounds: BoundingBox,
        shapes: &mut Vec<BoundingBox>,
    ) {
        shapes.extend(self.vehicle_entity_colliders(source, bounds));
        let border = self
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !border.collision_shape_contains(&bounds)
            && border.is_inside_close_to_border(source.get_entity(), &bounds)
        {
            shapes.extend(border.collision_walls());
        }
    }

    pub(crate) fn has_new_vehicle_collision(
        &self,
        source: &dyn EntityBase,
        old_bounds: BoundingBox,
        accepted_delta: Vector3<f64>,
    ) -> bool {
        const EPSILON: f64 = 1.0e-5f32 as f64;
        let old_bounds = old_bounds.contract_all(EPSILON);
        let new_bounds = old_bounds.shift(accepted_delta);
        let (_, destination_blocks) = self.get_block_collisions(new_bounds, source);
        if !destination_blocks.is_empty() {
            // The contextual shape of a single block can consist of several boxes.
            let (_, original_blocks) = self.get_block_collisions(old_bounds, source);
            if destination_blocks
                .iter()
                .any(|(_, pos)| original_blocks.iter().all(|(_, old)| old != pos))
            {
                return true;
            }
        }
        // The border participates in projection. Java's separate destination
        // check compares entity and block shapes against the old box.
        self.vehicle_entity_colliders(source, new_bounds)
            .any(|shape| shape.intersects(&new_bounds) && !shape.intersects(&old_bounds))
    }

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
        let normalize = |flow: Vector3<f64>| {
            let length = flow.length();
            if length < f64::from(1.0e-5f32) {
                Vector3::default()
            } else {
                flow / length
            }
        };
        let mut flow = Vector3::default();
        let directions = BlockDirection::horizontal_worldgen();
        for direction in directions {
            let offset = direction.to_offset();
            let pos = pos0.offset(offset);
            let (neighbor_fluid, neighbor_state) = self.get_fluid_and_fluid_state(&pos);
            if !(neighbor_state.is_empty || neighbor_fluid.matches_type(fluid0)) {
                continue;
            }

            let height = neighbor_state.height;
            let distance = if height > 0.0 {
                state0.height - height
            } else if !self
                .get_block(&pos)
                .has_tag(&tag::Block::MINECRAFT_BLOCKS_FLUID_FLOW)
            {
                let (lower_fluid, lower_state) = self.get_fluid_and_fluid_state(&pos.down());
                if lower_fluid.matches_type(fluid0) && lower_state.height > 0.0 {
                    state0.height - (lower_state.height - 0.888_888_9)
                } else {
                    0.0
                }
            } else {
                0.0
            };

            flow.x += f64::from(offset.x) * f64::from(distance);
            flow.z += f64::from(offset.z) * f64::from(distance);
        }

        if state0.falling
            && directions.into_iter().any(|direction| {
                let pos = pos0.offset(direction.to_offset());
                let direction = direction.to_block_direction();
                self.is_solid_face(fluid0.id, pos, direction)
                    || self.is_solid_face(fluid0.id, pos.up(), direction)
            })
        {
            flow = normalize(flow).add_raw(0.0, -6.0, 0.0);
        }

        normalize(flow)
    }

    // FlowingFluid.isSolidFace()
    fn is_solid_face(&self, fluid0_id: u16, pos: BlockPos, direction: BlockDirection) -> bool {
        let id = self.get_block_state_id(&pos);

        let fluid = Fluid::of_block_state(id);

        if Fluid::same_fluid_type(fluid.id, fluid0_id) {
            return false;
        }

        if direction == BlockDirection::Up {
            return true;
        }

        let block = Block::from_state_id(id);
        let state = BlockState::from_id(id);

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
        let mut collisions = Vec::new();

        let mut positions = Vec::new();

        let min = BlockPos::floored_v(bounding_box.min.add_raw(0.0, -0.50001, 0.0));
        let max = bounding_box.max_block_pos();
        let pos_iter = BlockPos::iterate(min, max);
        let ignored = entity.ignored_block_collisions();

        for pos in pos_iter {
            if ignored.is_some_and(|(below, slope)| pos == below || slope == Some(pos)) {
                continue;
            }
            let state = self.get_block_state(&pos);

            if state.is_air() {
                continue;
            }

            let block = Block::from_state_id(state.id);
            let mut collided = false;

            if block == &Block::MOVING_PISTON {
                // Added from the moving block below, its shape can leave the cell.
                continue;
            }
            if block == &Block::POWDER_SNOW {
                if let Some(shape) =
                    crate::block::blocks::powder_snow::collision_shape_for_entity(entity, &pos)
                {
                    let shape = shape.at_pos(pos);
                    if shape.intersects(&bounding_box) {
                        collided = true;
                        collisions.push(shape);
                    }
                }
            } else if block == &Block::LAVA || block == &Block::WATER {
                if let Some(shape) =
                    Self::liquid_collision_shape_for_entity(entity, self, &pos, state.id)
                {
                    let shape = shape.at_pos(pos);
                    if shape.intersects(&bounding_box) {
                        collided = true;
                        collisions.push(shape);
                    }
                }
            } else {
                for shape in state.get_block_collision_shapes_at(&pos) {
                    let shape = shape.at_pos(pos);
                    if shape.intersects(&bounding_box) {
                        collided = true;
                        collisions.push(shape);
                    }
                }
            }

            if collided {
                positions.push((collisions.len(), pos));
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

    fn liquid_collision_shape_for_entity(
        entity: &dyn EntityBase,
        world: &Self,
        position: &BlockPos,
        state_id: BlockStateId,
    ) -> Option<BoundingBox> {
        if pumpkin_data::block_properties::WaterLikeProperties::from_state_id(state_id).level != 0 {
            return None;
        }
        let mob = entity.get_mob()?;
        let shape = mob.liquid_collision_shape()?;
        let fluid = pumpkin_data::fluid::Fluid::from_state_id(state_id)?;
        (entity.get_entity().is_above_shape(&shape, position)
            && mob.can_stand_on_fluid(fluid)
            && !world.get_fluid(&position.up()).matches_type(fluid))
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
        self.players.load().iter().any(|player| {
            !player.is_spectator()
                && player.get_entity().is_alive()
                && (range < 0.0
                    || player.get_entity().pos.load().squared_distance_to_vec(&pos) < range * range)
        })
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
