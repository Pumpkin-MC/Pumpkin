use pumpkin_data::fluid::Fluid;
use pumpkin_data::loaded_tags::HolderSet;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockDirection, BlockStateId, HorizontalFacingExt};
use pumpkin_util::math::clamped_map;
use pumpkin_util::math::float_provider::{ClampedNormalFloatProvider, FloatProvider};
use pumpkin_util::math::int_provider::IntProvider;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::{RandomGenerator, RandomImpl};

use super::{
    BaseBlockTransformer, Column, at_y, grow_speleothem, is_empty_or_water,
    is_neither_empty_nor_water, place_base_block_if_possible,
};
use crate::generation::proto_chunk::GenerationCache;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacementMode {
    FloorAndCeiling,
    FloorOnly,
    CeilingOnly,
}

#[derive(Clone, Copy, Debug)]
pub struct PlacementOptions {
    pub placement_mode: PlacementMode,
    pub base_block_transformer: BaseBlockTransformer,
    pub allow_water_placement: bool,
}

pub struct SpeleothemClusterFeature {
    pub base_block: &'static Block,
    pub pointed_block: &'static Block,
    pub replaceable_blocks: HolderSet,
    pub floor_to_ceiling_search_range: i32,
    pub height: IntProvider,
    pub radius: IntProvider,
    pub max_stalagmite_stalactite_height_diff: i32,
    pub height_deviation: i32,
    pub speleothem_block_layer_thickness: IntProvider,
    pub density: FloatProvider,
    pub wetness: FloatProvider,
    pub chance_of_speleothem_at_max_distance_from_center: f32,
    pub max_distance_from_edge_affecting_chance_of_speleothem: i32,
    pub max_distance_from_center_affecting_height_bias: i32,
    pub placement_options: PlacementOptions,
}

impl SpeleothemClusterFeature {
    pub fn generate<T: GenerationCache>(
        &self,
        chunk: &mut T,
        random: &mut RandomGenerator,
        origin: BlockPos,
    ) -> bool {
        if !is_empty_or_water(GenerationCache::get_block_state(chunk, &origin.0)) {
            return false;
        }

        let height = self.height.get(random);
        let wetness = self.wetness.get(random);
        let density = self.density.get(random);
        let x_radius = self.radius.get(random);
        let z_radius = self.radius.get(random);

        for dx in -x_radius..=x_radius {
            for dz in -z_radius..=z_radius {
                let chance =
                    self.get_chance_of_stalagmite_or_stalactite(x_radius, z_radius, dx, dz);
                let pos = origin.add(dx, 0, dz);
                self.place_column(chunk, random, pos, dx, dz, wetness, chance, height, density);
            }
        }
        true
    }

    fn can_place_at(&self, state: BlockStateId) -> bool {
        if self.placement_options.allow_water_placement {
            is_empty_or_water(state)
        } else {
            state.to_state().is_air()
        }
    }

    fn get_available_speleothem_height<T: GenerationCache>(
        &self,
        chunk: &T,
        base_pos: BlockPos,
        direction: BlockDirection,
        desired_height: i32,
    ) -> i32 {
        let mut pos = base_pos;
        let mut available_height = 0;
        while available_height < desired_height
            && self.can_place_at(GenerationCache::get_block_state(chunk, &pos.0))
        {
            available_height += 1;
            pos = pos.offset(direction.to_offset());
        }
        available_height
    }

    #[expect(clippy::too_many_arguments, reason = "mirrors vanilla's placeColumn")]
    #[expect(clippy::too_many_lines, reason = "mirrors vanilla's placeColumn")]
    fn place_column<T: GenerationCache>(
        &self,
        chunk: &mut T,
        random: &mut RandomGenerator,
        pos: BlockPos,
        dx: i32,
        dz: i32,
        chance_of_water: f32,
        chance_of_stalagmite_or_stalactite: f64,
        cluster_height: i32,
        density: f32,
    ) {
        let Some(scanned_column) = Column::scan(
            chunk,
            pos,
            self.floor_to_ceiling_search_range,
            |state| self.can_place_at(state),
            is_neither_empty_nor_water,
        ) else {
            return;
        };
        let placement_column = self.filter_placement_column(scanned_column);
        let ceiling = placement_column.ceiling;
        let base_floor = placement_column.floor;
        if ceiling.is_none() && base_floor.is_none() {
            return;
        }

        let want_pool = random.next_f32() < chance_of_water;
        let column = match base_floor {
            Some(base_floor_y)
                if want_pool && self.can_place_pool(chunk, at_y(pos, base_floor_y)) =>
            {
                chunk.set_block_state(&at_y(pos, base_floor_y).0, Block::WATER.default_state);
                placement_column.with_floor(Some(base_floor_y - 1))
            }
            _ => placement_column,
        };

        let floor = column.floor;
        let want_stalactite = random.next_f64() < chance_of_stalagmite_or_stalactite;
        let stalactite_height = match ceiling {
            Some(ceiling_y) if want_stalactite && !Self::is_lava(chunk, at_y(pos, ceiling_y)) => {
                let ceiling_thickness = self.speleothem_block_layer_thickness.get(random);
                self.replace_blocks_with_base_blocks(
                    chunk,
                    at_y(pos, ceiling_y),
                    ceiling_thickness,
                    BlockDirection::Up,
                );
                let max_height_for_this_column = if self.placement_options.placement_mode
                    == PlacementMode::FloorAndCeiling
                    && let Some(floor_y) = floor
                {
                    cluster_height.min(ceiling_y - floor_y)
                } else {
                    self.get_max_height_for_this_column(scanned_column, cluster_height)
                };
                self.get_speleothem_height(random, dx, dz, density, max_height_for_this_column)
            }
            _ => 0,
        };

        let want_stalagmite = random.next_f64() < chance_of_stalagmite_or_stalactite;
        let stalagmite_height = match floor {
            Some(floor_y) if want_stalagmite && !Self::is_lava(chunk, at_y(pos, floor_y)) => {
                let floor_thickness = self.speleothem_block_layer_thickness.get(random);
                self.replace_blocks_with_base_blocks(
                    chunk,
                    at_y(pos, floor_y),
                    floor_thickness,
                    BlockDirection::Down,
                );
                if ceiling.is_some() {
                    (stalactite_height
                        + random.next_inbetween_i32(
                            -self.max_stalagmite_stalactite_height_diff,
                            self.max_stalagmite_stalactite_height_diff,
                        ))
                    .max(0)
                } else {
                    let max_height_for_this_column =
                        self.get_max_height_for_this_column(scanned_column, cluster_height);
                    self.get_speleothem_height(random, dx, dz, density, max_height_for_this_column)
                }
            }
            _ => 0,
        };

        let (mut actual_stalactite_height, mut actual_stalagmite_height) = match (ceiling, floor) {
            (Some(ceiling_y), Some(floor_y))
                if ceiling_y - stalactite_height <= floor_y + stalagmite_height =>
            {
                let lowest_stalactite_bottom = (ceiling_y - stalactite_height).max(floor_y + 1);
                let highest_stalagmite_top = (floor_y + stalagmite_height).min(ceiling_y - 1);
                let actual_stalactite_bottom =
                    random.next_inbetween_i32(lowest_stalactite_bottom, highest_stalagmite_top + 1);
                let actual_stalagmite_top = actual_stalactite_bottom - 1;
                (
                    ceiling_y - actual_stalactite_bottom,
                    actual_stalagmite_top - floor_y,
                )
            }
            _ => (stalactite_height, stalagmite_height),
        };

        if let Some(ceiling_y) = ceiling {
            actual_stalactite_height = self.get_available_speleothem_height(
                chunk,
                at_y(pos, ceiling_y - 1),
                BlockDirection::Down,
                actual_stalactite_height,
            );
        }
        if let Some(floor_y) = floor {
            actual_stalagmite_height = self.get_available_speleothem_height(
                chunk,
                at_y(pos, floor_y + 1),
                BlockDirection::Up,
                actual_stalagmite_height,
            );
        }

        let merge_tips = random.next_bool()
            && actual_stalactite_height > 0
            && actual_stalagmite_height > 0
            && column.height() == Some(actual_stalactite_height + actual_stalagmite_height);
        if let Some(ceiling_y) = ceiling {
            grow_speleothem(
                chunk,
                at_y(pos, ceiling_y - 1),
                BlockDirection::Down,
                actual_stalactite_height,
                merge_tips,
                self.base_block,
                self.pointed_block,
                self.replaceable_blocks,
                self.placement_options.base_block_transformer,
            );
        }
        if let Some(floor_y) = floor {
            grow_speleothem(
                chunk,
                at_y(pos, floor_y + 1),
                BlockDirection::Up,
                actual_stalagmite_height,
                merge_tips,
                self.base_block,
                self.pointed_block,
                self.replaceable_blocks,
                self.placement_options.base_block_transformer,
            );
        }
    }

    fn filter_placement_column(&self, scanned_column: Column) -> Column {
        let mode = self.placement_options.placement_mode;
        Column {
            floor: if mode == PlacementMode::CeilingOnly {
                None
            } else {
                scanned_column.floor
            },
            ceiling: if mode == PlacementMode::FloorOnly {
                None
            } else {
                scanned_column.ceiling
            },
        }
    }

    fn get_max_height_for_this_column(&self, scanned_column: Column, cluster_height: i32) -> i32 {
        match scanned_column.height() {
            Some(height)
                if self.placement_options.placement_mode != PlacementMode::FloorAndCeiling =>
            {
                cluster_height.min(height)
            }
            _ => cluster_height,
        }
    }

    fn is_lava<T: GenerationCache>(chunk: &T, pos: BlockPos) -> bool {
        GenerationCache::get_block_state(chunk, &pos.0).to_block() == &Block::LAVA
    }

    fn get_speleothem_height(
        &self,
        random: &mut RandomGenerator,
        dx: i32,
        dz: i32,
        density: f32,
        max_height: i32,
    ) -> i32 {
        if random.next_f32() > density {
            return 0;
        }
        let distance_from_center = dx.abs() + dz.abs();
        let height_mean = clamped_map(
            f64::from(distance_from_center),
            0.0,
            f64::from(self.max_distance_from_center_affecting_height_bias),
            f64::from(max_height) / 2.0,
            0.0,
        ) as f32;
        ClampedNormalFloatProvider::new(
            height_mean,
            self.height_deviation as f32,
            0.0,
            max_height as f32,
        )
        .get(random) as i32
    }

    fn can_place_pool<T: GenerationCache>(&self, chunk: &T, pos: BlockPos) -> bool {
        let block = GenerationCache::get_block_state(chunk, &pos.0).to_block();
        if block == &Block::WATER || block == self.base_block || block == self.pointed_block {
            return false;
        }
        if Self::is_water_fluid(chunk, pos.up()) {
            return false;
        }
        for direction in BlockDirection::horizontal_worldgen() {
            if !Self::can_be_adjacent_to_water(
                chunk,
                pos.offset(direction.to_block_direction().to_offset()),
            ) {
                return false;
            }
        }
        Self::can_be_adjacent_to_water(chunk, pos.down())
    }

    fn is_water_fluid<T: GenerationCache>(chunk: &T, pos: BlockPos) -> bool {
        chunk
            .get_fluid_and_fluid_state(&pos.0)
            .0
            .matches_type(&Fluid::WATER)
    }

    fn can_be_adjacent_to_water<T: GenerationCache>(chunk: &T, pos: BlockPos) -> bool {
        GenerationCache::get_block_state(chunk, &pos.0)
            .to_block()
            .has_tag(&tag::Block::MINECRAFT_BASE_STONE_OVERWORLD)
            || Self::is_water_fluid(chunk, pos)
    }

    fn replace_blocks_with_base_blocks<T: GenerationCache>(
        &self,
        chunk: &mut T,
        first_pos: BlockPos,
        max_count: i32,
        direction: BlockDirection,
    ) {
        let mut pos = first_pos;
        for _ in 0..max_count {
            if !place_base_block_if_possible(chunk, pos, self.base_block, self.replaceable_blocks) {
                return;
            }
            pos = pos.offset(direction.to_offset());
        }
    }

    fn get_chance_of_stalagmite_or_stalactite(
        &self,
        x_radius: i32,
        z_radius: i32,
        dx: i32,
        dz: i32,
    ) -> f64 {
        let x_distance_from_edge = x_radius - dx.abs();
        let z_distance_from_edge = z_radius - dz.abs();
        let distance_from_edge = x_distance_from_edge.min(z_distance_from_edge);
        f64::from(clamped_map(
            distance_from_edge as f32,
            0.0,
            self.max_distance_from_edge_affecting_chance_of_speleothem as f32,
            self.chance_of_speleothem_at_max_distance_from_center,
            1.0,
        ))
    }
}
