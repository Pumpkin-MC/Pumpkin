mod sky_islands;
mod terra_overworld;

use pumpkin_worldgen_api::{
    Biome, HeightmapKind, WorldgenChunkBuffer, WorldgenGenerator, get_default_block_state,
    register_worldgen_worker,
};
use sky_islands::SkyIslands;
use terra_overworld::TerraOverworld;

enum WorkerMode {
    HybridCrystal {
        lowland_surface: u16,
        subsurface: u16,
        ridge_surface: u16,
        peak_surface: u16,
        spire_body: u16,
        spire_tip: u16,
        water_state: u16,
    },
    PlotGrid {
        bedrock: u16,
        stone: u16,
        dirt: u16,
        grass: u16,
        road: u16,
        road_center: u16,
        border_base: u16,
        border_top: u16,
        corner_light: u16,
    },
    SkyIslands(Box<SkyIslands>),
    TerraOverworld(Box<TerraOverworld>),
}

struct ExampleWorldgenWorker {
    seed: u64,
    mode: WorkerMode,
}

fn block_or(name: &str, fallback: u16) -> u16 {
    get_default_block_state(name).unwrap_or(fallback)
}

impl WorldgenGenerator for ExampleWorldgenWorker {
    fn new(seed: u64, config: &[u8]) -> Self {
        let mode = match config.first().copied().unwrap_or(0) {
            1 => WorkerMode::PlotGrid {
                bedrock: block_or("minecraft:bedrock", 1),
                stone: block_or("minecraft:stone", 1),
                dirt: block_or("minecraft:dirt", 1),
                grass: block_or("minecraft:grass_block", 1),
                road: block_or("minecraft:polished_andesite", 1),
                road_center: block_or("minecraft:stone_bricks", 1),
                border_base: block_or("minecraft:smooth_stone", 1),
                border_top: block_or("minecraft:smooth_stone_slab", 1),
                corner_light: block_or("minecraft:sea_lantern", 1),
            },
            2 => WorkerMode::SkyIslands(Box::new(SkyIslands::new(seed))),
            3 => WorkerMode::TerraOverworld(Box::new(TerraOverworld::new(
                seed,
                config.get(1..).unwrap_or(&[]),
            ))),
            _ => WorkerMode::HybridCrystal {
                lowland_surface: block_or("minecraft:moss_block", 1),
                subsurface: block_or("minecraft:blackstone", 1),
                ridge_surface: block_or("minecraft:calcite", 1),
                peak_surface: block_or("minecraft:amethyst_block", 1),
                spire_body: block_or("minecraft:dark_prismarine", 1),
                spire_tip: block_or("minecraft:sea_lantern", 1),
                water_state: block_or("minecraft:water", 0),
            },
        };

        Self { seed, mode }
    }

    fn generate_biomes(&mut self, chunk: &WorldgenChunkBuffer) {
        match &self.mode {
            WorkerMode::PlotGrid { .. } => chunk.fill_biome(Biome::Plains),
            WorkerMode::SkyIslands(sky) => sky.generate_biomes(chunk),
            WorkerMode::TerraOverworld(terra) => terra.generate_biomes(chunk),
            WorkerMode::HybridCrystal { .. } => {}
        }
    }

    fn generate_noise(&mut self, chunk: &WorldgenChunkBuffer) {
        match &self.mode {
            WorkerMode::SkyIslands(sky) => {
                sky.generate_noise(chunk);
                return;
            }
            WorkerMode::TerraOverworld(terra) => {
                terra.generate_noise(chunk);
                return;
            }
            _ => {}
        }
        let WorkerMode::PlotGrid {
            bedrock,
            stone,
            dirt,
            grass,
            road,
            road_center,
            border_base,
            border_top,
            corner_light,
        } = self.mode
        else {
            return;
        };

        const PLOT_SIZE: i32 = 32;
        const ROAD_WIDTH: i32 = 5;
        const CELL: i32 = PLOT_SIZE + ROAD_WIDTH;

        chunk.fill_layer(0, bedrock);
        chunk.fill_cuboid(0, 1, 0, 15, 60, 15, stone);
        chunk.fill_cuboid(0, 61, 0, 15, 63, 15, dirt);

        let base_x = chunk.get_x() * 16;
        let base_z = chunk.get_z() * 16;
        let mut top_batch = Vec::with_capacity(320);

        for x in 0..16u8 {
            let gx = (base_x + i32::from(x)).rem_euclid(CELL);
            for z in 0..16u8 {
                let gz = (base_z + i32::from(z)).rem_euclid(CELL);
                let in_plot_x = gx < PLOT_SIZE;
                let in_plot_z = gz < PLOT_SIZE;

                if in_plot_x && in_plot_z {
                    top_batch.push((x, 64, z, grass));
                } else {
                    let on_rim_x = gx == PLOT_SIZE || gx == CELL - 1;
                    let on_rim_z = gz == PLOT_SIZE || gz == CELL - 1;
                    if (on_rim_x && in_plot_z) || (on_rim_z && in_plot_x) {
                        top_batch.push((x, 64, z, border_base));
                        top_batch.push((x, 65, z, border_top));
                    } else if on_rim_x && on_rim_z {
                        top_batch.push((x, 64, z, corner_light));
                        top_batch.push((x, 65, z, border_top));
                    } else if gx == PLOT_SIZE + 2 || gz == PLOT_SIZE + 2 {
                        top_batch.push((x, 64, z, road_center));
                    } else {
                        top_batch.push((x, 64, z, road));
                    }
                }
            }
        }

        chunk.set_blocks_batch(&top_batch);
    }

    fn generate_surface(&mut self, chunk: &WorldgenChunkBuffer) {
        match &self.mode {
            WorkerMode::SkyIslands(sky) => {
                sky.generate_surface(chunk);
                return;
            }
            WorkerMode::TerraOverworld(terra) => {
                terra.generate_surface(chunk);
                return;
            }
            _ => {}
        }
        let WorkerMode::HybridCrystal {
            lowland_surface,
            subsurface,
            ridge_surface,
            peak_surface,
            ..
        } = self.mode
        else {
            return;
        };

        chunk.run_vanilla();

        let min_y = chunk.get_min_y();
        let sea_level = chunk.get_sea_level();
        let heightmap = chunk.get_heightmap_by_kind(HeightmapKind::OceanFloor);
        let mut batch = Vec::with_capacity(768);

        for x in 0..16u8 {
            for z in 0..16u8 {
                let top_y = heightmap[(x as usize) * 16 + (z as usize)];
                if top_y < sea_level || top_y < min_y {
                    continue;
                }
                if chunk.is_liquid(x, top_y + 1, z) {
                    continue;
                }

                let surface = if top_y >= 88 {
                    peak_surface
                } else if top_y >= 74 {
                    ridge_surface
                } else {
                    lowland_surface
                };

                batch.push((x, top_y, z, surface));
                if top_y - 1 >= min_y {
                    batch.push((x, top_y - 1, z, subsurface));
                }
                if top_y - 2 >= min_y {
                    batch.push((x, top_y - 2, z, subsurface));
                }
            }
        }

        chunk.set_blocks_batch(&batch);
    }

    fn generate_features(&mut self, chunk: &WorldgenChunkBuffer) {
        match &self.mode {
            WorkerMode::SkyIslands(sky) => {
                sky.generate_features(chunk);
                return;
            }
            WorkerMode::TerraOverworld(terra) => {
                terra.generate_features(chunk);
                return;
            }
            _ => {}
        }
        let WorkerMode::HybridCrystal {
            peak_surface,
            spire_body,
            spire_tip,
            water_state,
            ..
        } = self.mode
        else {
            return;
        };

        chunk.run_vanilla();

        let cx = chunk.get_x() as u64;
        let cz = chunk.get_z() as u64;
        let hash = self.seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ cx.wrapping_mul(0xBF58_476D_1CE4_E5B9)
            ^ cz.wrapping_mul(0x94D0_49BB_1331_11EB);

        if hash % 3 != 0 {
            return;
        }

        let dx = ((hash >> 4) & 0xF) as i32;
        let dz = ((hash >> 8) & 0xF) as i32;
        let top_y = chunk.get_top_y(dx as u8, dz as u8);
        if top_y < 63 {
            return;
        }
        if chunk.get_block_state_id(dx as u8, top_y, dz as u8) == water_state {
            return;
        }

        let spire_height = 6 + ((hash >> 12) % 7) as i32;
        if chunk.has_neighbor_access() {
            let mut blocks = Vec::with_capacity((spire_height as usize) + 12);
            for (ox, oz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                blocks.push((dx + ox, top_y + 1, dz + oz, spire_body));
                blocks.push((dx + ox, top_y + 2, dz + oz, peak_surface));
            }
            for dy in 1..spire_height {
                let state = if dy % 2 == 0 {
                    peak_surface
                } else {
                    spire_body
                };
                blocks.push((dx, top_y + dy, dz, state));
            }
            blocks.push((dx, top_y + spire_height, dz, spire_tip));
            chunk.set_neighbor_blocks_batch(&blocks);
        }
    }

    fn find_spawn_position(&mut self) -> Option<(i32, i32, i32)> {
        match &self.mode {
            WorkerMode::PlotGrid { .. } => Some((16, 65, 16)),
            WorkerMode::SkyIslands(_) => Some((0, 102, 0)),
            WorkerMode::TerraOverworld(terra) => Some(terra.spawn_position()),
            WorkerMode::HybridCrystal { .. } => None,
        }
    }
}

register_worldgen_worker!(ExampleWorldgenWorker);
