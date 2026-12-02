use pumpkin_worldgen_api::{
    Biome, HeightmapKind, WorldgenChunkBuffer, get_default_block_state, resolve_block_state,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum IslandTheme {
    SpawnSanctuary,
    CherryGrove,
    EmeraldMeadow,
    CrystalPeak,
}

pub struct SkyIslands {
    seed: u64,
    stone: u16,
    deepslate: u16,
    cobbled_deepslate: u16,
    mossy_cobble: u16,
    dirt: u16,
    grass: u16,
    moss: u16,
    calcite: u16,
    amethyst: u16,
    prismarine: u16,
    sea_lantern: u16,
    glowstone: u16,
    stone_bricks: u16,
    chiseled_stone_bricks: u16,
    quartz: u16,
    lantern: u16,
    water: u16,
    cherry_log: u16,
    cherry_leaves: u16,
    oak_log: u16,
    oak_leaves: u16,
    azalea_leaves: u16,
    flowering_azalea_leaves: u16,
    short_grass: u16,
    poppy: u16,
    dandelion: u16,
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
        freq *= 2.03;
    }
    sum / norm
}

struct ColumnSample {
    top_y: i32,
    bottom_y: i32,
    theme: IslandTheme,
    edge_factor: f64,
}

impl SkyIslands {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            stone: block_or("minecraft:stone", 1),
            deepslate: block_or("minecraft:deepslate", 1),
            cobbled_deepslate: block_or("minecraft:cobbled_deepslate", 1),
            mossy_cobble: block_or("minecraft:mossy_cobblestone", 1),
            dirt: block_or("minecraft:dirt", 1),
            grass: block_or("minecraft:grass_block", 1),
            moss: block_or("minecraft:moss_block", 1),
            calcite: block_or("minecraft:calcite", 1),
            amethyst: block_or("minecraft:amethyst_block", 1),
            prismarine: block_or("minecraft:dark_prismarine", 1),
            sea_lantern: block_or("minecraft:sea_lantern", 1),
            glowstone: block_or("minecraft:glowstone", 1),
            stone_bricks: block_or("minecraft:stone_bricks", 1),
            chiseled_stone_bricks: block_or("minecraft:chiseled_stone_bricks", 1),
            quartz: block_or("minecraft:quartz_block", 1),
            lantern: block_or("minecraft:lantern", 1),
            water: block_or("minecraft:water", 0),
            cherry_log: block_or("minecraft:cherry_log", 1),
            cherry_leaves: persistent_leaves("minecraft:cherry_leaves", 1),
            oak_log: block_or("minecraft:oak_log", 1),
            oak_leaves: persistent_leaves("minecraft:oak_leaves", 1),
            azalea_leaves: persistent_leaves("minecraft:azalea_leaves", 1),
            flowering_azalea_leaves: persistent_leaves("minecraft:flowering_azalea_leaves", 1),
            short_grass: block_or("minecraft:short_grass", 0),
            poppy: block_or("minecraft:poppy", 0),
            dandelion: block_or("minecraft:dandelion", 0),
        }
    }

    fn theme_at(&self, wx: i32, wz: i32) -> IslandTheme {
        let dist_sq = i64::from(wx) * i64::from(wx) + i64::from(wz) * i64::from(wz);
        if dist_sq <= 30 * 30 {
            return IslandTheme::SpawnSanctuary;
        }
        let region = fbm(
            f64::from(wx) / 140.0,
            f64::from(wz) / 140.0,
            self.seed ^ 0xA1B2_C3D4,
            3,
        );
        if region > 0.61 {
            IslandTheme::CrystalPeak
        } else if region > 0.44 {
            IslandTheme::CherryGrove
        } else {
            IslandTheme::EmeraldMeadow
        }
    }

    fn sample_column(&self, wx: i32, wz: i32) -> Option<ColumnSample> {
        let xf = f64::from(wx);
        let zf = f64::from(wz);

        // Guaranteed lush spawn sanctuary island centered at (0, 100, 0).
        let dist = (xf * xf + zf * zf).sqrt();
        let spawn_wobble = fbm(xf / 14.0, zf / 14.0, self.seed ^ 0x1337, 3) * 6.5;
        let spawn_radius = 25.0 + spawn_wobble;
        if dist < spawn_radius {
            let edge = ((spawn_radius - dist) / spawn_radius).clamp(0.0, 1.0);
            let smooth = edge * edge * (3.0 - 2.0 * edge);
            let plaza_flat = if dist < 8.5 {
                0.0
            } else {
                (fbm(xf / 16.0, zf / 16.0, self.seed ^ 0x2222, 3) - 0.5)
                    * 5.0
                    * (1.0 - (8.5 / dist).min(1.0))
            };
            let top_y = (100.0 + plaza_flat).round() as i32;
            let stalactite = fbm(xf / 7.0, zf / 7.0, self.seed ^ 0x3333, 3);
            let depth = (smooth * (14.0 + stalactite * 18.0)).round() as i32;
            if depth >= 2 {
                return Some(ColumnSample {
                    top_y,
                    bottom_y: top_y - depth,
                    theme: IslandTheme::SpawnSanctuary,
                    edge_factor: smooth,
                });
            }
        }

        // Keep an open scenic ring around the spawn island so neighboring isles frame the horizon.
        if dist < 44.0 {
            return None;
        }

        // Procedural multi-tier floating islands.
        let warp_x = (fbm(xf / 55.0, zf / 55.0, self.seed ^ 0x4444, 2) - 0.5) * 18.0;
        let warp_z = (fbm(xf / 55.0, zf / 55.0, self.seed ^ 0x5555, 2) - 0.5) * 18.0;
        let mask = fbm(
            (xf + warp_x) / 48.0,
            (zf + warp_z) / 48.0,
            self.seed ^ 0x6666,
            4,
        );

        const THRESHOLD: f64 = 0.555;
        if mask <= THRESHOLD {
            return None;
        }

        let edge = ((mask - THRESHOLD) / (1.0 - THRESHOLD)).clamp(0.0, 1.0);
        let smooth = edge.powf(0.75);
        let theme = self.theme_at(wx, wz);

        let tier = fbm(xf / 110.0, zf / 110.0, self.seed ^ 0x7777, 2);
        let base_altitude = match theme {
            IslandTheme::CrystalPeak => 112.0 + tier * 26.0,
            IslandTheme::CherryGrove => 94.0 + tier * 24.0,
            IslandTheme::EmeraldMeadow | IslandTheme::SpawnSanctuary => 84.0 + tier * 24.0,
        };

        let hill = fbm(xf / 18.0, zf / 18.0, self.seed ^ 0x8888, 3);
        let ridge_boost = if theme == IslandTheme::CrystalPeak {
            smooth * hill * 16.0
        } else {
            smooth * hill * 9.0
        };
        let top_y = (base_altitude + ridge_boost).round() as i32;

        let underside = fbm(xf / 8.0, zf / 8.0, self.seed ^ 0x9999, 3);
        let depth = (smooth * (8.0 + underside * 22.0)).round() as i32;
        if depth < 2 {
            return None;
        }

        Some(ColumnSample {
            top_y,
            bottom_y: top_y - depth,
            theme,
            edge_factor: smooth,
        })
    }

    pub fn generate_biomes(&self, chunk: &WorldgenChunkBuffer) {
        let base_x = chunk.get_x() * 16;
        let base_z = chunk.get_z() * 16;
        let center_theme = self.theme_at(base_x + 8, base_z + 8);
        let biome = match center_theme {
            IslandTheme::SpawnSanctuary | IslandTheme::CherryGrove => Biome::CherryGrove,
            IslandTheme::EmeraldMeadow => Biome::Meadow,
            IslandTheme::CrystalPeak => Biome::JaggedPeaks,
        };
        chunk.fill_biome(biome);
    }

    pub fn generate_noise(&self, chunk: &WorldgenChunkBuffer) {
        let base_x = chunk.get_x() * 16;
        let base_z = chunk.get_z() * 16;
        let min_y = chunk.get_min_y();
        let max_y = min_y + chunk.get_height() as i32 - 1;
        let mut batch = Vec::with_capacity(2048);

        for x in 0..16u8 {
            let wx = base_x + i32::from(x);
            for z in 0..16u8 {
                let wz = base_z + i32::from(z);
                let Some(col) = self.sample_column(wx, wz) else {
                    continue;
                };
                let bottom = col.bottom_y.max(min_y);
                let top = col.top_y.min(max_y);
                let span = (top - bottom).max(1);

                for y in bottom..=top {
                    let depth_from_top = top - y;
                    let height_from_bottom = y - bottom;
                    let state = if col.theme == IslandTheme::CrystalPeak {
                        if height_from_bottom <= 2 {
                            self.cobbled_deepslate
                        } else if depth_from_top > span / 2 {
                            self.deepslate
                        } else {
                            self.stone
                        }
                    } else if height_from_bottom <= 1 {
                        self.cobbled_deepslate
                    } else if height_from_bottom <= 4 {
                        self.deepslate
                    } else if depth_from_top > 4 && hash2d(wx + y, wz - y, self.seed) % 9 == 0 {
                        self.mossy_cobble
                    } else {
                        self.stone
                    };
                    batch.push((x, y, z, state));
                }

                // Occasional glowing stalactite crystal tip hanging beneath deep island roots.
                if col.edge_factor > 0.45
                    && bottom - 1 >= min_y
                    && hash2d(wx, wz, self.seed ^ 0xCAFE) % 37 == 0
                {
                    let tip = if col.theme == IslandTheme::CrystalPeak {
                        self.sea_lantern
                    } else {
                        self.glowstone
                    };
                    batch.push((x, bottom - 1, z, tip));
                }
            }
        }

        if !batch.is_empty() {
            chunk.set_blocks_batch(&batch);
        }
    }

    pub fn generate_surface(&self, chunk: &WorldgenChunkBuffer) {
        let base_x = chunk.get_x() * 16;
        let base_z = chunk.get_z() * 16;
        let min_y = chunk.get_min_y();
        let heightmap = chunk.get_heightmap_by_kind(HeightmapKind::OceanFloor);
        let mut batch = Vec::with_capacity(1024);

        for x in 0..16u8 {
            let wx = base_x + i32::from(x);
            for z in 0..16u8 {
                let wz = base_z + i32::from(z);
                let top_y = heightmap[(x as usize) * 16 + (z as usize)];
                if top_y < min_y {
                    continue;
                }

                let theme = self.theme_at(wx, wz);
                let dist_sq = i64::from(wx) * i64::from(wx) + i64::from(wz) * i64::from(wz);

                // Sculpted Spawn Sanctuary circular plaza at (0, 100, 0).
                if theme == IslandTheme::SpawnSanctuary && dist_sq <= 64 {
                    let block = if dist_sq <= 2 {
                        self.sea_lantern
                    } else if dist_sq <= 10 {
                        self.quartz
                    } else if dist_sq <= 49 {
                        if (wx + wz).rem_euclid(2) == 0 {
                            self.stone_bricks
                        } else {
                            self.chiseled_stone_bricks
                        }
                    } else {
                        self.stone_bricks
                    };
                    batch.push((x, top_y, z, block));
                    if top_y - 1 >= min_y {
                        batch.push((x, top_y - 1, z, self.stone_bricks));
                    }
                    continue;
                }

                match theme {
                    IslandTheme::CrystalPeak => {
                        let top = if hash2d(wx, wz, self.seed ^ 0xBEEF) % 4 == 0 {
                            self.amethyst
                        } else {
                            self.calcite
                        };
                        batch.push((x, top_y, z, top));
                        if top_y - 1 >= min_y {
                            batch.push((x, top_y - 1, z, self.calcite));
                        }
                        if top_y - 2 >= min_y {
                            batch.push((x, top_y - 2, z, self.prismarine));
                        }
                    }
                    IslandTheme::CherryGrove | IslandTheme::SpawnSanctuary => {
                        let top = if hash2d(wx, wz, self.seed ^ 0xFACE) % 7 == 0 {
                            self.moss
                        } else {
                            self.grass
                        };
                        batch.push((x, top_y, z, top));
                        for d in 1..=3 {
                            if top_y - d >= min_y {
                                batch.push((x, top_y - d, z, self.dirt));
                            }
                        }
                    }
                    IslandTheme::EmeraldMeadow => {
                        let patch = fbm(
                            f64::from(wx) / 9.0,
                            f64::from(wz) / 9.0,
                            self.seed ^ 0xD00D,
                            2,
                        );
                        let top = if patch > 0.62 { self.moss } else { self.grass };
                        batch.push((x, top_y, z, top));
                        for d in 1..=3 {
                            if top_y - d >= min_y {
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
        let mut blocks = Vec::with_capacity(512);

        // Four decorative lantern pillars framing the Spawn Sanctuary plaza.
        if (-1..=0).contains(&cx) && (-1..=0).contains(&cz) {
            for (px, pz) in [(6, 6), (-6, 6), (6, -6), (-6, -6)] {
                let dx = px - base_x;
                let dz = pz - base_z;
                if (0..16).contains(&dx) && (0..16).contains(&dz) {
                    let y = heightmap[(dx as usize) * 16 + (dz as usize)];
                    if y >= min_y {
                        blocks.push((dx, y + 1, dz, self.chiseled_stone_bricks));
                        blocks.push((dx, y + 2, dz, self.stone_bricks));
                        blocks.push((dx, y + 3, dz, self.stone_bricks));
                        blocks.push((dx, y + 4, dz, self.chiseled_stone_bricks));
                        blocks.push((dx, y + 5, dz, self.lantern));
                    }
                }
            }
        }

        // Scatter lush ground foliage (grass & flowers) on meadow/cherry islands.
        for x in 0..16u8 {
            let wx = base_x + i32::from(x);
            for z in 0..16u8 {
                let wz = base_z + i32::from(z);
                let top_y = heightmap[(x as usize) * 16 + (z as usize)];
                if top_y < min_y {
                    continue;
                }
                let theme = self.theme_at(wx, wz);
                if theme == IslandTheme::CrystalPeak {
                    continue;
                }
                if theme == IslandTheme::SpawnSanctuary
                    && i64::from(wx) * i64::from(wx) + i64::from(wz) * i64::from(wz) <= 81
                {
                    continue;
                }
                let h = hash2d(wx, wz, self.seed ^ 0xF10E);
                if h % 11 == 0 {
                    let plant = match (h >> 8) % 6 {
                        0 => self.poppy,
                        1 => self.dandelion,
                        _ => self.short_grass,
                    };
                    if plant != 0 {
                        blocks.push((i32::from(x), top_y + 1, i32::from(z), plant));
                    }
                }
            }
        }

        // Place 1–2 custom cross-chunk trees or crystal spires per chunk.
        for attempt in 0..2 {
            let h = hash2d(
                cx * 31 + attempt * 17,
                cz * 31 - attempt * 13,
                self.seed ^ 0x77EE,
            );
            let dx = ((h >> 4) & 0xF) as i32;
            let dz = ((h >> 8) & 0xF) as i32;
            let wx = base_x + dx;
            let wz = base_z + dz;
            let top_y = heightmap[(dx as usize) * 16 + (dz as usize)];
            if top_y < min_y {
                continue;
            }
            let theme = self.theme_at(wx, wz);

            // Keep the inner spawn plaza clear for walking.
            if theme == IslandTheme::SpawnSanctuary
                && i64::from(wx) * i64::from(wx) + i64::from(wz) * i64::from(wz) < 121
            {
                continue;
            }

            match theme {
                IslandTheme::CrystalPeak => {
                    let spire_h = 5 + ((h >> 12) % 6) as i32;
                    for (ox, oz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        blocks.push((dx + ox, top_y + 1, dz + oz, self.prismarine));
                        blocks.push((dx + ox, top_y + 2, dz + oz, self.amethyst));
                    }
                    for dy in 1..spire_h {
                        let s = if dy % 2 == 0 {
                            self.amethyst
                        } else {
                            self.prismarine
                        };
                        blocks.push((dx, top_y + dy, dz, s));
                    }
                    blocks.push((dx, top_y + spire_h, dz, self.sea_lantern));
                }
                IslandTheme::CherryGrove | IslandTheme::SpawnSanctuary => {
                    self.push_custom_tree(
                        &mut blocks,
                        dx,
                        top_y,
                        dz,
                        5 + ((h >> 12) % 3) as i32,
                        self.cherry_log,
                        self.cherry_leaves,
                        self.cherry_leaves,
                        h,
                    );
                }
                IslandTheme::EmeraldMeadow => {
                    // Occasional small spring pool + waterfall on meadow islands.
                    if attempt == 1 && (h >> 16) % 7 == 0 {
                        blocks.push((dx, top_y, dz, self.water));
                        blocks.push((dx + 1, top_y, dz, self.water));
                        blocks.push((dx, top_y, dz + 1, self.water));
                        blocks.push((dx + 1, top_y, dz + 1, self.water));
                    } else {
                        self.push_custom_tree(
                            &mut blocks,
                            dx,
                            top_y,
                            dz,
                            5 + ((h >> 12) % 4) as i32,
                            self.oak_log,
                            self.azalea_leaves,
                            self.flowering_azalea_leaves,
                            h,
                        );
                    }
                }
            }
        }

        if !blocks.is_empty() {
            chunk.set_neighbor_blocks_batch(&blocks);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_custom_tree(
        &self,
        blocks: &mut Vec<(i32, i32, i32, u16)>,
        dx: i32,
        ground_y: i32,
        dz: i32,
        trunk_h: i32,
        log: u16,
        leaves_main: u16,
        leaves_accent: u16,
        hash: u64,
    ) {
        let lean_x = if (hash >> 20) & 1 == 0 { 1 } else { -1 };
        let lean_z = if (hash >> 21) & 1 == 0 { 0 } else { 1 };
        let mut tip_x = dx;
        let mut tip_z = dz;

        for dy in 1..=trunk_h {
            if dy >= trunk_h - 1 {
                tip_x = dx + lean_x;
                tip_z = dz + lean_z;
            }
            blocks.push((tip_x, ground_y + dy, tip_z, log));
        }

        // Multi-layered lush rounded canopy crossing chunk boundaries safely.
        let crown_base = ground_y + trunk_h - 1;
        for ly in 0..=3i32 {
            let radius: i32 = match ly {
                0 => 2,
                1 => 3,
                2 => 2,
                _ => 1,
            };
            for ox in -radius..=radius {
                for oz in -radius..=radius {
                    let dist_sq = ox * ox + oz * oz;
                    if dist_sq > radius * radius + 1 {
                        continue;
                    }
                    if ly <= 1 && ox == 0 && oz == 0 {
                        continue;
                    }
                    let leaf = if (ox + oz + ly).rem_euclid(4) == 0 {
                        leaves_accent
                    } else if leaves_main == self.azalea_leaves && (ox * oz).rem_euclid(3) == 0 {
                        self.oak_leaves
                    } else {
                        leaves_main
                    };
                    blocks.push((tip_x + ox, crown_base + ly, tip_z + oz, leaf));
                }
            }
        }
    }
}
