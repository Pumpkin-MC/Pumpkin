use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId, HorizontalFacingExt};
use pumpkin_util::math::int_provider::IntProvider;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::{RandomGenerator, RandomImpl};

use crate::generation::block_predicate::BlockPredicate;
use crate::generation::block_state_provider::BlockStateProvider;
use crate::generation::proto_chunk::GenerationCache;
use crate::world::WorldPortalExt;

const MAX_STEP_HEIGHT_DIFFERENCE: i32 = 1;

pub struct CrevasseFeature {
    pub max_width: i32,
    pub max_length: i32,
    pub min_footprint: i32,
    pub cursor_surface_search_range: i32,
    pub column_surface_search_range: i32,
    pub twistiness: f32,
    pub tapering: f32,
    pub turn_factor: f32,
    pub carve_depth: IntProvider,
    pub fill_depth: IntProvider,
    pub surface_block: BlockStateProvider,
    pub fill_block: BlockStateProvider,
    pub carvable_blocks: BlockPredicate,
    pub acceptable_barrier: BlockPredicate,
}

#[derive(Clone, Copy)]
struct CarveColumn {
    surface_pos: BlockPos,
    original_surface_block: BlockStateId,
    depth: i32,
}

impl CarveColumn {
    const fn get_bottom_y(&self) -> i32 {
        self.surface_pos.0.y - self.depth
    }

    const fn contains_y(&self, y: i32) -> bool {
        y >= self.get_bottom_y() && y <= self.surface_pos.0.y
    }
}

struct Surface {
    pos: BlockPos,
    block: BlockStateId,
}

type Columns = FxHashMap<(i32, i32), CarveColumn>;

impl CrevasseFeature {
    pub fn generate<T: GenerationCache>(
        &self,
        chunk: &mut T,
        block_registry: &dyn WorldPortalExt,
        random: &mut RandomGenerator,
        pos: BlockPos,
    ) -> bool {
        let carve_depth = self.carve_depth.get(random);
        if pos.0.y <= i32::from(chunk.bottom_y()) + carve_depth {
            return false;
        }

        let branch_length = self.max_length / 2;
        let yaw = random.next_f32() * std::f32::consts::TAU;
        let fill_depth = self.fill_depth.get(random);
        let mut columns = Columns::with_capacity_and_hasher(50, FxBuildHasher);
        for direction in 0..2 {
            self.append_branch_columns(
                &mut columns,
                chunk,
                block_registry,
                pos,
                branch_length,
                carve_depth,
                yaw + direction as f32 * std::f32::consts::PI,
                random,
            );
        }

        Self::remove_disconnected_columns(&mut columns, pos);
        if (columns.len() as i32) < self.min_footprint {
            return false;
        }

        let fill_level = Self::get_fill_level(&columns, pos.0.y, fill_depth);
        let mut sorted: Vec<CarveColumn> = columns.values().copied().collect();
        sorted.sort_by_key(|column| (column.surface_pos.0.x, column.surface_pos.0.z));
        for column in sorted {
            self.carve_column(chunk, block_registry, &columns, column, fill_level, random);
        }
        true
    }

    fn would_expose_side_liquid<T: GenerationCache>(chunk: &T, pos: BlockPos) -> bool {
        BlockDirection::horizontal_worldgen()
            .into_iter()
            .any(|dir| {
                !chunk
                    .get_fluid_and_fluid_state(&pos.offset(dir.to_block_direction().to_offset()).0)
                    .1
                    .is_empty
            })
    }

    fn find_carvable_surface<T: GenerationCache>(
        &self,
        chunk: &T,
        block_registry: &dyn WorldPortalExt,
        center_pos: BlockPos,
        search_range: i32,
    ) -> Option<Surface> {
        let pos = center_pos.up_height(search_range / 2);
        let mut is_block_above_empty = GenerationCache::get_block_state(chunk, &pos.up().0)
            .to_state()
            .is_air();
        let min_y = i32::from(chunk.bottom_y()).max(pos.0.y - search_range);
        let mut block_pos = pos;
        while block_pos.0.y >= min_y {
            let block = GenerationCache::get_block_state(chunk, &block_pos.0);
            if self.carvable_blocks.test(block_registry, chunk, &block_pos) && is_block_above_empty
            {
                return Some(Surface {
                    pos: block_pos,
                    block,
                });
            }
            is_block_above_empty = block.to_state().is_air();
            block_pos = block_pos.down();
        }
        None
    }

    fn get_fill_level(columns: &Columns, origin_surface_y: i32, fill_depth: i32) -> i32 {
        let lowest_surface_y = columns
            .values()
            .map(|column| column.surface_pos.0.y)
            .min()
            .unwrap_or(i32::MAX);
        (origin_surface_y - fill_depth).min(lowest_surface_y - 1)
    }

    fn has_steep_neighbor(columns: &Columns, column: &CarveColumn) -> bool {
        BlockDirection::horizontal_worldgen()
            .into_iter()
            .any(|facing| {
                let neighbor_pos = column
                    .surface_pos
                    .offset(facing.to_block_direction().to_offset());
                columns
                    .get(&(neighbor_pos.0.x, neighbor_pos.0.z))
                    .is_some_and(|neighbor| {
                        (column.surface_pos.0.y - neighbor.surface_pos.0.y).abs()
                            > MAX_STEP_HEIGHT_DIFFERENCE
                    })
            })
    }

    fn remove_disconnected_columns(columns: &mut Columns, origin_surface_pos: BlockPos) {
        let origin_key = (origin_surface_pos.0.x, origin_surface_pos.0.z);
        let Some(origin_column) = columns.get(&origin_key).copied() else {
            columns.clear();
            return;
        };
        if Self::has_steep_neighbor(columns, &origin_column) {
            columns.clear();
            return;
        }

        let mut connected_columns = vec![origin_column];
        let mut processed_columns = FxHashSet::default();
        processed_columns.insert(origin_key);
        let mut index = 0;
        while index < connected_columns.len() {
            let column = connected_columns[index];
            for facing in BlockDirection::horizontal_worldgen() {
                let neighbor_pos = column
                    .surface_pos
                    .offset(facing.to_block_direction().to_offset());
                let neighbor_key = (neighbor_pos.0.x, neighbor_pos.0.z);
                if let Some(neighbor) = columns.get(&neighbor_key)
                    && !processed_columns.contains(&neighbor_key)
                    && !Self::has_steep_neighbor(columns, neighbor)
                {
                    connected_columns.push(*neighbor);
                    processed_columns.insert(neighbor_key);
                }
            }
            index += 1;
        }

        columns.clear();
        for column in connected_columns {
            columns.insert((column.surface_pos.0.x, column.surface_pos.0.z), column);
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors vanilla's appendBranchColumns"
    )]
    fn append_branch_columns<T: GenerationCache>(
        &self,
        columns: &mut Columns,
        chunk: &T,
        block_registry: &dyn WorldPortalExt,
        origin_surface_pos: BlockPos,
        branch_length: i32,
        carve_depth: i32,
        mut yaw: f32,
        random: &mut RandomGenerator,
    ) {
        let mut cursor_x = f64::from(origin_surface_pos.0.x);
        let mut cursor_z = f64::from(origin_surface_pos.0.z);
        let mut previous_surface_y = origin_surface_pos.0.y;
        let mut yaw_acceleration = 0.0f32;

        for step in 0..branch_length {
            cursor_x += f64::from(yaw).cos();
            cursor_z += f64::from(yaw).sin();
            let turn_direction = random.next_gaussian() as f32;
            let turn_magnitude = random.next_f32();
            yaw_acceleration =
                yaw_acceleration * 0.5 + turn_direction * turn_magnitude * self.twistiness;
            yaw += yaw_acceleration * self.turn_factor;
            let block_x = cursor_x.floor() as i32;
            let block_z = cursor_z.floor() as i32;
            let Some(surface) = self.find_carvable_surface(
                chunk,
                block_registry,
                BlockPos::new(block_x, previous_surface_y, block_z),
                self.cursor_surface_search_range,
            ) else {
                continue;
            };

            let progress = step as f32 / branch_length as f32;
            let taper = 1.0 - progress * self.tapering;
            let radius = (self.max_width as f32 * 0.5 * taper).max(0.5);
            let radius_squared = radius * radius;
            let max_depth = ((carve_depth as f32 * taper) as i32).max(1);
            let expanded_radius = radius.ceil() as i32;

            for x in block_x - expanded_radius..=block_x + expanded_radius {
                for z in block_z - expanded_radius..=block_z + expanded_radius {
                    let dx = x - block_x;
                    let dz = z - block_z;
                    if (dx * dx + dz * dz) as f32 > radius_squared || columns.contains_key(&(x, z))
                    {
                        continue;
                    }
                    let Some(column_surface) = self.find_carvable_surface(
                        chunk,
                        block_registry,
                        BlockPos::new(x, surface.pos.0.y, z),
                        self.column_surface_search_range,
                    ) else {
                        continue;
                    };
                    let mut depth = 1;
                    let mut test_pos = column_surface.pos.down();
                    while depth < max_depth
                        && self.carvable_blocks.test(block_registry, chunk, &test_pos)
                    {
                        test_pos = test_pos.down();
                        depth += 1;
                    }
                    columns.insert(
                        (x, z),
                        CarveColumn {
                            surface_pos: column_surface.pos,
                            original_surface_block: column_surface.block,
                            depth: depth - 1,
                        },
                    );
                }
            }
            previous_surface_y = surface.pos.0.y;
        }
    }

    fn seal_external_sides<T: GenerationCache>(
        &self,
        chunk: &mut T,
        block_registry: &dyn WorldPortalExt,
        columns: &Columns,
        column: &CarveColumn,
        pos: BlockPos,
        placement_block: &Block,
    ) {
        for facing in BlockDirection::horizontal_worldgen() {
            let neighbor_pos = pos.offset(facing.to_block_direction().to_offset());
            if self
                .acceptable_barrier
                .test(block_registry, chunk, &neighbor_pos)
            {
                continue;
            }
            let neighbor_column = columns.get(&(neighbor_pos.0.x, neighbor_pos.0.z));
            if neighbor_column.is_none_or(|neighbor| !neighbor.contains_y(pos.0.y))
                && GenerationCache::get_block_state(chunk, &neighbor_pos.0).to_block()
                    != placement_block
            {
                chunk.set_block_state(&neighbor_pos.0, column.original_surface_block.to_state());
            }
        }
    }

    fn seal_filled_bottom<T: GenerationCache>(
        &self,
        chunk: &mut T,
        block_registry: &dyn WorldPortalExt,
        column: &CarveColumn,
        pos: BlockPos,
        fill_block: &Block,
    ) {
        let below_pos = pos.down();
        if !self
            .acceptable_barrier
            .test(block_registry, chunk, &below_pos)
            && GenerationCache::get_block_state(chunk, &below_pos.0).to_block() != fill_block
        {
            chunk.set_block_state(&below_pos.0, column.original_surface_block.to_state());
        }
    }

    fn carve_column<T: GenerationCache>(
        &self,
        chunk: &mut T,
        block_registry: &dyn WorldPortalExt,
        columns: &Columns,
        column: CarveColumn,
        fill_level: i32,
        random: &mut RandomGenerator,
    ) {
        let air: &'static BlockState = Block::AIR.default_state;
        let carve_min_y = column.get_bottom_y();
        let mut carved_any_block = false;
        let mut carve_pos = column.surface_pos;

        while carve_pos.0.y >= carve_min_y {
            let fill_block = self
                .fill_block
                .get_optional(block_registry, chunk, random, carve_pos);
            let fill = fill_block.filter(|_| carve_pos.0.y <= fill_level);
            if fill.is_none() && Self::would_expose_side_liquid(chunk, carve_pos) {
                break;
            }

            let placed = fill.unwrap_or(air);
            let placement_block = Block::from_state_id(placed.id);
            self.seal_external_sides(
                chunk,
                block_registry,
                columns,
                &column,
                carve_pos,
                placement_block,
            );
            chunk.set_block_state(&carve_pos.0, placed);
            if fill.is_some() && carve_pos.0.y == carve_min_y {
                self.seal_filled_bottom(chunk, block_registry, &column, carve_pos, placement_block);
            }

            carved_any_block = true;
            carve_pos = carve_pos.down();
        }

        if carved_any_block
            && let Some(state) =
                self.surface_block
                    .get_optional(block_registry, chunk, random, column.surface_pos)
        {
            chunk.set_block_state(&column.surface_pos.0, state);
        }
    }
}
