use pumpkin_data::attributes::Attributes;
use rustc_hash::FxHashMap;
use std::sync::atomic::Ordering;

use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::entity::ai::pathfinder::{
    node::{Node, PATH_TYPE_COUNT, PathType, Target},
    pathfinding_context::PathfindingContext,
};
use crate::entity::living::LivingEntity;
use crate::world::World;

pub trait NodeEvaluator {
    fn prepare(&mut self, context: PathfindingContext, mob_data: MobData);
    fn done(&mut self);
    fn get_start(&mut self) -> Option<Node>;
    fn get_target(&mut self, pos: BlockPos) -> Target;
    fn get_neighbors(&mut self, current: &Node, out: &mut Vec<Node>);
    fn get_path_type_of_mob(
        &mut self,
        context: &mut PathfindingContext,
        pos: Vector3<i32>,
        mob_data: &MobData,
    ) -> PathType;
    fn get_path_type(&mut self, context: &mut PathfindingContext, pos: Vector3<i32>) -> PathType;
    fn set_can_pass_doors(&mut self, can_pass: bool);
    fn set_can_open_doors(&mut self, can_open: bool);
    fn set_can_float(&mut self, can_float: bool);
    fn set_can_walk_over_fences(&mut self, can_walk: bool);
    fn can_pass_doors(&self) -> bool;
    fn can_open_doors(&self) -> bool;
    fn can_float(&self) -> bool;
    fn can_walk_over_fences(&self) -> bool;
}

#[derive(Debug, Clone, Copy)]
pub struct MobData {
    pub position: Vector3<f64>,
    pub width: f32,
    pub height: f32,
    pub max_step_height: f32,
    pub max_fall_distance: f32,
    pub can_swim: bool,
    pub can_walk_on_water: bool,
    pub avoids_fire: bool,
    pub avoids_water: bool,
    pub on_ground: bool,
    pub is_in_water: bool,
    pub sea_level: i32,
    pub min_y: i32,
    pub path_type_malus: [Option<f32>; PATH_TYPE_COUNT],
}

impl MobData {
    #[must_use]
    pub fn from_entity(entity: &LivingEntity, world: &World) -> Self {
        let dimensions = entity.entity.entity_dimension.load();
        let mut data = Self::new(
            entity.entity.pos.load(),
            dimensions.width,
            dimensions.height,
            entity.get_attribute_value(&Attributes::STEP_HEIGHT) as f32,
        );
        data.on_ground = entity.entity.on_ground.load(Ordering::Relaxed);
        data.is_in_water = entity.is_in_water();
        data.min_y = world.get_bottom_y();
        data.sea_level = world.sea_level;
        data
    }

    #[must_use]
    pub const fn new_zombie(position: Vector3<f64>, on_ground: bool) -> Self {
        let mut data = Self {
            position,
            width: 0.6,
            height: 1.95,
            max_step_height: 1.0,
            max_fall_distance: 3.0,
            can_swim: false,
            can_walk_on_water: false,
            avoids_fire: true,
            avoids_water: false,
            on_ground,
            is_in_water: false,
            sea_level: 63,
            min_y: -64,
            path_type_malus: [None; PATH_TYPE_COUNT],
        };

        data.set_pathfinding_malus(PathType::DangerFire, 16.0);
        data.set_pathfinding_malus(PathType::DamageFire, -1.0);
        data.set_pathfinding_malus(PathType::Water, 8.0);
        data.set_pathfinding_malus(PathType::Lava, -1.0);
        data.set_pathfinding_malus(PathType::DangerOther, 8.0);

        data
    }

    #[must_use]
    pub const fn new(
        position: Vector3<f64>,
        width: f32,
        height: f32,
        max_step_height: f32,
    ) -> Self {
        Self {
            position,
            width,
            height,
            max_step_height,
            max_fall_distance: 3.0,
            can_swim: false,
            can_walk_on_water: false,
            avoids_fire: true,
            avoids_water: false,
            on_ground: true,
            is_in_water: false,
            sea_level: 63,
            min_y: -64,
            path_type_malus: [None; PATH_TYPE_COUNT],
        }
    }

    #[must_use]
    pub fn get_pathfinding_malus(&self, path_type: PathType) -> f32 {
        self.path_type_malus[path_type as usize].unwrap_or_else(|| path_type.get_malus())
    }

    pub const fn set_pathfinding_malus(&mut self, path_type: PathType, malus: f32) {
        self.path_type_malus[path_type as usize] = Some(malus);
    }

    #[must_use]
    pub const fn block_position(&self) -> (i32, i32, i32) {
        (
            self.position.x.floor() as i32,
            self.position.y.floor() as i32,
            self.position.z.floor() as i32,
        )
    }

    #[must_use]
    pub fn get_bb_width(&self) -> i32 {
        (self.width + 1.0).floor() as i32
    }

    #[must_use]
    pub fn get_bb_height(&self) -> i32 {
        (self.height + 1.0).floor() as i32
    }
}

pub struct BaseNodeEvaluator {
    pub context: Option<PathfindingContext>,
    pub mob_data: Option<MobData>,
    pub nodes: FxHashMap<Vector3<i32>, Node>,
    pub entity_width: i32,
    pub entity_height: i32,
    pub entity_depth: i32,
    pub can_pass_doors: bool,
    pub can_open_doors: bool,
    pub can_float: bool,
    pub can_walk_over_fences: bool,
}

impl Default for BaseNodeEvaluator {
    fn default() -> Self {
        Self::new()
    }
}

thread_local! {
    static EVAL_NODES_SCRATCH: std::cell::RefCell<Option<FxHashMap<Vector3<i32>, Node>>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn take_eval_nodes_scratch() -> FxHashMap<Vector3<i32>, Node> {
    let mut map = EVAL_NODES_SCRATCH
        .with(|cell| cell.borrow_mut().take())
        .unwrap_or_default();
    map.clear();
    map
}

pub(crate) fn return_eval_nodes_scratch(mut map: FxHashMap<Vector3<i32>, Node>) {
    if map.capacity() == 0 {
        return;
    }
    map.clear();
    let _ = EVAL_NODES_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = Some(map);
        }
    });
}

impl BaseNodeEvaluator {
    #[must_use]
    pub fn new() -> Self {
        Self {
            context: None,
            mob_data: None,
            nodes: FxHashMap::default(),
            entity_width: 1,
            entity_height: 2,
            entity_depth: 1,
            can_pass_doors: true,
            can_open_doors: false,
            can_float: false,
            can_walk_over_fences: false,
        }
    }

    pub fn get_node(&mut self, pos: BlockPos) -> Node {
        if let Some(node) = self.nodes.get(&pos.0) {
            *node
        } else {
            let node = Node::new(pos);
            self.nodes.insert(pos.0, node);
            node
        }
    }

    pub fn update_node(&mut self, node: Node) -> Node {
        self.nodes.insert(node.pos.0, node);
        node
    }

    pub fn reset(&mut self) {
        return_eval_nodes_scratch(std::mem::take(&mut self.nodes));
        self.context = None;
        self.mob_data = None;
    }

    #[must_use]
    pub fn is_position_in_bounds(&self, x: i32, y: i32, z: i32) -> bool {
        self.mob_data.as_ref().is_none_or(|mob_data| {
            let mob_pos = mob_data.block_position();
            let dx = (x - mob_pos.0).abs();
            let dy = (y - mob_pos.1).abs();
            let dz = (z - mob_pos.2).abs();

            dx <= self.entity_width / 2 && dy <= self.entity_height && dz <= self.entity_depth / 2
        })
    }
}
