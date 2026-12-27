use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::block_properties::{PistonHeadLikeProperties, PistonType};
use pumpkin_data::block_state::PistonBehavior;
use pumpkin_data::{Block, BlockDirection, BlockState, FacingExt};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::{Axis, Vector3};

use crate::block::blocks::piston::piston::PistonProps;
use crate::entity::{EntityBase, MoverType};
use crate::world::redstone::moving_block_nbt::MovingBlockData;
use crate::world::{BlockFlags, World};

use super::BlockEntity;

/// Vanilla `PistonMovingBlockEntity.TICK_MOVEMENT`: the most a piston moves an entity per axis
/// each game tick.
pub const TICK_MOVEMENT: f64 = 0.51;
/// Vanilla `PUSH_OFFSET`: how far past the moving block a pushed entity ends up.
const PUSH_OFFSET: f64 = 0.01;
/// Vanilla progress added each tick (`TICKS_TO_EXTEND` = 2).
const PROGRESS_PER_TICK: f32 = 0.5;
/// Vanilla `moveStuckEntities` box top above a honey block.
const STICKY_BOX_TOP: f64 = 1.500_001_000_000_000_1;
/// The piston head is short once the move is more than this far along.
const SHORT_HEAD_PROGRESS: f32 = 0.25;

thread_local! {
    /// Vanilla `PistonMovingBlockEntity.NOCLIP`: while a piston moves an entity, moving blocks
    /// going the same way don't collide with it. Moving blocks tick on one thread.
    static NOCLIP: Cell<Option<BlockDirection>> = const { Cell::new(None) };
}

pub struct PistonBlockEntity {
    pub position: BlockPos,
    pub pushed_block_state: &'static BlockState,
    pub facing: BlockDirection,
    pub current_progress: AtomicCell<f32>,
    pub last_progress: AtomicCell<f32>,
    pub last_ticked: AtomicI64,
    pub extending: bool,
    pub source: bool,
}

impl PistonBlockEntity {
    pub const ID: &'static str = "minecraft:piston";

    #[must_use]
    pub fn new(
        position: BlockPos,
        pushed_block_state: &'static BlockState,
        facing: BlockDirection,
        extending: bool,
        source: bool,
    ) -> Self {
        Self {
            position,
            pushed_block_state,
            facing,
            current_progress: 0.0.into(),
            last_progress: 0.0.into(),
            last_ticked: AtomicI64::new(0),
            extending,
            source,
        }
    }

    /// The moving block behind a block entity, if it is one.
    #[must_use]
    pub fn from_entity(entity: &dyn BlockEntity) -> Option<&Self> {
        entity.as_any().downcast_ref()
    }

    /// Vanilla `getMovementDirection`.
    #[must_use]
    pub const fn movement_direction(&self) -> BlockDirection {
        if self.extending {
            self.facing
        } else {
            self.facing.opposite()
        }
    }

    /// Vanilla `getExtendedProgress`: how far back from the block's final position the
    /// visual is at a given animation progress. Negative for extending.
    fn amount_extended(&self, progress: f32) -> f32 {
        if self.extending {
            progress - 1.0
        } else {
            1.0 - progress
        }
    }

    fn dir_vec(dir: BlockDirection, scale: f64) -> Vector3<f64> {
        dir.to_offset().to_f64() * scale
    }

    const fn pushed_block(&self) -> &'static Block {
        Block::from_state_id(self.pushed_block_state.id)
    }

    fn piston_head_state(facing: BlockDirection, short: bool, sticky: bool) -> &'static BlockState {
        let mut props = PistonHeadLikeProperties::default(&Block::PISTON_HEAD);
        props.facing = facing.to_facing();
        props.short = short;
        props.r#type = if sticky {
            PistonType::Sticky
        } else {
            PistonType::Normal
        };
        BlockState::from_id(props.to_state_id(&Block::PISTON_HEAD))
    }

    /// Vanilla `instanceof PistonBaseBlock`.
    fn is_piston_base(block: &Block) -> bool {
        block == &Block::PISTON || block == &Block::STICKY_PISTON
    }

    /// Vanilla `AABB.intersect`.
    const fn intersect(a: BoundingBox, b: BoundingBox) -> BoundingBox {
        BoundingBox::new(
            Vector3::new(
                a.min.x.max(b.min.x),
                a.min.y.max(b.min.y),
                a.min.z.max(b.min.z),
            ),
            Vector3::new(
                a.max.x.min(b.max.x),
                a.max.y.min(b.max.y),
                a.max.z.min(b.max.z),
            ),
        )
    }

    pub(crate) fn complete(
        &self,
        world: &Arc<World>,
        state: pumpkin_data::BlockStateId,
        flags: BlockFlags,
    ) -> bool {
        world
            .set_block_state_if(&self.position, state, flags, |current| {
                current.to_block_id() == Block::MOVING_PISTON.id && self.is_current(world)
            })
            .is_some()
    }

    fn is_current(&self, world: &World) -> bool {
        world
            .get_live_block_entity(&self.position)
            .is_some_and(|owner| std::ptr::addr_eq(owner.as_ref(), self))
    }

    /// Vanilla `getCollisionRelatedBlockState`: a retracting piston pushes with its head.
    fn collision_related_block_state(&self) -> &'static BlockState {
        let block = self.pushed_block();
        if !self.extending && self.source && Self::is_piston_base(block) {
            let props = PistonProps::from_state_id(self.pushed_block_state.id);
            Self::piston_head_state(
                props.facing.to_block_direction(),
                self.current_progress.load() > SHORT_HEAD_PROGRESS,
                block == &Block::STICKY_PISTON,
            )
        } else {
            self.pushed_block_state
        }
    }

    /// Vanilla `moveByPositionAndProgress`.
    fn move_by_position_and_progress(&self, aabb: BoundingBox) -> BoundingBox {
        let current = f64::from(self.amount_extended(self.current_progress.load()));
        aabb.at_pos(self.position)
            .shift(Self::dir_vec(self.facing, current))
    }

    /// Vanilla `PistonMath.getMovementArea`: the slab the moving face sweeps through.
    fn movement_area(aabb: BoundingBox, direction: BlockDirection, amount: f64) -> BoundingBox {
        let delta = if direction.positive() {
            amount
        } else {
            -amount
        };
        let min = delta.min(0.0);
        let max = delta.max(0.0);
        let (mut lo, mut hi) = (aabb.min, aabb.max);
        match direction {
            BlockDirection::West => (lo.x, hi.x) = (aabb.min.x + min, aabb.min.x + max),
            BlockDirection::East => (lo.x, hi.x) = (aabb.max.x + min, aabb.max.x + max),
            BlockDirection::Down => (lo.y, hi.y) = (aabb.min.y + min, aabb.min.y + max),
            BlockDirection::Up => (lo.y, hi.y) = (aabb.max.y + min, aabb.max.y + max),
            BlockDirection::North => (lo.z, hi.z) = (aabb.min.z + min, aabb.min.z + max),
            BlockDirection::South => (lo.z, hi.z) = (aabb.max.z + min, aabb.max.z + max),
        }
        BoundingBox::new(lo, hi)
    }

    /// Vanilla `getMovement`: how far `aabb` must move along `movement` to leave
    /// `aabb_to_be_outside_of`.
    fn get_movement(
        aabb_to_be_outside_of: BoundingBox,
        movement: BlockDirection,
        aabb: BoundingBox,
    ) -> f64 {
        match movement {
            BlockDirection::East => aabb_to_be_outside_of.max.x - aabb.min.x,
            BlockDirection::West => aabb.max.x - aabb_to_be_outside_of.min.x,
            BlockDirection::Up => aabb_to_be_outside_of.max.y - aabb.min.y,
            BlockDirection::Down => aabb.max.y - aabb_to_be_outside_of.min.y,
            BlockDirection::South => aabb_to_be_outside_of.max.z - aabb.min.z,
            BlockDirection::North => aabb.max.z - aabb_to_be_outside_of.min.z,
        }
    }

    /// The velocity a moving slime block gives an entity: full speed along `movement`, the
    /// other axes kept.
    #[must_use]
    pub fn launched_velocity(velocity: Vector3<f64>, movement: BlockDirection) -> Vector3<f64> {
        let axis: Axis = movement.to_axis().into();
        let mut velocity = velocity;
        velocity.set_axis(axis, movement.to_offset().to_f64().get_axis(axis));
        velocity
    }

    /// Vanilla `moveEntityByPiston`.
    fn move_entity_by_piston(
        piston_direction: BlockDirection,
        entity: &dyn EntityBase,
        delta: f64,
        movement: BlockDirection,
    ) {
        NOCLIP.set(Some(piston_direction));
        entity.move_by(entity, MoverType::Piston, Self::dir_vec(movement, delta));
        entity.get_entity().apply_effects_from_blocks(entity);
        NOCLIP.set(None);
    }

    /// Vanilla `moveCollidedEntities`.
    fn move_collided_entities(&self, world: &Arc<World>, new_progress: f32) {
        let movement = self.movement_direction();
        let delta_progress = f64::from(new_progress - self.current_progress.load());
        let shapes: Vec<BoundingBox> = self
            .collision_related_block_state()
            .get_block_collision_shapes_at(&self.position)
            .collect();
        let Some(bounds) = shapes.iter().copied().reduce(|a, b| a.minmax(&b)) else {
            return;
        };
        let aabb = self.move_by_position_and_progress(bounds);
        let entities = world
            .get_all_at_box(&Self::movement_area(aabb, movement, delta_progress).minmax(&aabb));
        if entities.is_empty() {
            return;
        }
        let cause_bounce = world
            .block_registry
            .launches_entities_when_moved(self.pushed_block());

        for entity in &entities {
            let entity = entity.as_ref();
            if entity.piston_push_reaction() == PistonBehavior::Ignore {
                continue;
            }
            if cause_bounce {
                if !entity.is_client_authoritative() {
                    let base = entity.get_entity();
                    base.velocity
                        .store(Self::launched_velocity(base.velocity.load(), movement));
                } else if let Some(player) = entity.get_player() {
                    player.apply_piston_launch(movement);
                }
            }

            let entity_aabb = entity.get_entity().bounding_box.load();
            let mut delta = 0.0f64;
            for shape in &shapes {
                let moving_aabb = Self::movement_area(
                    self.move_by_position_and_progress(*shape),
                    movement,
                    delta_progress,
                );
                if moving_aabb.intersects(&entity_aabb) {
                    delta = delta.max(Self::get_movement(moving_aabb, movement, entity_aabb));
                    if delta >= delta_progress {
                        break;
                    }
                }
            }

            if delta > 0.0 {
                let delta = delta.min(delta_progress) + PUSH_OFFSET;
                Self::move_entity_by_piston(movement, entity, delta, movement);
                if !self.extending && self.source {
                    self.fix_entity_within_piston_base(entity, movement, delta_progress);
                }
            }
        }
    }

    /// Vanilla `fixEntityWithinPistonBase`: a retracting head shoves entities it pulled into
    /// the piston body back out.
    fn fix_entity_within_piston_base(
        &self,
        entity: &dyn EntityBase,
        direction: BlockDirection,
        delta_progress: f64,
    ) {
        let entity_aabb = entity.get_entity().bounding_box.load();
        let body = BoundingBox::from_block(&self.position);
        if !entity_aabb.intersects(&body) {
            return;
        }
        let opposite = direction.opposite();
        let delta = Self::get_movement(body, opposite, entity_aabb) + PUSH_OFFSET;
        let intersected = Self::intersect(entity_aabb, body);
        let delta_intersected = Self::get_movement(body, opposite, intersected) + PUSH_OFFSET;
        if (delta - delta_intersected).abs() < PUSH_OFFSET {
            let delta = delta.min(delta_progress) + PUSH_OFFSET;
            Self::move_entity_by_piston(direction, entity, delta, opposite);
        }
    }

    /// Vanilla `moveStuckEntities`: a sideways moving honey block drags what stands on it.
    fn move_stuck_entities(&self, world: &Arc<World>, new_progress: f32) {
        if !world
            .block_registry
            .is_sticky_for_entities(self.pushed_block())
        {
            return;
        }
        let movement = self.movement_direction();
        if !movement.is_horizontal() {
            return;
        }
        let sticky_top = self
            .pushed_block_state
            .get_block_collision_shapes_at(&self.position)
            .map(|shape| shape.max.y)
            .reduce(f64::max)
            .unwrap_or(0.0);
        let aabb = self.move_by_position_and_progress(BoundingBox::new(
            Vector3::new(0.0, sticky_top, 0.0),
            Vector3::new(1.0, STICKY_BOX_TOP, 1.0),
        ));
        let delta_progress = f64::from(new_progress - self.current_progress.load());
        for entity in world.get_all_at_box(&aabb) {
            if self.matches_sticky_criteria(&aabb, entity.as_ref()) {
                Self::move_entity_by_piston(movement, entity.as_ref(), delta_progress, movement);
            }
        }
    }

    /// Vanilla `matchesStickyCritera`.
    fn matches_sticky_criteria(&self, aabb: &BoundingBox, entity: &dyn EntityBase) -> bool {
        let base = entity.get_entity();
        let pos = base.pos.load();
        entity.piston_push_reaction() == PistonBehavior::Normal
            && base.on_ground.load(Ordering::Relaxed)
            && (base.supporting_block_pos.load() == Some(self.position)
                || (pos.x >= aabb.min.x
                    && pos.x <= aabb.max.x
                    && pos.z >= aabb.min.z
                    && pos.z <= aabb.max.z))
    }

    /// Vanilla `getCollisionShape`, block-local: the moved block at its current offset, plus
    /// the extended base of a retracting piston. Shapes can reach into the neighbouring cell.
    #[must_use]
    pub fn collision_shapes(&self) -> Vec<BoundingBox> {
        let progress = self.current_progress.load();
        let block = self.pushed_block();
        let mut shapes: Vec<BoundingBox> =
            if !self.extending && self.source && Self::is_piston_base(block) {
                let mut props = PistonProps::from_state_id(self.pushed_block_state.id);
                props.extended = true;
                BlockState::from_id(props.to_state_id(block))
                    .get_block_collision_shapes_at(&self.position)
                    .collect()
            } else {
                Vec::new()
            };

        if progress < 1.0 && NOCLIP.get() == Some(self.movement_direction()) {
            return shapes;
        }

        let state = if self.source {
            Self::piston_head_state(
                self.facing,
                self.extending != (1.0 - progress < SHORT_HEAD_PROGRESS),
                false,
            )
        } else {
            self.pushed_block_state
        };
        let offset = Self::dir_vec(self.facing, f64::from(self.amount_extended(progress)));
        shapes.extend(
            state
                .get_block_collision_shapes_at(&self.position)
                .map(|shape| shape.shift(offset)),
        );
        shapes
    }

    pub fn finish(&self, world: &Arc<World>) {
        if self.last_progress.load() < 1.0 && self.is_current(world) {
            self.current_progress.store(1.0);
            self.last_progress.store(1.0);
            let state = if self.source {
                Block::AIR.default_state.id
            } else {
                world.update_from_neighbor_shapes(self.pushed_block_state.id, &self.position)
            };
            if self.complete(world, state, BlockFlags::NOTIFY_ALL) {
                world.update_neighbors(&self.position, None);
            }
        }
    }

    /// Progress moves every tick without marking the entity dirty, so the chunk save
    /// compares it against the saved copy instead.
    pub(crate) fn progress_changed(&self, saved: &NbtCompound) -> bool {
        MovingBlockData::saved_progress(saved).to_bits() != self.last_progress.load().to_bits()
    }

    fn data(&self) -> MovingBlockData {
        MovingBlockData {
            moved_state: self.pushed_block_state,
            direction: self.facing,
            progress: self.last_progress.load(),
            extending: self.extending,
            source: self.source,
        }
    }
}

impl BlockEntity for PistonBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        if !self.is_current(world) {
            return;
        }
        self.last_ticked
            .store(world.get_world_age(), Ordering::Relaxed);
        let current_progress = self.current_progress.load();
        self.last_progress.store(current_progress);
        if current_progress >= 1.0 {
            if self.pushed_block_state.is_air() {
                self.complete(
                    world,
                    self.pushed_block_state.id,
                    BlockFlags::FORCE_STATE | BlockFlags::MOVED,
                );
            } else {
                let state =
                    world.update_from_neighbor_shapes(self.pushed_block_state.id, &self.position);
                if self.complete(world, state, BlockFlags::NOTIFY_ALL | BlockFlags::MOVED) {
                    world.update_neighbors(&self.position, None);
                }
            }
            return;
        }
        let new_progress = current_progress + PROGRESS_PER_TICK;
        self.move_collided_entities(world, new_progress);
        self.move_stuck_entities(world, new_progress);
        self.current_progress.store(new_progress.min(1.0));
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let data = MovingBlockData::read(nbt);
        Self {
            position,
            pushed_block_state: data.moved_state,
            facing: data.direction,
            current_progress: data.progress.into(),
            last_progress: data.progress.into(),
            last_ticked: AtomicI64::new(0),
            extending: data.extending,
            source: data.source,
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.data().write(nbt);
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.data().write(&mut nbt);
        Some(nbt)
    }

    /// The client animates moving blocks from the piston block event, and an update packet
    /// would restart that animation.
    fn update_packet_nbt(&self) -> Option<NbtCompound> {
        None
    }

    fn has_unsaved_changes(&self, saved: &NbtCompound) -> bool {
        self.is_dirty() || self.progress_changed(saved)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
