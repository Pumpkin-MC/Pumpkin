use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockStateId};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::EntityDimensions;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::{chunk::ChunkHeightmapType, world::BlockFlags};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};

use crate::entity::{
    Entity, EntityBase,
    living::LivingEntity,
    mob::{Mob, MobEntity},
    player::Player,
    projectile::abstract_arrow::is_abstract_arrow,
};
use crate::world::World;

pub mod flight_history;
pub mod phase;

use flight_history::DragonFlightHistory;
use phase::{EnderDragonPhase, PhaseManager};

pub const NODE_COUNT: usize = 24;
pub const NODE_Y: i32 = 105;
pub const NODE_REACH_SQ: f64 = 64.0;
pub const DEATH_TIMER_MAX: i32 = 200;
const GROWL_COOLDOWN_BASE: i32 = 200;
const FLAP_SPEED: f32 = 0.2;
pub const FLY_ACCEL: f64 = 0.1;
pub const FLY_SPEED: f64 = 0.6;
const ARENA_RADIUS: f64 = 192.0;
const SITTING_ALLOWED_DAMAGE_PERCENTAGE: f32 = 0.25;
const SITTING_PROJECTILE_IGNITE_SECONDS: f32 = 1.0;
const MIN_DAMAGE_THRESHOLD: f32 = 0.01;
const DEFAULT_EYE_HEIGHT_FACTOR: f32 = 0.85;

/// Vanilla `EnderDragon` sub-entity hitbox slots in `subEntities` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragonPartKind {
    Head,
    Neck,
    Body,
    Tail,
    Wing,
}

/// Vanilla `EnderDragon` constructor part definitions `(kind, width, height)` in `subEntities` order.
const PART_SPECS: [(DragonPartKind, f32, f32); 8] = [
    (DragonPartKind::Head, 1.0, 1.0),
    (DragonPartKind::Neck, 3.0, 3.0),
    (DragonPartKind::Body, 5.0, 3.0),
    (DragonPartKind::Tail, 2.0, 2.0),
    (DragonPartKind::Tail, 2.0, 2.0),
    (DragonPartKind::Tail, 2.0, 2.0),
    (DragonPartKind::Wing, 4.0, 2.0),
    (DragonPartKind::Wing, 4.0, 2.0),
];

const NODE_ADJACENCY: [u32; NODE_COUNT] = [
    6146, 8197, 8202, 16404, 32808, 32848, 65696, 131392, 131712, 263424, 526848, 525313, 1581057,
    3166214, 2138120, 6373424, 4358208, 12910976, 9044480, 9706496, 15216640, 13688832, 11763712,
    8257536,
];

#[derive(Clone, Copy, Default, Debug)]
pub struct DragonNode {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl DragonNode {
    #[must_use]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    #[inline]
    #[must_use]
    pub fn dist_sq(&self, other: &Self) -> f64 {
        let (dx, dy, dz) = (self.x - other.x, self.y - other.y, self.z - other.z);
        dx * dx + dy * dy + dz * dz
    }

    #[inline]
    #[must_use]
    pub fn dist_sq_vec(&self, v: Vector3<f64>) -> f64 {
        let (dx, dy, dz) = (self.x - v.x, self.y - v.y, self.z - v.z);
        dx * dx + dy * dy + dz * dz
    }

    #[inline]
    #[must_use]
    pub const fn as_vec3(&self) -> Vector3<f64> {
        Vector3::new(self.x, self.y, self.z)
    }
}

#[derive(PartialEq, Clone, Copy)]
struct OrderedFloat(f64);

impl Eq for OrderedFloat {}

impl PartialOrd for OrderedFloat {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrderedFloat {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

#[must_use]
pub fn find_path(
    nodes: &[Option<DragonNode>; NODE_COUNT],
    from: usize,
    to: usize,
    final_node: Option<DragonNode>,
) -> Vec<usize> {
    if from == to && final_node.is_none() {
        return vec![];
    }

    let mut g = [f64::MAX; NODE_COUNT];
    let mut came_from = [NODE_COUNT; NODE_COUNT];
    let mut closed = [false; NODE_COUNT];
    let mut open: std::collections::BinaryHeap<(OrderedFloat, usize)> =
        std::collections::BinaryHeap::new();

    let h = |n: usize| -> f64 {
        if let Some(target) = final_node
            && let Some(node) = nodes[n]
        {
            return node.dist_sq(&target).sqrt();
        }
        match (nodes[n], nodes[to]) {
            (Some(a), Some(b)) => a.dist_sq(&b).sqrt(),
            _ => 0.0,
        }
    };

    g[from] = 0.0;
    open.push((OrderedFloat(-h(from)), from));

    'outer: while let Some((_, cur)) = open.pop() {
        if closed[cur] {
            continue;
        }
        if cur == to {
            break 'outer;
        }
        closed[cur] = true;

        let adj = NODE_ADJACENCY[cur];
        for nbr in 0..NODE_COUNT {
            if (adj >> nbr) & 1 == 0 || closed[nbr] {
                continue;
            }
            let (Some(cn), Some(nn)) = (nodes[cur], nodes[nbr]) else {
                continue;
            };
            let ng = g[cur] + cn.dist_sq(&nn).sqrt();
            if ng < g[nbr] {
                g[nbr] = ng;
                came_from[nbr] = cur;
                open.push((OrderedFloat(-(ng + h(nbr))), nbr));
            }
        }
    }

    let mut path = Vec::new();
    let mut cur = to;
    while cur != NODE_COUNT {
        path.push(cur);
        cur = came_from[cur];
    }
    path.reverse();
    if path.first() == Some(&from) {
        path.remove(0);
    }
    path
}

pub struct EnderDragonPart {
    pub entity: Entity,
    pub dragon_uuid: uuid::Uuid,
    pub kind: DragonPartKind,
    dragon_entity_id: i32,
    parent: Weak<EnderDragonEntity>,
}

impl EnderDragonPart {
    #[must_use]
    pub const fn new(
        entity: Entity,
        dragon_uuid: uuid::Uuid,
        dragon_entity_id: i32,
        kind: DragonPartKind,
        parent: Weak<EnderDragonEntity>,
    ) -> Self {
        Self {
            entity,
            dragon_uuid,
            kind,
            dragon_entity_id,
            parent,
        }
    }
}

impl EntityBase for EnderDragonPart {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn parent_entity_id(&self) -> Option<i32> {
        Some(self.dragon_entity_id)
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if self.entity.is_removed() || self.entity.is_invulnerable_to(&damage_type, cause) {
            return false;
        }
        let Some(dragon) = self.parent.upgrade() else {
            return false;
        };
        dragon.hurt_part(
            dragon.as_ref(),
            self.kind,
            amount,
            damage_type,
            position,
            source,
            cause,
        )
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn can_hit(&self) -> bool {
        true
    }
}

pub struct EnderDragonEntity {
    pub mob_entity: MobEntity,
    pub parts: Vec<Arc<EnderDragonPart>>,

    pub flight_history: Mutex<DragonFlightHistory>,
    pub flap_time: Mutex<f32>,
    pub o_flap_time: Mutex<f32>,

    pub in_wall: Mutex<bool>,
    pub dragon_death_time: Mutex<i32>,
    pub sitting_damage_received: Mutex<f32>,

    pub nodes_initialized: Mutex<bool>,

    pub fight_origin: Mutex<BlockPos>,

    pub phase_manager: PhaseManager,
    pub phase: Mutex<EnderDragonPhase>,
    pub growl_time: Mutex<i32>,
    pub yaw_rot_accel: Mutex<f32>,
    pub holding_pattern_clockwise: Mutex<bool>,
    pub target_location: Mutex<Option<Vector3<f64>>>,
    pub fireball_charge: Mutex<i32>,

    pub nodes: Mutex<[Option<DragonNode>; NODE_COUNT]>,
    pub path: Mutex<Vec<usize>>,
    pub target_node: Mutex<usize>,

    pub strafe_target: Mutex<Option<Vector3<f64>>>,
    pub target_player: Mutex<Option<uuid::Uuid>>,
    pub ticks_sitting: Mutex<i32>,
    pub sit_attack_timer: Mutex<i32>,
    pub breathing_timer: Mutex<i32>,
}

impl EnderDragonEntity {
    /// Creates an Ender Dragon while atomically reserving contiguous entity IDs for the dragon
    /// and its 8 hitbox parts (`base_id + 1..=base_id + 8`), matching `EnderDragon.recreateFromPacket`.
    #[must_use]
    pub fn from_uuid(uuid: uuid::Uuid, world: Arc<World>, position: Vector3<f64>) -> Arc<Self> {
        let base_id = Entity::reserve_ids(1 + PART_SPECS.len() as i32);
        let entity =
            Entity::from_uuid_with_id(base_id, uuid, world, position, &EntityType::ENDER_DRAGON);
        Self::build(entity)
    }

    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let _ = Entity::reserve_ids(PART_SPECS.len() as i32);
        Self::build(entity)
    }

    fn build(entity: Entity) -> Arc<Self> {
        entity.no_physics.store(true, Ordering::Relaxed);
        let base_id = entity.entity_id;
        let dragon_uuid = entity.entity_uuid;
        let world = entity.world.load();
        let initial_pos = entity.pos.load();

        let dragon = Arc::new_cyclic(|weak_dragon| {
            let mut parts = Vec::with_capacity(PART_SPECS.len());
            for (idx, &(kind, width, height)) in PART_SPECS.iter().enumerate() {
                let part_entity = Entity::from_uuid_with_id(
                    base_id + idx as i32 + 1,
                    uuid::Uuid::new_v4(),
                    world.clone(),
                    initial_pos,
                    &EntityType::ENDER_DRAGON,
                );
                part_entity.set_default_dimensions(EntityDimensions::new(
                    width,
                    height,
                    height * DEFAULT_EYE_HEIGHT_FACTOR,
                ));
                parts.push(Arc::new(EnderDragonPart::new(
                    part_entity,
                    dragon_uuid,
                    base_id,
                    kind,
                    Weak::clone(weak_dragon),
                )));
            }

            Self {
                mob_entity: MobEntity::new(entity),
                parts,
                flight_history: Mutex::new(DragonFlightHistory::default()),
                flap_time: Mutex::new(0.0),
                o_flap_time: Mutex::new(0.0),
                in_wall: Mutex::new(false),
                dragon_death_time: Mutex::new(0),
                sitting_damage_received: Mutex::new(0.0),
                nodes_initialized: Mutex::new(false),
                fight_origin: Mutex::new(BlockPos::new(0, 128, 0)),
                phase_manager: PhaseManager::new(),
                phase: Mutex::new(EnderDragonPhase::Circling),
                growl_time: Mutex::new(GROWL_COOLDOWN_BASE),
                yaw_rot_accel: Mutex::new(0.0),
                holding_pattern_clockwise: Mutex::new(true),
                target_location: Mutex::new(None),
                fireball_charge: Mutex::new(0),
                nodes: Mutex::new([None; NODE_COUNT]),
                path: Mutex::new(Vec::new()),
                target_node: Mutex::new(0),
                strafe_target: Mutex::new(None),
                target_player: Mutex::new(None),
                ticks_sitting: Mutex::new(0),
                sit_attack_timer: Mutex::new(0),
                breathing_timer: Mutex::new(0),
            }
        });
        dragon.tick_parts();
        dragon
    }

    pub fn set_fight_origin(&self, pos: BlockPos) {
        if let (Ok(mut initialized), Ok(mut origin)) = (
            self.nodes_initialized.try_lock(),
            self.fight_origin.try_lock(),
        ) && *origin != pos
        {
            *origin = pos;
            *initialized = false;
        }
    }

    pub fn set_phase(&self, phase_type: EnderDragonPhase) {
        let mut phase_lock = self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *phase_lock == phase_type {
            return;
        }

        let old_phase = self.phase_manager.get_phase(*phase_lock);
        old_phase.end(self);

        *phase_lock = phase_type;

        let new_phase = self.phase_manager.get_phase(phase_type);
        new_phase.begin(self);
    }

    fn ensure_nodes_initialized(&self) {
        let mut initialized = self
            .nodes_initialized
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *initialized {
            return;
        }

        let world = self.mob_entity.living_entity.entity.world.load();
        let fight_origin = self
            .fight_origin
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut nodes = self
            .nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for i in 0..NODE_COUNT {
            let mut y_adjustment = 5;
            let node_x;
            let node_z;

            if i < 12 {
                node_x = fight_origin.0.x
                    + (60.0 * ((i as f32) * std::f32::consts::TAU / 12.0).cos()) as i32;
                node_z = fight_origin.0.z
                    + (60.0 * ((i as f32) * std::f32::consts::TAU / 12.0).sin()) as i32;
            } else if i < 20 {
                let multiplier = i - 12;
                node_x = fight_origin.0.x
                    + (40.0 * ((multiplier as f32) * std::f32::consts::TAU / 8.0).cos()) as i32;
                node_z = fight_origin.0.z
                    + (40.0 * ((multiplier as f32) * std::f32::consts::TAU / 8.0).sin()) as i32;
                y_adjustment += 10;
            } else {
                let multiplier = i - 20;
                node_x = fight_origin.0.x
                    + (20.0 * ((multiplier as f32) * std::f32::consts::TAU / 4.0).cos()) as i32;
                node_z = fight_origin.0.z
                    + (20.0 * ((multiplier as f32) * std::f32::consts::TAU / 4.0).sin()) as i32;
            }

            let height =
                world.get_heightmap_height(ChunkHeightmapType::MotionBlocking, node_x, node_z);
            let node_y = 73.max(height + y_adjustment);
            nodes[i] = Some(DragonNode::new(node_x as f64, node_y as f64, node_z as f64));
        }

        let pos = self.mob_entity.living_entity.entity.pos.load();
        let nearest = Self::nearest_node_in(&nodes, pos);
        let dest = Self::random_node_idx();
        let new_path = find_path(&nodes, nearest, dest, None);
        drop(nodes);

        *self
            .target_node
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = dest;
        *self
            .path
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = new_path;
        *initialized = true;
    }

    pub fn find_closest_node(&self) -> usize {
        let pos = self.mob_entity.living_entity.entity.pos.load();
        self.find_closest_node_to(pos)
    }

    pub fn find_closest_node_to(&self, pos: Vector3<f64>) -> usize {
        self.ensure_nodes_initialized();
        let nodes = self
            .nodes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::nearest_node_in(&nodes, pos)
    }

    fn nearest_node_in(nodes: &[Option<DragonNode>; NODE_COUNT], pos: Vector3<f64>) -> usize {
        nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| n.map(|n| (i, n.dist_sq_vec(pos))))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0, |(i, _)| i)
    }

    fn random_node_idx() -> usize {
        rand::random_range(0..NODE_COUNT)
    }

    #[inline]
    #[must_use]
    pub fn yaw_toward(from: Vector3<f64>, to: Vector3<f64>) -> f32 {
        (-(to.z - from.z)).atan2(to.x - from.x).to_degrees() as f32 - 90.0
    }

    pub fn move_relative(&self, speed: f32, relative_movement: Vector3<f64>) {
        let yaw = self.mob_entity.living_entity.entity.yaw.load();
        let movement = Self::get_relative_movement(relative_movement, speed, yaw);
        let entity = &self.mob_entity.living_entity.entity;
        let vel = entity.velocity.load();
        entity.velocity.store(vel + movement);
    }

    fn get_relative_movement(
        relative_movement: Vector3<f64>,
        speed: f32,
        yaw: f32,
    ) -> Vector3<f64> {
        let dist = relative_movement.length_squared();
        if dist < 1.0E-7 {
            return Vector3::new(0.0, 0.0, 0.0);
        }
        let vec = if dist > 1.0 {
            relative_movement.normalize()
        } else {
            relative_movement
        } * (speed as f64);
        let sin = (yaw * (std::f32::consts::PI / 180.0)).sin() as f64;
        let cos = (yaw * (std::f32::consts::PI / 180.0)).cos() as f64;
        Vector3::new(vec.x * cos - vec.z * sin, vec.y, vec.z * cos + vec.x * sin)
    }

    pub fn steer_toward(
        &self,
        pos: Vector3<f64>,
        target: Vector3<f64>,
        fly_speed: f32,
        turn_speed: f32,
    ) {
        let xdd = target.x - pos.x;
        let mut ydd = target.y - pos.y;
        let zdd = target.z - pos.z;
        let dist_sq = xdd * xdd + ydd * ydd + zdd * zdd;

        let horizontal_dist = xdd.hypot(zdd);
        if horizontal_dist > 0.0 {
            ydd = (ydd / horizontal_dist).clamp(-(fly_speed as f64), fly_speed as f64);
        }

        let entity = &self.mob_entity.living_entity.entity;
        let mut vel = entity.velocity.load();
        vel.y += ydd * 0.01;
        entity.velocity.store(vel);

        let yaw = entity.yaw.load();
        let aim_diff = target - pos;
        let aim = if aim_diff.length_squared() > 1e-6 {
            aim_diff.normalize()
        } else {
            Vector3::new(0.0, 0.0, 0.0)
        };

        let dir_vec = Vector3::new(
            (yaw * (std::f32::consts::PI / 180.0)).sin() as f64,
            vel.y,
            -(yaw * (std::f32::consts::PI / 180.0)).cos() as f64,
        );
        let dir = if dir_vec.length_squared() > 1e-6 {
            dir_vec.normalize()
        } else {
            Vector3::new(0.0, 0.0, 0.0)
        };

        let dot = (dir.dot(&aim) as f32 + 0.5).max(0.0) / 1.5;
        if xdd.abs() > 1.0E-5 || zdd.abs() > 1.0E-5 {
            let mut y_rot_d =
                (180.0 - (xdd.atan2(zdd).to_degrees() as f32) - yaw).rem_euclid(360.0);
            if y_rot_d > 180.0 {
                y_rot_d -= 360.0;
            }
            y_rot_d = y_rot_d.clamp(-50.0, 50.0);

            let mut y_rot_a = self
                .yaw_rot_accel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *y_rot_a *= 0.8;
            *y_rot_a += y_rot_d * turn_speed;
            entity.yaw.store(yaw + *y_rot_a * 0.1);
        }

        let span = (2.0 / (dist_sq + 1.0)) as f32;
        self.move_relative(
            0.06 * (dot * span + (1.0 - span)),
            Vector3::new(0.0, 0.0, -1.0),
        );

        let actual_vel = entity.velocity.load();
        let actual_dir = if actual_vel.length_squared() > 1e-6 {
            actual_vel.normalize()
        } else {
            Vector3::new(0.0, 0.0, 0.0)
        };
        let slide = 0.8 + 0.15 * (actual_dir.dot(&dir) + 1.0) / 2.0;
        entity.velocity.store(Vector3::new(
            actual_vel.x * slide,
            actual_vel.y * 0.91,
            actual_vel.z * slide,
        ));
    }

    fn update_flap_time(&self) {
        let sitting = self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_sitting();
        let in_wall = *self
            .in_wall
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut flap = self
            .flap_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut o_flap = self
            .o_flap_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        *o_flap = *flap;
        *flap += if sitting {
            0.1
        } else if in_wall {
            FLAP_SPEED * 0.5
        } else {
            FLAP_SPEED
        };
        if *flap > std::f32::consts::TAU {
            *flap -= std::f32::consts::TAU;
        }
    }

    fn tick_growl(&self) {
        if self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_sitting()
        {
            return;
        }
        let mut t = self
            .growl_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *t > 0 {
            *t -= 1;
        } else {
            *t = GROWL_COOLDOWN_BASE + rand::random_range(0..100);
        }
    }

    fn find_nearest_player(&self) -> Option<Arc<Player>> {
        let world = self.mob_entity.living_entity.entity.world.load();
        let pos = self.mob_entity.living_entity.entity.pos.load();
        world
            .players
            .load()
            .iter()
            .filter(|p| {
                let p_pos = p.living_entity.entity.pos.load();
                p_pos.distance_squared(pos) < ARENA_RADIUS * ARENA_RADIUS
            })
            .min_by(|a, b| {
                let a_pos = a.living_entity.entity.pos.load();
                let b_pos = b.living_entity.entity.pos.load();
                a_pos
                    .distance_squared(pos)
                    .total_cmp(&b_pos.distance_squared(pos))
            })
            .cloned()
    }

    fn handle_player_collisions(&self) {
        let world = self.mob_entity.living_entity.entity.world.load();

        let dragon_bbox = self.mob_entity.living_entity.entity.bounding_box.load();
        let xm = f64::midpoint(dragon_bbox.min.x, dragon_bbox.max.x);
        let zm = f64::midpoint(dragon_bbox.min.z, dragon_bbox.max.z);

        for player in world.players.load().iter() {
            if player
                .living_entity
                .entity
                .bounding_box
                .load()
                .intersects(&dragon_bbox)
            {
                let player_pos = player.get_entity().pos.load();
                let xd = player_pos.x - xm;
                let zd = player_pos.z - zm;
                let dd = (xd * xd + zd * zd).max(0.1);

                player.living_entity.entity.apply_knockback(
                    4.0,
                    xd / dd,
                    zd / dd,
                    Some(&self.mob_entity.living_entity.entity),
                );
                player.get_entity().send_velocity();

                if !self
                    .phase
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_sitting()
                {
                    player.damage(self, 5.0, DamageType::MOB_ATTACK);
                }
            }
        }
    }

    fn tick_crystal_healing(&self) {
        let world = self.mob_entity.living_entity.entity.world.load();
        let pos = self.mob_entity.living_entity.entity.pos.load();

        let mut nearest_crystal = None;
        let mut min_dist_sq = 1024.0; // 32 blocks

        for entity in world.entities.load().iter() {
            if entity.get_entity().entity_type == &EntityType::END_CRYSTAL {
                let crystal_pos = entity.get_entity().pos.load();
                let dist_sq = pos.distance_squared(crystal_pos);
                if dist_sq < min_dist_sq {
                    min_dist_sq = dist_sq;
                    nearest_crystal = Some(entity.clone());
                }
            }
        }

        if let Some(_crystal) = nearest_crystal {
            let living = &self.mob_entity.living_entity;
            if living.health.load() < living.get_max_health() {
                living.heal(1.0);
            }
        }
    }

    fn tick_block_breaking(&self) {
        let phase_type = *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if phase_type.is_sitting() || phase_type == EnderDragonPhase::Dying {
            return;
        }

        let world = self.mob_entity.living_entity.entity.world.load();
        let bbox = self.mob_entity.living_entity.entity.bounding_box.load();

        let min = bbox.min_block_pos();
        let max = bbox.max_block_pos();

        for pos in BlockPos::iterate(min, max) {
            let block = world.get_block(&pos);
            if block != &Block::BEDROCK
                && block != &Block::END_STONE
                && block != &Block::OBSIDIAN
                && block != &Block::IRON_BARS
                && block != &Block::END_PORTAL
                && block != &Block::END_PORTAL_FRAME
            {
                world.set_block_state(&pos, BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
            }
        }
    }

    fn tick_parts(&self) {
        let history = self
            .flight_history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let p5 = history.get(5);
        let p10 = history.get(10);
        let p0 = history.get(0);

        let tilt = (p5.y - p10.y) as f32 * 10.0 * (std::f32::consts::PI / 180.0);
        let cc_tilt = tilt.cos() as f64;
        let ss_tilt = tilt.sin() as f64;

        let yaw = self.mob_entity.living_entity.entity.yaw.load();
        let rot1 = yaw * (std::f32::consts::PI / 180.0);
        let ss1 = rot1.sin() as f64;
        let cc1 = rot1.cos() as f64;

        let pos = self.mob_entity.living_entity.entity.pos.load();

        // Body
        self.parts[2]
            .entity
            .set_pos(Vector3::new(pos.x + ss1 * 0.5, pos.y, pos.z - cc1 * 0.5));

        // Wings
        self.parts[6].entity.set_pos(Vector3::new(
            pos.x + cc1 * 4.5,
            pos.y + 2.0,
            pos.z + ss1 * 4.5,
        ));
        self.parts[7].entity.set_pos(Vector3::new(
            pos.x - cc1 * 4.5,
            pos.y + 2.0,
            pos.z - ss1 * 4.5,
        ));

        let head_y_offset = if self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_sitting()
        {
            -1.0
        } else {
            p5.y - p0.y
        };

        let yaw_accel = *self
            .yaw_rot_accel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let rot2 = (yaw - yaw_accel * 0.01) * (std::f32::consts::PI / 180.0);
        let ss2 = rot2.sin() as f64;
        let cc2 = rot2.cos() as f64;

        // Head & Neck
        self.parts[0].entity.set_pos(Vector3::new(
            pos.x + ss2 * 6.5 * cc_tilt,
            pos.y + head_y_offset + ss_tilt * 6.5,
            pos.z - cc2 * 6.5 * cc_tilt,
        ));
        self.parts[1].entity.set_pos(Vector3::new(
            pos.x + ss2 * 5.5 * cc_tilt,
            pos.y + head_y_offset + ss_tilt * 5.5,
            pos.z - cc2 * 5.5 * cc_tilt,
        ));

        // Tails
        for i in 0..3 {
            let pi = history.get(12 + i * 2);
            let rot = yaw * (std::f32::consts::PI / 180.0)
                + (pi.y_rot - p5.y_rot).rem_euclid(360.0).to_radians();
            let ss = rot.sin() as f64;
            let cc = rot.cos() as f64;
            let dd = (i + 1) as f64 * 2.0;

            self.parts[3 + i as usize].entity.set_pos(Vector3::new(
                pos.x - (ss1 * 1.5 + ss * dd) * cc_tilt,
                pos.y + (pi.y - p5.y) - (dd + 1.5) * ss_tilt + 1.5,
                pos.z + (cc1 * 1.5 + cc * dd) * cc_tilt,
            ));
        }
    }

    pub fn ai_step(&self) {
        if self.mob_entity.living_entity.entity.is_removed() {
            return;
        }
        self.mob_entity.living_entity.entity.update_last_pos();
        self.ensure_nodes_initialized();
        self.update_flap_time();

        {
            let y = self.mob_entity.living_entity.entity.pos.load().y;
            let yaw = self.mob_entity.living_entity.entity.yaw.load();
            self.flight_history
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record(y, yaw);
        };

        self.tick_growl();
        self.tick_crystal_healing();

        {
            let world = self.mob_entity.living_entity.entity.world.load();
            if let Some(ref fight_mutex) = world.dragon_fight {
                let living = &self.mob_entity.living_entity;
                if let Ok(mut fight) = fight_mutex.lock() {
                    let custom_name = living.entity.custom_name.load();
                    fight.update_dragon(
                        &world,
                        living.entity.entity_uuid,
                        living.health.load(),
                        living.get_max_health(),
                        custom_name.as_ref().as_ref(),
                    );
                }
            }
        }

        let phase_type: EnderDragonPhase = *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let phase = self.phase_manager.get_phase(phase_type);

        if phase_type.is_sitting() {
            *self
                .ticks_sitting
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        } else {
            self.handle_player_collisions();
            self.tick_block_breaking();
        }

        phase.tick(self);

        if self.mob_entity.living_entity.entity.is_removed() {
            return;
        }

        if phase_type != EnderDragonPhase::Dying {
            let target_location = *self
                .target_location
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(target) = target_location {
                let pos = self.mob_entity.living_entity.entity.pos.load();
                self.steer_toward(pos, target, phase.get_fly_speed(), phase.get_turn_speed());
            }
        }

        self.tick_parts();
    }

    /// Vanilla `EnderDragon.hurt(ServerLevel, EnderDragonPart, DamageSource, float)`.
    #[expect(clippy::too_many_arguments)]
    pub fn hurt_part(
        &self,
        caller: &dyn EntityBase,
        part: DragonPartKind,
        mut damage: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let phase_type = *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if phase_type == EnderDragonPhase::Dying {
            return false;
        }

        // Vanilla `AbstractDragonSittingPhase.onHurt`: arrows and wind charges bounce off and ignite.
        if phase_type.is_sitting()
            && let Some(direct) = source
        {
            let direct_entity = direct.get_entity();
            if is_abstract_arrow(direct_entity.entity_type)
                || direct_entity.entity_type == &EntityType::WIND_CHARGE
                || direct_entity.entity_type == &EntityType::BREEZE_WIND_CHARGE
            {
                direct_entity.set_on_fire_for(SITTING_PROJECTILE_IGNITE_SECONDS);
                return false;
            }
        }

        if !matches!(part, DragonPartKind::Head | DragonPartKind::Neck) {
            damage = damage / 4.0 + damage.min(1.0);
        }

        if damage < MIN_DAMAGE_THRESHOLD {
            return false;
        }

        let hurts_dragon = cause.or(source).and_then(EntityBase::get_player).is_some()
            || damage_type.has_tag(&tag::DamageType::MINECRAFT_ALWAYS_HURTS_ENDER_DRAGONS);
        if hurts_dragon {
            let living = &self.mob_entity.living_entity;
            let health_before = living.health.load();
            living.damage_with_context(caller, damage, damage_type, position, source, cause);
            let still_sitting = *self
                .phase
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if still_sitting.is_sitting() {
                let dealt = health_before - living.health.load();
                let mut sitting = self
                    .sitting_damage_received
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *sitting += dealt;
                if *sitting > SITTING_ALLOWED_DAMAGE_PERCENTAGE * living.get_max_health() {
                    *sitting = 0.0;
                    drop(sitting);
                    self.set_phase(EnderDragonPhase::TakingOff);
                }
            }
        }

        true
    }
}

impl Mob for EnderDragonEntity {
    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn mob_tick(&self, _caller: &dyn EntityBase) {
        self.ai_step();
    }

    fn mob_can_hit(&self) -> bool {
        false
    }

    fn mob_sub_entities(&self) -> Vec<Arc<dyn EntityBase>> {
        self.parts
            .iter()
            .map(|part| Arc::clone(part) as Arc<dyn EntityBase>)
            .collect()
    }

    fn mob_handles_death_tick(&self) -> bool {
        true
    }

    fn mob_hurt_server(
        &self,
        amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> Option<bool> {
        Some(self.hurt_part(
            self,
            DragonPartKind::Body,
            amount,
            damage_type,
            position,
            source,
            cause,
        ))
    }

    fn mob_knockback(
        &self,
        _power: f64,
        _x: f64,
        _z: f64,
        _source: Option<&Entity>,
        _damage: f32,
        _comes_from_effect: bool,
    ) -> bool {
        self.phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_sitting()
    }

    fn on_die(&self, _source: Option<&dyn EntityBase>) {
        self.set_phase(EnderDragonPhase::Dying);
    }

    fn mob_kill(&self) -> bool {
        let living = &self.mob_entity.living_entity;
        let entity = &living.entity;
        let world = entity.world.load();
        living.set_health(0.0);
        entity.remove();
        world.emit_game_event(GameEvent::EntityDie.name(), entity.pos.load());
        if let Some(ref fight_mutex) = world.dragon_fight {
            let mut fight = fight_mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let custom_name = entity.custom_name.load();
            fight.update_dragon(
                &world,
                entity.entity_uuid,
                0.0,
                living.get_max_health(),
                custom_name.as_ref().as_ref(),
            );
            fight.set_dragon_killed(&world, entity.entity_uuid);
        }
        true
    }

    fn requires_custom_persistence(&self) -> bool {
        true
    }

    fn remove_when_far_away(&self, _distance_sq: f64) -> bool {
        false
    }

    fn get_mob_gravity(&self) -> f64 {
        0.0
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        let phase = *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        nbt.put_int("DragonPhase", phase.vanilla_id());
        nbt.put_int(
            "DragonDeathTime",
            *self
                .dragon_death_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        nbt.put_float(
            "sitting_damage_received",
            *self
                .sitting_damage_received
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        if let Some(phase_id) = nbt.get_int("DragonPhase") {
            self.set_phase(EnderDragonPhase::from_vanilla_id(phase_id));
        }
        let living = &self.mob_entity.living_entity;
        let mut phase = *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A dragon loaded at zero health without `DragonPhase` must still enter `Dying` so it
        // finishes death cleanup instead of stalling with generic 20-tick removal disabled.
        if living.health.load() <= 0.0 && phase != EnderDragonPhase::Dying {
            self.set_phase(EnderDragonPhase::Dying);
            phase = EnderDragonPhase::Dying;
        }
        *self
            .dragon_death_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_int("DragonDeathTime").unwrap_or(0).max(0);
        *self
            .sitting_damage_received
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = nbt
            .get_numeric_float("sitting_damage_received")
            .unwrap_or(0.0)
            .max(0.0);
        if phase == EnderDragonPhase::Dying {
            living.dead.store(true, Ordering::Relaxed);
        }
    }
}

pub trait Vector3Ext {
    fn distance_squared(self, other: Self) -> f64;
}

impl Vector3Ext for Vector3<f64> {
    fn distance_squared(self, other: Self) -> f64 {
        let (dx, dy, dz) = (self.x - other.x, self.y - other.y, self.z - other.z);
        dx * dx + dy * dy + dz * dz
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{ai::test_support, r#type::from_type};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::vector2::Vector2;
    use uuid::Uuid;

    fn force_chunk(world: &World, chunk: Vector2<i32>) {
        world.level.loaded_chunks.insert(
            chunk,
            pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
        );
        world
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(chunk);
    }

    #[tokio::test]
    async fn ender_dragon_parts_lookup_damage_and_cleanup() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        force_chunk(&world, Vector2::new(0, 0));
        let pos = Vector3::new(8.5, 100.0, 8.5);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "DragonTester")?;
        player.get_entity().set_pos(pos);

        let dragon_base = from_type(&EntityType::ENDER_DRAGON, pos, &world, Uuid::new_v4());
        world.spawn_entity_non_save(dragon_base.clone());
        let dragon = dragon_base
            .cast_any()
            .downcast_ref::<EnderDragonEntity>()
            .ok_or("expected EnderDragonEntity")?;
        let base_id = dragon.get_entity().entity_id;

        assert!(!dragon_base.can_hit());
        assert_eq!(world.entities.load().len(), 1);
        assert_eq!(world.sub_entities.load().len(), PART_SPECS.len());

        for offset in 1..=PART_SPECS.len() as i32 {
            let part = world
                .get_entity_by_id(base_id + offset)
                .ok_or("missing registered dragon part")?;
            assert!(part.can_hit());
            assert_eq!(part.parent_entity_id(), Some(base_id));
        }

        let head = world
            .get_entity_by_id(base_id + 1)
            .ok_or("missing head part")?;
        let body = world
            .get_entity_by_id(base_id + 3)
            .ok_or("missing body part")?;
        assert_eq!(head.get_entity().entity_dimension.load().width, 1.0);
        assert_eq!(body.get_entity().entity_dimension.load().width, 5.0);

        let head_box = head.get_entity().bounding_box.load();
        assert!(
            world
                .get_entities_at_box(&head_box)
                .iter()
                .any(|e| e.get_entity().entity_id == base_id + 1)
        );

        let living = &dragon.mob_entity.living_entity;
        assert!(head.damage_with_context(
            head.as_ref(),
            10.0,
            DamageType::PLAYER_ATTACK,
            None,
            Some(player.as_ref()),
            Some(player.as_ref()),
        ));
        assert!((living.health.load() - 190.0).abs() < 1e-4);

        living.hurt_cooldown.store(0, Ordering::Relaxed);
        assert!(body.damage_with_context(
            body.as_ref(),
            10.0,
            DamageType::PLAYER_ATTACK,
            None,
            Some(player.as_ref()),
            Some(player.as_ref()),
        ));
        // Non-head/neck parts deal `damage / 4 + min(damage, 1)` = 3.5.
        assert!((living.health.load() - 186.5).abs() < 1e-4);

        living.hurt_cooldown.store(0, Ordering::Relaxed);
        assert!(head.damage_with_context(
            head.as_ref(),
            10.0,
            DamageType::MOB_ATTACK,
            None,
            None,
            None,
        ));
        assert!((living.health.load() - 186.5).abs() < 1e-4);

        living.hurt_cooldown.store(0, Ordering::Relaxed);
        assert!(head.damage_with_context(
            head.as_ref(),
            10.0,
            DamageType::EXPLOSION,
            None,
            None,
            None,
        ));
        assert!((living.health.load() - 176.5).abs() < 1e-4);

        world.remove_entity(dragon_base.as_ref());
        assert!(world.sub_entities.load().is_empty());
        for offset in 1..=PART_SPECS.len() as i32 {
            assert!(world.get_entity_by_id(base_id + offset).is_none());
        }

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn sitting_dragon_deflects_arrows_and_takes_off_after_threshold()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = Vector3::new(8.5, 100.0, 8.5);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Archer")?;
        player.get_entity().set_pos(pos);

        let dragon_base = from_type(&EntityType::ENDER_DRAGON, pos, &world, Uuid::new_v4());
        world.spawn_entity_non_save(dragon_base.clone());
        let dragon = dragon_base
            .cast_any()
            .downcast_ref::<EnderDragonEntity>()
            .ok_or("expected EnderDragonEntity")?;
        dragon.set_phase(EnderDragonPhase::SitAttacking);

        let head = world
            .get_entity_by_id(dragon.get_entity().entity_id + 1)
            .ok_or("missing head part")?;
        let arrow = from_type(&EntityType::ARROW, pos, &world, Uuid::new_v4());

        let arrow_hurt = head.damage_with_context(
            head.as_ref(),
            10.0,
            DamageType::ARROW,
            Some(pos),
            Some(arrow.as_ref()),
            Some(player.as_ref()),
        );
        assert!(!arrow_hurt);
        assert!((dragon.mob_entity.living_entity.health.load() - 200.0).abs() < 1e-4);
        assert!(arrow.get_entity().fire_ticks.load(Ordering::Relaxed) > 0);

        assert!(head.damage_with_context(
            head.as_ref(),
            60.0,
            DamageType::PLAYER_ATTACK,
            None,
            Some(player.as_ref()),
            Some(player.as_ref()),
        ));
        assert!((dragon.mob_entity.living_entity.health.load() - 140.0).abs() < 1e-4);
        assert_eq!(
            *dragon
                .phase
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            EnderDragonPhase::TakingOff
        );

        // Once taking off (or on landing approach), arrows must damage the dragon again.
        dragon
            .mob_entity
            .living_entity
            .hurt_cooldown
            .store(0, Ordering::Relaxed);
        let arrow2 = from_type(&EntityType::ARROW, pos, &world, Uuid::new_v4());
        assert!(head.damage_with_context(
            head.as_ref(),
            10.0,
            DamageType::ARROW,
            Some(pos),
            Some(arrow2.as_ref()),
            Some(player.as_ref()),
        ));
        assert!((dragon.mob_entity.living_entity.health.load() - 130.0).abs() < 1e-4);

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn ender_dragon_completes_dying_phase_past_generic_death_window()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        force_chunk(&world, Vector2::new(0, 0));
        let pos = Vector3::new(8.5, 66.0, 8.5);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Slayer")?;
        player.get_entity().set_pos(pos);

        let dragon_base = from_type(&EntityType::ENDER_DRAGON, pos, &world, Uuid::new_v4());
        world.spawn_entity_non_save(dragon_base.clone());
        let dragon = dragon_base
            .cast_any()
            .downcast_ref::<EnderDragonEntity>()
            .ok_or("expected EnderDragonEntity")?;
        dragon.set_fight_origin(BlockPos::new(8, 65, 8));
        dragon.mob_entity.living_entity.set_health(4.0);

        let base_id = dragon.get_entity().entity_id;
        let head = world
            .get_entity_by_id(base_id + 1)
            .ok_or("missing head part")?;
        assert!(head.damage_with_context(
            head.as_ref(),
            10.0,
            DamageType::PLAYER_ATTACK,
            None,
            Some(player.as_ref()),
            Some(player.as_ref()),
        ));
        assert_eq!(
            *dragon
                .phase
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            EnderDragonPhase::Dying
        );

        for _ in 0..25 {
            server.tick();
        }
        assert!(
            world.get_entity_by_id(base_id).is_some(),
            "dragon should survive past LivingEntity's 20-tick death removal"
        );

        for _ in 0..DEATH_TIMER_MAX {
            server.tick();
        }
        assert!(world.get_entity_by_id(base_id).is_none());
        assert!(world.sub_entities.load().is_empty());

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn ender_dragon_resumes_dying_phase_across_nbt_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        force_chunk(&world, Vector2::new(0, 0));
        let pos = Vector3::new(8.5, 66.0, 8.5);

        // Save a dying dragon mid-sequence while health is still held at 1.0.
        let saving_base = from_type(&EntityType::ENDER_DRAGON, pos, &world, Uuid::new_v4());
        let saving = saving_base
            .cast_any()
            .downcast_ref::<EnderDragonEntity>()
            .ok_or("expected EnderDragonEntity")?;
        saving.set_phase(EnderDragonPhase::Dying);
        *saving
            .dragon_death_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = DEATH_TIMER_MAX - 5;
        saving.mob_entity.living_entity.set_health(1.0);
        saving
            .mob_entity
            .living_entity
            .dead
            .store(true, Ordering::Relaxed);

        let mut saved_nbt = NbtCompound::new();
        EntityBase::write_nbt(saving_base.as_ref(), &mut saved_nbt);
        assert_eq!(saved_nbt.get_int("DragonPhase"), Some(9));
        assert_eq!(
            saved_nbt.get_int("DragonDeathTime"),
            Some(DEATH_TIMER_MAX - 5)
        );

        let reloaded_base = from_type(&EntityType::ENDER_DRAGON, pos, &world, Uuid::new_v4());
        EntityBase::read_nbt_non_mut(reloaded_base.as_ref(), &saved_nbt);
        world.add_entity_silent(reloaded_base.clone());
        let reloaded = reloaded_base
            .cast_any()
            .downcast_ref::<EnderDragonEntity>()
            .ok_or("expected EnderDragonEntity")?;
        reloaded.set_fight_origin(BlockPos::new(8, 65, 8));
        assert_eq!(
            *reloaded
                .phase
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            EnderDragonPhase::Dying
        );
        assert!(
            reloaded
                .mob_entity
                .living_entity
                .dead
                .load(Ordering::Relaxed)
        );
        let reloaded_id = reloaded.get_entity().entity_id;

        for _ in 0..5 {
            server.tick();
        }
        assert!(world.get_entity_by_id(reloaded_id).is_none());
        assert!(world.sub_entities.load().is_empty());

        // A dragon loaded at zero health without `DragonPhase` must still enter `Dying` and clean up.
        let mut legacy_zero_health = NbtCompound::new();
        legacy_zero_health.put_float("Health", 0.0);
        legacy_zero_health.put_short("DeathTime", 25);
        let legacy_base = from_type(&EntityType::ENDER_DRAGON, pos, &world, Uuid::new_v4());
        EntityBase::read_nbt_non_mut(legacy_base.as_ref(), &legacy_zero_health);
        world.add_entity_silent(legacy_base.clone());
        let legacy = legacy_base
            .cast_any()
            .downcast_ref::<EnderDragonEntity>()
            .ok_or("expected EnderDragonEntity")?;
        legacy.set_fight_origin(BlockPos::new(8, 65, 8));
        assert_eq!(
            *legacy
                .phase
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            EnderDragonPhase::Dying
        );
        let legacy_id = legacy.get_entity().entity_id;

        for _ in 0..DEATH_TIMER_MAX {
            server.tick();
        }
        assert!(world.get_entity_by_id(legacy_id).is_none());
        assert!(world.sub_entities.load().is_empty());

        server.shutdown().await;
        Ok(())
    }
}
