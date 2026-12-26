use std::f32::consts::{FRAC_PI_4, FRAC_PI_8, PI};

use pumpkin_util::math::{cos, position::BlockPos, sin, vector3::Vector3};
use pumpkin_world::chunk::ChunkHeightmapType;
use rand::RngExt;

use super::EnderDragonEntity;
use crate::{
    entity::{
        EntityBase,
        ai::pathfinder::{binary_heap::BinaryHeap, node::Node, path::Path},
        mob::Mob,
    },
    world::World,
};

const NODE_COUNT: usize = 24;
const NODE_ADJACENCY: [u32; NODE_COUNT] = [
    6146, 8197, 8202, 16404, 32808, 32848, 65696, 131392, 131712, 263424, 526848, 525313, 1581057,
    3166214, 2138120, 6373424, 4358208, 12910976, 9044480, 9706496, 15216640, 13688832, 11763712,
    8257536,
];

pub(super) struct DragonGraph {
    nodes: [Node; NODE_COUNT],
}

impl DragonGraph {
    fn new(world: &World) -> Self {
        let nodes = std::array::from_fn(|i| {
            let (radius, step, index, lift) = match i {
                0..12 => (60.0, PI / 12.0, i, 5),
                12..20 => (40.0, FRAC_PI_8, i - 12, 15),
                _ => (20.0, FRAC_PI_4, i - 20, 5),
            };
            let angle = 2.0 * (-PI + step * index as f32);
            let x = (radius * cos(angle)).floor() as i32;
            let z = (radius * sin(angle)).floor() as i32;
            let height =
                world.get_heightmap_height(ChunkHeightmapType::MotionBlockingNoLeaves, x, z);
            Node::new(BlockPos::new(x, 73.max(height + 1 + lift), z))
        });
        Self { nodes }
    }

    fn closest(&self, pos: Vector3<f64>, minimum: usize) -> usize {
        let pos = BlockPos::containing_vec(pos);
        let mut best = 0;
        let mut distance = 10000.0;
        for (index, node) in self.nodes.iter().enumerate().skip(minimum) {
            let d = node.distance_to_sqr_block_pos(pos);
            if d < distance {
                distance = d;
                best = index;
            }
        }
        best
    }

    fn find_path(
        &self,
        start: usize,
        end: usize,
        minimum: usize,
        final_node: Option<BlockPos>,
    ) -> Option<Path> {
        let mut nodes = self.nodes;
        let goal = nodes[end];
        let mut open = BinaryHeap::with_capacity(NODE_COUNT);
        let mut previous = [None; NODE_COUNT];
        let mut closest = start;
        nodes[start].f = nodes[start].distance_to_node(&goal);
        open.insert(nodes[start]);
        while let Some(node) = open.pop() {
            let index = nodes.iter().position(|n| n.pos == node.pos)?;
            if index == end {
                closest = end;
                break;
            }
            if node.distance_to_node(&goal) < nodes[closest].distance_to_node(&goal) {
                closest = index;
            }
            nodes[index].closed = true;
            for (other, adjacent) in nodes.iter_mut().enumerate().skip(minimum) {
                if NODE_ADJACENCY[index] & (1 << other) == 0 || adjacent.closed {
                    continue;
                }
                let g = node.g + node.distance_to_node(adjacent);
                let queued = open.contains(adjacent);
                if !queued || g < adjacent.g {
                    previous[other] = Some(index);
                    adjacent.g = g;
                    adjacent.f = g + adjacent.distance_to_node(&goal);
                    if queued {
                        open.update_node(adjacent, *adjacent);
                    } else {
                        open.insert(*adjacent);
                    }
                }
            }
        }
        if closest == start && start != end {
            return None;
        }

        // The final node extends the path only after the graph search finishes.
        let target = final_node.unwrap_or(nodes[closest].pos);
        let mut route = Vec::new();
        if let Some(pos) = final_node {
            route.push(Node::new(pos));
        }
        route.push(nodes[closest]);
        while let Some(parent) = previous[closest] {
            route.push(nodes[parent]);
            closest = parent;
        }
        route.reverse();
        let mut path = Path::new(route, target, true);
        path.advance();
        Some(path)
    }
}

impl EnderDragonEntity {
    pub(super) fn graph(&self) -> &DragonGraph {
        self.phase_manager
            .graph
            .get_or_init(|| DragonGraph::new(&self.get_entity().world.load()))
    }

    fn minimum_node_index(&self) -> usize {
        if self.crystals_alive().unwrap_or_default() == 0 {
            12
        } else {
            0
        }
    }

    pub(super) fn closest_node(&self, pos: Vector3<f64>) -> usize {
        self.graph().closest(pos, self.minimum_node_index())
    }

    pub(super) fn find_path(
        &self,
        start: usize,
        end: usize,
        final_node: Option<BlockPos>,
    ) -> Option<Path> {
        self.graph()
            .find_path(start, end, self.minimum_node_index(), final_node)
    }
}

#[derive(Default)]
pub(super) struct Flight {
    pub(super) path: Option<Path>,
    pub(super) target: Option<Vector3<f64>>,
    clockwise: bool,
}

impl Flight {
    pub(super) fn begin(&mut self) {
        self.path = None;
        self.target = None;
    }

    pub(super) fn circle(&mut self, dragon: &EnderDragonEntity, outer: bool) {
        if self.path.as_ref().is_none_or(Path::is_done) {
            let start = dragon.closest_node(dragon.get_entity().pos.load());
            let mut end = start as i32;
            if dragon.get_random().random_range(0..8) == 0 {
                self.clockwise = !self.clockwise;
                end += 6;
            }
            end += if self.clockwise { 1 } else { -1 };
            self.path = dragon.find_path(start, Self::ring_index(end, outer), None);
        }
        self.navigate(dragon);
    }

    pub(super) const fn ring_index(index: i32, outer: bool) -> usize {
        if outer {
            index.rem_euclid(12) as usize
        } else {
            (12 + ((index - 12) & 7)) as usize
        }
    }

    pub(super) fn navigate(&mut self, dragon: &EnderDragonEntity) {
        if let Some(path) = &mut self.path
            && let Some(pos) = path.get_next_node_pos()
        {
            path.advance();
            let mut target = pos.0.to_f64();
            target.y = f64::from(pos.0.y as f32 + dragon.get_random().random::<f32>() * 20.0);
            self.target = Some(target);
        }
    }
}
