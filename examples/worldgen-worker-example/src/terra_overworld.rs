use pumpkin_worldgen_api::{
    Biome, HeightmapKind, WorldgenChunkBuffer, get_default_block_state, resolve_block_state,
};

const SEA_LEVEL: i32 = 63;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TerraBiome {
    LagoonOcean,
    LagoonBeach,
    SakuraValley,
    RedwoodTaiga,
    AutumnForest,
    RedCanyon,
    SnowyAlpine,
}

pub struct TerraOverworld {
    seed: u64,
    sakura_biome_id: Option<u8>,
    autumn_biome_id: Option<u8>,
    canyon_biome_id: Option<u8>,
    alpine_biome_id: Option<u8>,
    bedrock: u16,
    deepslate: u16,
    tuff: u16,
    stone: u16,
    andesite: u16,
    gravel: u16,
    dirt: u16,
    coarse_dirt: u16,
    podzol: u16,
    grass: u16,
    moss: u16,
    sand: u16,
    sandstone: u16,
    red_sand: u16,
    red_sandstone: u16,
    terracotta: u16,
    orange_terracotta: u16,
    red_terracotta: u16,
    yellow_terracotta: u16,
    white_terracotta: u16,
    brown_terracotta: u16,
    snow_block: u16,
    packed_ice: u16,
    calcite: u16,
    water: u16,
    mossy_cobble: u16,
    spruce_log: u16,
    spruce_leaves: u16,
    cherry_log: u16,
    cherry_leaves: u16,
    oak_log: u16,
    birch_log: u16,
    oak_leaves: u16,
    azalea_leaves: u16,
    flowering_azalea_leaves: u16,
    autumn_gold: u16,
    autumn_orange: u16,
    autumn_crimson: u16,
    short_grass: u16,
    fern: u16,
    poppy: u16,
    dandelion: u16,
    cornflower: u16,
    azure_bluet: u16,
    dead_bush: u16,
}

fn block_or(name: &str, fallback: u16) -> u16 {
    get_default_block_state(name).unwrap_or(fallback)
}

fn persistent_leaves(name: &str, fallback: u16) -> u16 {
    resolve_block_state(name, &[("persistent".to_string(), "true".to_string())])
        .unwrap_or_else(|| block_or(name, fallback))
}

#[inline]
fn hash2d(x: i32, z: i32, seed: u64) -> u64 {
    let mut h = seed
        ^ (x as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (z as i64 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

#[inline]
fn hash_unit(x: i32, z: i32, seed: u64) -> f64 {
    ((hash2d(x, z, seed) >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}

#[inline]
fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[inline]
fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn value_noise(x: f64, z: f64, seed: u64) -> f64 {
    let xi = x.floor() as i32;
    let zi = z.floor() as i32;
    let fx = fade(x - f64::from(xi));
    let fz = fade(z - f64::from(zi));

    let v00 = hash_unit(xi, zi, seed);
    let v10 = hash_unit(xi + 1, zi, seed);
    let v01 = hash_unit(xi, zi + 1, seed);
    let v11 = hash_unit(xi + 1, zi + 1, seed);

    lerp(lerp(v00, v10, fx), lerp(v01, v11, fx), fz)
}

fn fbm(x: f64, z: f64, seed: u64, octaves: u32) -> f64 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut norm = 0.0;
    for i in 0..octaves {
        sum += amp
            * value_noise(
                x * freq,
                z * freq,
                seed.wrapping_add(u64::from(i) * 0x517C_C1B7),
            );
        norm += amp;
        amp *= 0.5;
        freq *= 2.02;
    }
    sum / norm
}

/// Ridged multifractal noise (`0.0..=1.0`) producing sharp alpine mountain crests.
fn ridged_fbm(x: f64, z: f64, seed: u64, octaves: u32) -> f64 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut norm = 0.0;
    let mut weight = 1.0;
    for i in 0..octaves {
        let n = value_noise(
            x * freq,
            z * freq,
            seed.wrapping_add(u64::from(i) * 0x6C62_272E),
        );
        let mut ridge = 1.0 - (2.0 * n - 1.0).abs();
        ridge = ridge * ridge * weight;
        weight = (ridge * 1.8).clamp(0.2, 1.0);
        sum += ridge * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.1;
    }
    (sum / norm).clamp(0.0, 1.0)
}

struct TerrainSample {
    height: i32,
    biome: TerraBiome,
    river_depth: f64,
}

impl TerraOverworld {
    pub fn new(seed: u64, custom_biome_ids: &[u8]) -> Self {
        Self {
            seed,
            sakura_biome_id: custom_biome_ids.first().copied(),
            autumn_biome_id: custom_biome_ids.get(1).copied(),
            canyon_biome_id: custom_biome_ids.get(2).copied(),
            alpine_biome_id: custom_biome_ids.get(3).copied(),
            bedrock: block_or("minecraft:bedrock", 1),
            deepslate: block_or("minecraft:deepslate", 1),
            tuff: block_or("minecraft:tuff", 1),
            stone: block_or("minecraft:stone", 1),
            andesite: block_or("minecraft:andesite", 1),
            gravel: block_or("minecraft:gravel", 1),
            dirt: block_or("minecraft:dirt", 1),
            coarse_dirt: block_or("minecraft:coarse_dirt", 1),
            podzol: block_or("minecraft:podzol", 1),
            grass: block_or("minecraft:grass_block", 1),
            moss: block_or("minecraft:moss_block", 1),
            sand: block_or("minecraft:sand", 1),
            sandstone: block_or("minecraft:sandstone", 1),
            red_sand: block_or("minecraft:red_sand", 1),
            red_sandstone: block_or("minecraft:red_sandstone", 1),
            terracotta: block_or("minecraft:terracotta", 1),
            orange_terracotta: block_or("minecraft:orange_terracotta", 1),
            red_terracotta: block_or("minecraft:red_terracotta", 1),
            yellow_terracotta: block_or("minecraft:yellow_terracotta", 1),
            white_terracotta: block_or("minecraft:white_terracotta", 1),
            brown_terracotta: block_or("minecraft:brown_terracotta", 1),
            snow_block: block_or("minecraft:snow_block", 1),
            packed_ice: block_or("minecraft:packed_ice", 1),
            calcite: block_or("minecraft:calcite", 1),
            water: block_or("minecraft:water", 0),
            mossy_cobble: block_or("minecraft:mossy_cobblestone", 1),
            spruce_log: block_or("minecraft:spruce_log", 1),
            spruce_leaves: persistent_leaves("minecraft:spruce_leaves", 1),
            cherry_log: block_or("minecraft:cherry_log", 1),
            cherry_leaves: persistent_leaves("minecraft:cherry_leaves", 1),
            oak_log: block_or("minecraft:oak_log", 1),
            birch_log: block_or("minecraft:birch_log", 1),
            oak_leaves: persistent_leaves("minecraft:oak_leaves", 1),
            azalea_leaves: persistent_leaves("minecraft:azalea_leaves", 1),
            flowering_azalea_leaves: persistent_leaves("minecraft:flowering_azalea_leaves", 1),
            autumn_gold: block_or("minecraft:yellow_terracotta", 1),
            autumn_orange: block_or("minecraft:orange_terracotta", 1),
            autumn_crimson: block_or("minecraft:red_terracotta", 1),
            short_grass: block_or("minecraft:short_grass", 0),
            fern: block_or("minecraft:fern", 0),
            poppy: block_or("minecraft:poppy", 0),
            dandelion: block_or("minecraft:dandelion", 0),
            cornflower: block_or("minecraft:cornflower", 0),
            azure_bluet: block_or("minecraft:azure_bluet", 0),
            dead_bush: block_or("minecraft:dead_bush", 0),
        }
    }

    fn sample_terrain(&self, wx: i32, wz: i32) -> TerrainSample {
        let xf = f64::from(wx);
        let zf = f64::from(wz);

        // Domain warp for organic coastlines, mountain arcs, and river bends.
        let warp_x = (fbm(xf / 110.0, zf / 110.0, self.seed ^ 0x1001, 2) - 0.5) * 48.0;
        let warp_z = (fbm(xf / 110.0, zf / 110.0, self.seed ^ 0x2002, 2) - 0.5) * 48.0;
        let sx = xf + warp_x;
        let sz = zf + warp_z;

        // Continentalness: ensure (0, 0) is comfortably inland on a scenic overlook.
        let spawn_boost = (-((xf * xf + zf * zf) / (180.0 * 180.0))).exp() * 0.28;
        let cont =
            (fbm(sx / 340.0, sz / 340.0, self.seed ^ 0x3003, 4) + spawn_boost).clamp(0.0, 1.0);

        // Climate channels for biome selection.
        let temp = fbm(sx / 260.0, sz / 260.0, self.seed ^ 0x4004, 3);
        let moisture = fbm(sx / 260.0, sz / 260.0, self.seed ^ 0x5005, 3);

        // Alpine ridge amplitude & detail hills.
        let mountain_mask = smoothstep(0.46, 0.80, cont);
        let ridge = ridged_fbm(sx / 155.0, sz / 155.0, self.seed ^ 0x6006, 5);
        let rolling = fbm(sx / 68.0, sz / 68.0, self.seed ^ 0x7007, 4);

        // Winding river channel carving valleys down toward sea level.
        let river_raw = fbm(sx / 210.0, sz / 210.0, self.seed ^ 0x8008, 3);
        let river_band = (river_raw - 0.5).abs();
        let river_factor =
            (1.0 - smoothstep(0.012, 0.048, river_band)) * smoothstep(0.36, 0.48, cont);

        // Base continental elevation.
        let mut h = if cont < 0.37 {
            let t = smoothstep(0.12, 0.37, cont);
            lerp(34.0, 61.0, t) + (rolling - 0.5) * 6.0
        } else {
            let inland = smoothstep(0.37, 0.82, cont);
            let lowland = lerp(62.0, 88.0, inland) + (rolling - 0.5) * 18.0;
            let alpine = mountain_mask * ridge.powf(1.55) * 115.0;
            lowland + alpine
        };

        // Determine preliminary climate biome before canyon terracing.
        let is_canyon = cont >= 0.41 && temp > 0.60 && moisture < 0.44;
        if is_canyon {
            // Dramatic stepped mesa / canyon terraces.
            let canyon_plateau = smoothstep(0.41, 0.56, cont) * (24.0 + rolling * 38.0);
            let raw_canyon = 66.0 + canyon_plateau + mountain_mask * ridge * 32.0;
            let step_size = 7.0;
            let stepped = (raw_canyon / step_size).floor() * step_size
                + smoothstep(0.25, 0.75, (raw_canyon / step_size).fract()) * step_size;
            h = lerp(
                h,
                stepped,
                smoothstep(0.58, 0.65, temp) * smoothstep(0.46, 0.38, moisture),
            );
        }

        // Carve winding river gorge.
        if river_factor > 0.001 {
            let river_bed = 56.0 + (rolling - 0.5) * 3.0;
            h = lerp(h, river_bed, river_factor.powf(0.85));
        }

        let height = (h.round() as i32).clamp(-40, 235);

        let biome = if height < SEA_LEVEL - 1 && river_factor < 0.25 {
            TerraBiome::LagoonOcean
        } else if height <= SEA_LEVEL + 2 && cont < 0.44 && !is_canyon {
            TerraBiome::LagoonBeach
        } else if height >= 122 && !is_canyon {
            TerraBiome::SnowyAlpine
        } else if is_canyon {
            TerraBiome::RedCanyon
        } else if temp < 0.43 {
            TerraBiome::RedwoodTaiga
        } else if moisture > 0.53 {
            TerraBiome::SakuraValley
        } else {
            TerraBiome::AutumnForest
        };

        TerrainSample {
            height,
            biome,
            river_depth: river_factor,
        }
    }

    pub fn spawn_position(&self) -> (i32, i32, i32) {
        let sample = self.sample_terrain(0, 0);
        (0, sample.height.max(SEA_LEVEL) + 2, 0)
    }

    pub fn generate_biomes(&self, chunk: &WorldgenChunkBuffer) {
        let base_x = chunk.get_x() * 16;
        let base_z = chunk.get_z() * 16;
        let sample = self.sample_terrain(base_x + 8, base_z + 8);
        match sample.biome {
            TerraBiome::LagoonOcean => chunk.fill_biome(Biome::WarmOcean),
            TerraBiome::LagoonBeach => chunk.fill_biome(Biome::Beach),
            TerraBiome::RedwoodTaiga => chunk.fill_biome(Biome::OldGrowthPineTaiga),
            TerraBiome::SakuraValley => {
                if let Some(id) = self.sakura_biome_id {
                    chunk.fill_biome_id(id);
                } else {
                    chunk.fill_biome(Biome::CherryGrove);
                }
            }
            TerraBiome::AutumnForest => {
                if let Some(id) = self.autumn_biome_id {
                    chunk.fill_biome_id(id);
                } else {
                    chunk.fill_biome(Biome::Meadow);
                }
            }
            TerraBiome::RedCanyon => {
                if let Some(id) = self.canyon_biome_id {
                    chunk.fill_biome_id(id);
                } else {
                    chunk.fill_biome(Biome::Badlands);
                }
            }
            TerraBiome::SnowyAlpine => {
                if let Some(id) = self.alpine_biome_id {
                    chunk.fill_biome_id(id);
                } else {
                    chunk.fill_biome(Biome::JaggedPeaks);
                }
            }
        }
    }

    pub fn generate_noise(&self, chunk: &WorldgenChunkBuffer) {
        let base_x = chunk.get_x() * 16;
        let base_z = chunk.get_z() * 16;
        let min_y = chunk.get_min_y();
        let max_y = min_y + chunk.get_height() as i32 - 1;

        chunk.fill_layer(min_y, self.bedrock);
        if min_y + 1 <= max_y {
            chunk.fill_cuboid(
                0,
                min_y + 1,
                0,
                15,
                (min_y + 3).min(max_y),
                15,
                self.deepslate,
            );
        }

        for x in 0..16u8 {
            let wx = base_x + i32::from(x);
            for z in 0..16u8 {
                let wz = base_z + i32::from(z);
                let sample = self.sample_terrain(wx, wz);
                let top = sample.height.min(max_y);

                let deepslate_top = 0.min(top);
                if deepslate_top > min_y {
                    chunk.fill_range(x, min_y + 1, deepslate_top, z, self.deepslate);
                }
                if top > deepslate_top {
                    chunk.fill_range(x, (deepslate_top + 1).max(min_y + 1), top, z, self.stone);
                }
                if top < SEA_LEVEL {
                    chunk.fill_range(
                        x,
                        (top + 1).max(min_y + 1),
                        SEA_LEVEL.min(max_y),
                        z,
                        self.water,
                    );
                }
            }
        }
    }

    fn canyon_strata(&self, y: i32) -> u16 {
        match y.rem_euclid(14) {
            0..=2 => self.terracotta,
            3..=4 => self.orange_terracotta,
            5 => self.yellow_terracotta,
            6..=7 => self.red_terracotta,
            8 => self.white_terracotta,
            9..=11 => self.red_sandstone,
            _ => self.brown_terracotta,
        }
    }

    pub fn generate_surface(&self, chunk: &WorldgenChunkBuffer) {
        let base_x = chunk.get_x() * 16;
        let base_z = chunk.get_z() * 16;
        let min_y = chunk.get_min_y();
        let mut batch = Vec::with_capacity(2048);

        // Pre-sample an 18x18 height grid to compute exact slope even on chunk borders.
        let mut heights = [0i32; 18 * 18];
        let mut biomes = [TerraBiome::SakuraValley; 16 * 16];
        for gx in 0..18i32 {
            for gz in 0..18i32 {
                let s = self.sample_terrain(base_x + gx - 1, base_z + gz - 1);
                heights[(gx as usize) * 18 + (gz as usize)] = s.height;
                if (1..=16).contains(&gx) && (1..=16).contains(&gz) {
                    biomes[((gx - 1) as usize) * 16 + ((gz - 1) as usize)] = s.biome;
                }
            }
        }

        for x in 0..16u8 {
            let wx = base_x + i32::from(x);
            let gx = usize::from(x) + 1;
            for z in 0..16u8 {
                let wz = base_z + i32::from(z);
                let gz = usize::from(z) + 1;
                let top_y = heights[gx * 18 + gz];
                if top_y <= min_y {
                    continue;
                }

                let slope = (top_y - heights[(gx - 1) * 18 + gz])
                    .abs()
                    .max((top_y - heights[(gx + 1) * 18 + gz]).abs())
                    .max((top_y - heights[gx * 18 + (gz - 1)]).abs())
                    .max((top_y - heights[gx * 18 + (gz + 1)]).abs());

                let biome = biomes[usize::from(x) * 16 + usize::from(z)];
                let h = hash2d(wx, wz, self.seed ^ 0xABCD);

                // Steep cliffs expose rock or canyon strata instead of grass/snow.
                if slope >= 4 {
                    let cliff_depth = (slope + 4).min(14);
                    for d in 0..cliff_depth {
                        let y = top_y - d;
                        if y <= min_y {
                            break;
                        }
                        let state = if biome == TerraBiome::RedCanyon {
                            self.canyon_strata(y)
                        } else if y > 135 && slope <= 5 && h % 3 == 0 {
                            self.calcite
                        } else if (wx + y + wz).rem_euclid(5) == 0 {
                            self.andesite
                        } else if (wx - y).rem_euclid(7) == 0 {
                            self.tuff
                        } else {
                            self.stone
                        };
                        batch.push((x, y, z, state));
                    }
                    continue;
                }

                // Underwater beds (oceans & carved rivers).
                if top_y < SEA_LEVEL {
                    let bed = if biome == TerraBiome::RedCanyon {
                        self.red_sand
                    } else if top_y >= SEA_LEVEL - 4 {
                        self.sand
                    } else if h % 4 == 0 {
                        self.gravel
                    } else {
                        self.sand
                    };
                    batch.push((x, top_y, z, bed));
                    for d in 1..=3 {
                        if top_y - d > min_y {
                            batch.push((x, top_y - d, z, self.sandstone));
                        }
                    }
                    continue;
                }

                match biome {
                    TerraBiome::LagoonOcean | TerraBiome::LagoonBeach => {
                        batch.push((x, top_y, z, self.sand));
                        for d in 1..=3 {
                            if top_y - d > min_y {
                                batch.push((x, top_y - d, z, self.sandstone));
                            }
                        }
                    }
                    TerraBiome::SnowyAlpine => {
                        let cap = if top_y >= 158 && slope <= 1 && h % 5 == 0 {
                            self.packed_ice
                        } else if slope >= 3 {
                            self.calcite
                        } else {
                            self.snow_block
                        };
                        batch.push((x, top_y, z, cap));
                        for d in 1..=3 {
                            if top_y - d > min_y {
                                let sub = if d == 1 && slope <= 2 {
                                    self.snow_block
                                } else {
                                    self.andesite
                                };
                                batch.push((x, top_y - d, z, sub));
                            }
                        }
                    }
                    TerraBiome::RedCanyon => {
                        let top = if slope <= 1 && top_y <= 74 {
                            self.red_sand
                        } else {
                            self.canyon_strata(top_y)
                        };
                        batch.push((x, top_y, z, top));
                        for d in 1..=8 {
                            if top_y - d > min_y {
                                batch.push((x, top_y - d, z, self.canyon_strata(top_y - d)));
                            }
                        }
                    }
                    TerraBiome::RedwoodTaiga => {
                        let top = if slope == 3 {
                            self.coarse_dirt
                        } else if h % 3 == 0 {
                            self.podzol
                        } else if h % 5 == 0 {
                            self.moss
                        } else {
                            self.grass
                        };
                        batch.push((x, top_y, z, top));
                        for d in 1..=3 {
                            if top_y - d > min_y {
                                batch.push((x, top_y - d, z, self.dirt));
                            }
                        }
                    }
                    TerraBiome::SakuraValley => {
                        let top = if slope == 3 {
                            self.coarse_dirt
                        } else if h % 6 == 0 {
                            self.moss
                        } else {
                            self.grass
                        };
                        batch.push((x, top_y, z, top));
                        for d in 1..=3 {
                            if top_y - d > min_y {
                                batch.push((x, top_y - d, z, self.dirt));
                            }
                        }
                    }
                    TerraBiome::AutumnForest => {
                        let top = if slope == 3 {
                            self.coarse_dirt
                        } else if h % 5 == 0 {
                            self.podzol
                        } else {
                            self.grass
                        };
                        batch.push((x, top_y, z, top));
                        for d in 1..=3 {
                            if top_y - d > min_y {
                                batch.push((x, top_y - d, z, self.dirt));
                            }
                        }
                    }
                }
            }
        }

        if !batch.is_empty() {
            chunk.set_blocks_batch(&batch);
        }
    }

    pub fn generate_features(&self, chunk: &WorldgenChunkBuffer) {
        if !chunk.has_neighbor_access() {
            return;
        }
        let cx = chunk.get_x();
        let cz = chunk.get_z();
        let base_x = cx * 16;
        let base_z = cz * 16;
        let min_y = chunk.get_min_y();
        let heightmap = chunk.get_heightmap_by_kind(HeightmapKind::OceanFloor);
        let mut blocks = Vec::with_capacity(1024);

        // Ground flora (grass, ferns, wildflowers).
        for x in 0..16u8 {
            let wx = base_x + i32::from(x);
            for z in 0..16u8 {
                let wz = base_z + i32::from(z);
                let top_y = heightmap[(x as usize) * 16 + (z as usize)];
                if top_y <= SEA_LEVEL || top_y < min_y {
                    continue;
                }
                let sample = self.sample_terrain(wx, wz);
                let h = hash2d(wx, wz, self.seed ^ 0xF00D);
                let plant = match sample.biome {
                    TerraBiome::SakuraValley if h % 7 == 0 => match (h >> 8) % 5 {
                        0 => self.poppy,
                        1 => self.azure_bluet,
                        2 => self.cornflower,
                        _ => self.short_grass,
                    },
                    TerraBiome::AutumnForest if h % 6 == 0 => match (h >> 8) % 5 {
                        0 => self.dandelion,
                        1 => self.poppy,
                        2 => self.fern,
                        _ => self.short_grass,
                    },
                    TerraBiome::RedwoodTaiga if h % 8 == 0 => {
                        if (h >> 8) % 2 == 0 {
                            self.fern
                        } else {
                            self.short_grass
                        }
                    }
                    TerraBiome::RedCanyon if h % 31 == 0 => self.dead_bush,
                    _ => 0,
                };
                if plant != 0 {
                    blocks.push((i32::from(x), top_y + 1, i32::from(z), plant));
                }
            }
        }

        // Signature cross-chunk trees & boulders (3–4 attempts per chunk).
        for attempt in 0..4 {
            let h = hash2d(
                cx * 47 + attempt * 19,
                cz * 47 - attempt * 23,
                self.seed ^ 0x77EE,
            );
            let dx = ((h >> 4) & 0xF) as i32;
            let dz = ((h >> 8) & 0xF) as i32;
            let wx = base_x + dx;
            let wz = base_z + dz;
            let top_y = heightmap[(dx as usize) * 16 + (dz as usize)];
            if top_y <= SEA_LEVEL + 1 || top_y < min_y {
                continue;
            }
            let sample = self.sample_terrain(wx, wz);
            if sample.river_depth > 0.2 {
                continue;
            }

            // Avoid placing trees on near-vertical cliff faces.
            let neighbor_h = self.sample_terrain(wx + 2, wz).height;
            if (neighbor_h - top_y).abs() > 3 {
                continue;
            }

            match sample.biome {
                TerraBiome::RedwoodTaiga => {
                    if attempt == 0 {
                        self.push_giant_redwood(
                            &mut blocks,
                            dx,
                            top_y,
                            dz,
                            16 + ((h >> 12) % 10) as i32,
                        );
                    } else if attempt == 3 && (h >> 16) % 3 == 0 {
                        self.push_mossy_boulder(&mut blocks, dx, top_y, dz);
                    }
                }
                TerraBiome::SakuraValley => {
                    if attempt < 2 {
                        self.push_sakura_tree(
                            &mut blocks,
                            dx,
                            top_y,
                            dz,
                            6 + ((h >> 12) % 4) as i32,
                            h,
                        );
                    }
                }
                TerraBiome::AutumnForest => {
                    if attempt < 3 {
                        self.push_autumn_tree(
                            &mut blocks,
                            dx,
                            top_y,
                            dz,
                            6 + ((h >> 12) % 4) as i32,
                            h,
                        );
                    } else if (h >> 16) % 3 == 0 {
                        self.push_mossy_boulder(&mut blocks, dx, top_y, dz);
                    }
                }
                TerraBiome::SnowyAlpine => {
                    // Alpine pine treeline up to Y = 138.
                    if attempt == 0 && top_y < 138 {
                        self.push_alpine_spruce(
                            &mut blocks,
                            dx,
                            top_y,
                            dz,
                            8 + ((h >> 12) % 5) as i32,
                        );
                    }
                }
                TerraBiome::RedCanyon | TerraBiome::LagoonOcean | TerraBiome::LagoonBeach => {}
            }
        }

        if !blocks.is_empty() {
            chunk.set_neighbor_blocks_batch(&blocks);
        }
    }

    fn push_giant_redwood(
        &self,
        blocks: &mut Vec<(i32, i32, i32, u16)>,
        dx: i32,
        ground_y: i32,
        dz: i32,
        height: i32,
    ) {
        // 2x2 massive trunk.
        for dy in 0..=height {
            for ox in 0..=1 {
                for oz in 0..=1 {
                    blocks.push((dx + ox, ground_y + dy, dz + oz, self.spruce_log));
                }
            }
        }
        // Tiered conical spruce foliage on upper 60% of trunk.
        let start = height * 2 / 5;
        for dy in start..=(height + 2) {
            let progress = f64::from(dy - start) / f64::from((height + 2 - start).max(1));
            let radius = ((1.0 - progress) * 4.2 + 0.8).round() as i32;
            for ox in -radius..=(radius + 1) {
                for oz in -radius..=(radius + 1) {
                    let cx = f64::from(ox) - 0.5;
                    let cz = f64::from(oz) - 0.5;
                    if cx * cx + cz * cz > f64::from(radius * radius) + 1.2 {
                        continue;
                    }
                    if dy <= height && (0..=1).contains(&ox) && (0..=1).contains(&oz) {
                        continue;
                    }
                    blocks.push((dx + ox, ground_y + dy, dz + oz, self.spruce_leaves));
                }
            }
        }
        blocks.push((dx, ground_y + height + 3, dz, self.spruce_leaves));
    }

    fn push_alpine_spruce(
        &self,
        blocks: &mut Vec<(i32, i32, i32, u16)>,
        dx: i32,
        ground_y: i32,
        dz: i32,
        height: i32,
    ) {
        for dy in 1..=height {
            blocks.push((dx, ground_y + dy, dz, self.spruce_log));
        }
        for dy in 3..=(height + 1) {
            let radius: i32 = if dy >= height {
                1
            } else if dy % 2 == 0 {
                2
            } else {
                1
            };
            for ox in -radius..=radius {
                for oz in -radius..=radius {
                    if ox.abs() + oz.abs() > radius + 1 {
                        continue;
                    }
                    if dy <= height && ox == 0 && oz == 0 {
                        continue;
                    }
                    blocks.push((dx + ox, ground_y + dy, dz + oz, self.spruce_leaves));
                }
            }
        }
        blocks.push((dx, ground_y + height + 2, dz, self.spruce_leaves));
    }

    fn push_sakura_tree(
        &self,
        blocks: &mut Vec<(i32, i32, i32, u16)>,
        dx: i32,
        ground_y: i32,
        dz: i32,
        height: i32,
        hash: u64,
    ) {
        let lean_x = if (hash >> 20) & 1 == 0 { 1 } else { -1 };
        let lean_z = if (hash >> 21) & 1 == 0 { 1 } else { -1 };
        let mut tx = dx;
        let mut tz = dz;

        for dy in 1..=height {
            if dy >= height - 2 {
                tx = dx + lean_x;
            }
            if dy >= height - 1 {
                tz = dz + lean_z;
            }
            blocks.push((tx, ground_y + dy, tz, self.cherry_log));
        }

        let crown = ground_y + height - 1;
        for ly in 0..=3i32 {
            let r: i32 = match ly {
                0 => 2,
                1 => 4,
                2 => 3,
                _ => 2,
            };
            for ox in -r..=r {
                for oz in -r..=r {
                    if ox * ox + oz * oz > r * r + 1 {
                        continue;
                    }
                    if ly == 0 && ox == 0 && oz == 0 {
                        continue;
                    }
                    blocks.push((tx + ox, crown + ly, tz + oz, self.cherry_leaves));
                }
            }
        }
    }

    fn push_autumn_tree(
        &self,
        blocks: &mut Vec<(i32, i32, i32, u16)>,
        dx: i32,
        ground_y: i32,
        dz: i32,
        height: i32,
        hash: u64,
    ) {
        let log = if (hash >> 19) & 1 == 0 {
            self.birch_log
        } else {
            self.oak_log
        };
        let palette = match (hash >> 22) % 3 {
            0 => (self.autumn_gold, self.autumn_orange),
            1 => (self.autumn_orange, self.autumn_crimson),
            _ => (self.oak_leaves, self.flowering_azalea_leaves),
        };

        for dy in 1..=height {
            blocks.push((dx, ground_y + dy, dz, log));
        }

        let crown = ground_y + height - 2;
        for ly in 0..=3i32 {
            let r: i32 = match ly {
                0 | 2 => 2,
                1 => 3,
                _ => 1,
            };
            for ox in -r..=r {
                for oz in -r..=r {
                    if ox * ox + oz * oz > r * r + 1 {
                        continue;
                    }
                    if ly <= 1 && ox == 0 && oz == 0 {
                        continue;
                    }
                    let leaf = if (ox + oz + ly).rem_euclid(3) == 0 {
                        palette.1
                    } else if palette.0 == self.oak_leaves && (ox * oz).rem_euclid(4) == 0 {
                        self.azalea_leaves
                    } else {
                        palette.0
                    };
                    blocks.push((dx + ox, crown + ly, dz + oz, leaf));
                }
            }
        }
    }

    fn push_mossy_boulder(
        &self,
        blocks: &mut Vec<(i32, i32, i32, u16)>,
        dx: i32,
        ground_y: i32,
        dz: i32,
    ) {
        for ox in -1i32..=1 {
            for oz in -1i32..=1 {
                for oy in 0i32..=1 {
                    if oy == 1 && ox.abs() + oz.abs() > 1 {
                        continue;
                    }
                    let state = if oy == 1 {
                        self.mossy_cobble
                    } else {
                        self.andesite
                    };
                    blocks.push((dx + ox, ground_y + oy, dz + oz, state));
                }
            }
        }
    }
}
