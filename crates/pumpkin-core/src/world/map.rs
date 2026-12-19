use crate::entity::player::Player;
use crate::world::World;
use dashmap::DashMap;
use pumpkin_data::{
    dimension::Dimension,
    map_color::MapColor,
    structures::{StructureKeys, StructurePlacementType, StructureSet},
    tag::{self, RegistryKey, WorldgenBiome},
};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::{
    generation::generator::structure_finder::{
        StructureSearch, find_nearest_structure, find_nearest_structure_start,
        structure_set_containing,
    },
    world_info::{
        WorldInfoError,
        data_files::{
            MAP_COLORS_LEN, MAX_MAP_SCALE, MapBannerSaveData, MapFrameSaveData, MapSavedData,
            NO_MAP_ID, read_map_data, read_map_index, write_map_data, write_map_index,
        },
    },
};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
};
use tracing::warn;

const MAP_BRIGHTNESS_LOW: u8 = 0;
const MAP_BRIGHTNESS_NORMAL: u8 = 1;
const MAP_BRIGHTNESS_HIGH: u8 = 2;
const MAP_BRIGHTNESS_LOWEST: u8 = 3;

/// How often, in ticks, the player icon picks a new random rotation in the Nether.
const NETHER_SPIN_INTERVAL_TICKS: i64 = 10;
/// Vanilla's arbitrary constants for the hash that picks the Nether icon rotation.
const NETHER_SPIN_HASH_MULTIPLIER: i32 = 34_187_121;
const NETHER_SPIN_HASH_INCREMENT: i32 = 121;

pub struct MapManager {
    world_path: PathBuf,
    pub maps: DashMap<i32, Option<Arc<Mutex<MapData>>>>,
    last_map_id: AtomicI32,
    index_dirty: AtomicBool,
}

impl MapManager {
    #[must_use]
    pub fn new(world_path: PathBuf, legacy_next_map_id: i32) -> Self {
        let (last_map_id, index_dirty) = match read_map_index(&world_path) {
            Ok(Some(id)) => (id, false),
            Ok(None) if legacy_next_map_id > 0 => (legacy_next_map_id - 1, true),
            Ok(None) => (NO_MAP_ID, false),
            Err(err) => {
                warn!("Failed to load maps/last_id.dat, starting from empty map index: {err}");
                (NO_MAP_ID, false)
            }
        };
        Self {
            world_path,
            maps: DashMap::new(),
            last_map_id: AtomicI32::new(last_map_id),
            index_dirty: AtomicBool::new(index_dirty),
        }
    }

    pub fn next_map_id(&self) -> i32 {
        let id = self.last_map_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.index_dirty.store(true, Ordering::Release);
        id
    }

    #[must_use]
    pub fn get_map(&self, id: i32) -> Option<Arc<Mutex<MapData>>> {
        if let Some(cached) = self.maps.get(&id) {
            return cached.value().clone();
        }
        let loaded = match read_map_data(&self.world_path, id) {
            Ok(Some(saved)) => {
                let Some(map_data) = MapData::from_saved_data(saved) else {
                    self.maps.insert(id, None);
                    return None;
                };
                Some(Arc::new(Mutex::new(map_data)))
            }
            Ok(None) => None,
            Err(err) => {
                warn!("Failed to load map {id}: {err}");
                None
            }
        };
        self.maps.insert(id, loaded.clone());
        loaded
    }

    #[must_use]
    pub fn create_map(
        &self,
        id: i32,
        dimension: Dimension,
        x: i32,
        z: i32,
        scale: i8,
    ) -> Arc<Mutex<MapData>> {
        let map = Arc::new(Mutex::new(MapData::new(dimension, x, z, scale)));
        self.maps.insert(id, Some(map.clone()));
        map
    }

    #[must_use]
    pub fn create_fresh_map(
        &self,
        id: i32,
        dimension: Dimension,
        x: f64,
        z: f64,
        scale: i8,
    ) -> Arc<Mutex<MapData>> {
        let map = Arc::new(Mutex::new(MapData::create_fresh(dimension, x, z, scale)));
        self.maps.insert(id, Some(map.clone()));
        map
    }

    pub fn save_all(&self) -> Result<(), WorldInfoError> {
        let mut first_err: Option<WorldInfoError> = None;

        if self.index_dirty.swap(false, Ordering::AcqRel) {
            let last_id = self.last_map_id.load(Ordering::Acquire);
            if let Err(err) = write_map_index(&self.world_path, last_id) {
                self.index_dirty.store(true, Ordering::Release);
                first_err = Some(err);
            }
        }

        let entries: Vec<(i32, Arc<Mutex<MapData>>)> = self
            .maps
            .iter()
            .filter_map(|entry| {
                entry
                    .value()
                    .as_ref()
                    .map(|map| (*entry.key(), map.clone()))
            })
            .collect();

        for (id, map_arc) in entries {
            let snapshot = {
                let mut map = map_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !map.save_dirty {
                    continue;
                }
                map.save_dirty = false;
                map.to_saved_data()
            };

            if let Err(err) = write_map_data(&self.world_path, id, &snapshot) {
                let mut map = map_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                map.save_dirty = true;
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }

        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(())
    }
}

pub struct MapData {
    pub scale: i8,
    pub locked: bool,
    pub tracking_position: bool,
    pub unlimited_tracking: bool,
    pub dimension: Dimension,
    pub center_x: i32,
    pub center_z: i32,
    pub colors: Box<[u8; MAP_COLORS_LEN]>,
    pub decorations: Vec<MapDecoration>,
    pub banners: Vec<MapBannerSaveData>,
    pub frames: Vec<MapFrameSaveData>,
    pub dirty: bool,
    pub save_dirty: bool,
    pub fully_updated: bool,
    pub synced_players: HashSet<i32>,
}

impl MapData {
    #[must_use]
    pub fn new(dimension: Dimension, x: i32, z: i32, scale: i8) -> Self {
        Self {
            scale: scale.clamp(0, MAX_MAP_SCALE),
            locked: false,
            tracking_position: true,
            unlimited_tracking: false,
            dimension,
            center_x: x,
            center_z: z,
            colors: Box::new([0; MAP_COLORS_LEN]),
            decorations: Vec::new(),
            banners: Vec::new(),
            frames: Vec::new(),
            dirty: true,
            save_dirty: true,
            fully_updated: false,
            synced_players: HashSet::new(),
        }
    }

    #[must_use]
    pub fn create_fresh(dimension: Dimension, x: f64, z: f64, scale: i8) -> Self {
        let scale = scale.clamp(0, MAX_MAP_SCALE);
        let size = 128 * (1 << scale);
        let grid_x = ((x + 64.0) / f64::from(size)).floor() as i32;
        let grid_z = ((z + 64.0) / f64::from(size)).floor() as i32;
        let center_x = grid_x * size + size / 2 - 64;
        let center_z = grid_z * size + size / 2 - 64;
        Self::new(dimension, center_x, center_z, scale)
    }

    pub fn add_target_decoration(&mut self, target: BlockPos, icon_type: i32) {
        let scale = 1 << self.scale;
        let dx = (target.0.x - self.center_x) as f32 / scale as f32;
        let dz = (target.0.z - self.center_z) as f32 / scale as f32;
        let icon_x = (dx * 2.0 + 0.5).floor().clamp(-128.0, 127.0) as i8;
        let icon_z = (dz * 2.0 + 0.5).floor().clamp(-128.0, 127.0) as i8;
        self.decorations.push(MapDecoration {
            icon_type,
            x: icon_x,
            z: icon_z,
            direction: 8,
            display_name: None,
        });
        self.dirty = true;
    }

    /// Ports vanilla `MapItem.renderBiomePreviewMap`.
    pub fn render_biome_preview(&mut self, world: &World) {
        if world.dimension != self.dimension {
            return;
        }
        let scale = 1 << self.scale;
        let start_x = self.center_x / scale - 64;
        let start_z = self.center_z / scale - 64;
        let sea_level = world.sea_level;
        let world_gen = world.level.world_gen();

        let mut biome_ids = vec![0u8; MAP_COLORS_LEN];
        world_gen.sample_biome_ids_grid(start_x, start_z, scale, sea_level, 128, &mut biome_ids);
        let watery: Vec<bool> = biome_ids
            .iter()
            .map(|&id| {
                WorldgenBiome::MINECRAFT_WATER_ON_MAP_OUTLINES
                    .1
                    .contains(&u16::from(id))
            })
            .collect();

        for x in 1..127 {
            for z in 1..127 {
                let mut water_neighbors = 0u8;
                for dx in -1i32..=1 {
                    for dz in -1i32..=1 {
                        if dx == 0 && dz == 0 {
                            continue;
                        }
                        let nx = (x as i32 + dx) as usize;
                        let nz = (z as i32 + dz) as usize;
                        if watery[nz * 128 + nx] {
                            water_neighbors += 1;
                        }
                    }
                }

                let mut brightness = MAP_BRIGHTNESS_LOWEST;
                let mut color = MapColor::NONE_0;
                if watery[z * 128 + x] {
                    color = MapColor::COLOR_ORANGE;
                    if water_neighbors > 7 && z % 2 == 0 {
                        let stripe = ((x as i32 + ((z as f32).sin() * 7.0) as i32) / 8) % 5;
                        brightness = match stripe {
                            0 | 4 => MAP_BRIGHTNESS_LOW,
                            1 | 3 => MAP_BRIGHTNESS_NORMAL,
                            2 => MAP_BRIGHTNESS_HIGH,
                            _ => brightness,
                        };
                    } else if water_neighbors > 7 {
                        color = MapColor::NONE_0;
                    } else if water_neighbors > 5 {
                        brightness = MAP_BRIGHTNESS_NORMAL;
                    } else if water_neighbors > 1 {
                        brightness = MAP_BRIGHTNESS_LOW;
                    }
                } else if water_neighbors > 0 {
                    color = MapColor::COLOR_BROWN;
                    brightness = if water_neighbors > 3 {
                        MAP_BRIGHTNESS_NORMAL
                    } else {
                        MAP_BRIGHTNESS_LOWEST
                    };
                }

                if color != MapColor::NONE_0 {
                    self.set_color(x, z, color.id * 4 + brightness);
                }
            }
        }

        self.fully_updated = true;
    }

    #[must_use]
    pub fn from_saved_data(saved: MapSavedData) -> Option<Self> {
        let dimension = Dimension::from_name(&saved.dimension)?.clone();
        Some(Self {
            scale: saved.scale.clamp(0, MAX_MAP_SCALE),
            locked: saved.locked,
            tracking_position: saved.tracking_position,
            unlimited_tracking: saved.unlimited_tracking,
            dimension,
            center_x: saved.center_x,
            center_z: saved.center_z,
            colors: saved.colors,
            decorations: Vec::new(),
            banners: saved.banners,
            frames: saved.frames,
            dirty: true,
            save_dirty: false,
            fully_updated: true,
            synced_players: HashSet::new(),
        })
    }

    #[must_use]
    pub fn to_saved_data(&self) -> MapSavedData {
        MapSavedData {
            dimension: self.dimension.minecraft_name.to_string(),
            center_x: self.center_x,
            center_z: self.center_z,
            scale: self.scale.clamp(0, MAX_MAP_SCALE),
            colors: self.colors.clone(),
            tracking_position: self.tracking_position,
            unlimited_tracking: self.unlimited_tracking,
            locked: self.locked,
            banners: self.banners.clone(),
            frames: self.frames.clone(),
        }
    }

    pub fn set_color(&mut self, x: usize, z: usize, color: u8) {
        if x < 128 && z < 128 {
            let idx = z * 128 + x;
            if self.colors[idx] != color {
                self.colors[idx] = color;
                self.dirty = true;
                self.save_dirty = true;
                self.synced_players.clear();
            }
        }
    }

    /// Mirrors vanilla `MapItemSavedData.calculateRotation`.
    #[must_use]
    pub fn calculate_rotation(&self, game_time: i64, y_rot: f64) -> i8 {
        if self.dimension == Dimension::THE_NETHER {
            let s = (game_time / NETHER_SPIN_INTERVAL_TICKS) as i32;
            return ((s
                .wrapping_mul(s)
                .wrapping_mul(NETHER_SPIN_HASH_MULTIPLIER)
                .wrapping_add(s.wrapping_mul(NETHER_SPIN_HASH_INCREMENT))
                >> 15)
                & 15) as i8;
        }
        let adjusted_y_rot = if y_rot < 0.0 {
            y_rot - 8.0
        } else {
            y_rot + 8.0
        };
        // Java's (byte) cast narrows through int, wrapping instead of saturating.
        (adjusted_y_rot * 16.0 / 360.0) as i32 as i8
    }

    pub fn update(&mut self, player: &Player) {
        let world = player.world();
        if world.dimension != self.dimension {
            return;
        }
        let scale = 1 << self.scale;
        let center_x = self.center_x;
        let center_z = self.center_z;

        let player_pos = player.position();
        let player_x = player_pos.x as i32;
        let player_z = player_pos.z as i32;

        let start_img_x = ((player_x - center_x) / scale + 64).clamp(0, 127) as usize;
        let start_img_z = ((player_z - center_z) / scale + 64).clamp(0, 127) as usize;

        let radius = 16;
        let (range_x, range_z) = if self.fully_updated {
            (
                (start_img_x.saturating_sub(radius))..(start_img_x + radius).min(128),
                (start_img_z.saturating_sub(radius))..(start_img_z + radius).min(128),
            )
        } else {
            self.fully_updated = true;
            (0..128, 0..128)
        };

        for img_x in range_x {
            let mut prev_y = -1;
            for img_z in range_z.clone() {
                let world_x = (img_x as i32 - 64) * scale + center_x;
                let world_z = (img_z as i32 - 64) * scale + center_z;

                if !world
                    .level
                    .is_chunk_loaded(&Vector2::new(world_x >> 4, world_z >> 4))
                {
                    prev_y = -1;
                    continue;
                }

                let top_y = world.get_top_block(Vector2::new(world_x, world_z));
                let block = world.get_block(&BlockPos::new(world_x, top_y, world_z));

                let color_base = block.map_color;

                let mut brightness = 2; // Normal
                if prev_y != -1 {
                    if top_y > prev_y {
                        brightness = 3; // High
                    } else if top_y < prev_y {
                        brightness = 1; // Low
                    }
                }
                prev_y = top_y;

                let color = color_base * 4 + brightness;
                self.set_color(img_x, img_z, color);
            }
        }
    }
}

#[derive(Clone)]
pub struct MapDecoration {
    pub icon_type: i32,
    pub x: i8,
    pub z: i8,
    pub direction: i8,
    pub display_name: Option<String>,
}

/// Finds the nearest structure matching a `#tag` or single structure ID for an exploration map.
#[must_use]
pub fn find_nearest_structure_for_destination(
    world: &World,
    origin: BlockPos,
    destination: &str,
    search_radius: i32,
) -> Option<BlockPos> {
    let structure_keys: Vec<StructureKeys> = if let Some(raw_tag) = destination.strip_prefix('#') {
        let tag_key = if raw_tag.contains(':') {
            raw_tag.to_string()
        } else {
            format!("minecraft:{raw_tag}")
        };
        tag::get_tag_values(RegistryKey::WorldgenStructure, &tag_key)?
            .iter()
            .filter_map(|name| StructureKeys::from_name(name))
            .collect()
    } else {
        let key_name = destination
            .strip_prefix("minecraft:")
            .unwrap_or(destination);
        vec![StructureKeys::from_name(key_name)?]
    };

    if structure_keys.is_empty() {
        return None;
    }

    let world_gen = world.level.world_gen();
    let mut scans: Vec<(usize, Vec<StructureKeys>)> = Vec::new();
    for key in structure_keys {
        let Some(set_index) = structure_set_containing(key) else {
            continue;
        };
        if !world_gen.can_locate_structure(set_index, key) {
            continue;
        }
        if let Some((_, keys)) = scans.iter_mut().find(|(idx, _)| *idx == set_index) {
            keys.push(key);
        } else {
            scans.push((set_index, vec![key]));
        }
    }

    let mut best: Option<(BlockPos, i64)> = None;
    for (set_index, keys) in scans {
        let set = &StructureSet::ALL[set_index];
        let found = match &set.placement.placement_type {
            StructurePlacementType::ConcentricRings(_) => {
                match find_nearest_structure(origin, &[&set.placement], search_radius, &world_gen) {
                    StructureSearch::Found(pos) => Some(pos),
                    StructureSearch::Pending | StructureSearch::NotFound => None,
                }
            }
            StructurePlacementType::RandomSpread(_) => {
                find_nearest_structure_start(origin, set, &keys, search_radius, &world_gen)
                    .map(|(pos, _)| pos)
            }
        };

        if let Some(pos) = found {
            let dx = i64::from(pos.0.x - origin.0.x);
            let dz = i64::from(pos.0.z - origin.0.z);
            let dist_sq = dx * dx + dz * dz;
            if best.is_none_or(|(_, best_dist)| dist_sq < best_dist) {
                best = Some((pos, dist_sq));
            }
        }
    }

    best.map(|(pos, _)| pos)
}

/// Creates a new exploration map pointing at `target` with biome outline preview and target icon.
#[must_use]
pub fn create_exploration_map(
    world: &World,
    target: BlockPos,
    zoom: i8,
    decoration_id: i32,
) -> Option<i32> {
    let server = world.server.upgrade()?;
    let map_id = server.next_map_id();
    let map = server.map_manager.create_fresh_map(
        map_id,
        world.dimension.clone(),
        f64::from(target.0.x),
        f64::from(target.0.z),
        zoom,
    );
    let mut data = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    data.unlimited_tracking = true;
    data.render_biome_preview(world);
    data.add_target_decoration(target, decoration_id);
    drop(data);
    Some(map_id)
}

/// Resolves `minecraft:map_post_processing` (`MapItem.onCraftedPostProcess`) on a crafted map stack.
pub fn resolve_map_post_processing(
    stack: &mut pumpkin_data::item_stack::ItemStack,
    server: &crate::server::Server,
) -> bool {
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_data::data_component_impl::{MapIdImpl, MapPostProcessing, MapPostProcessingImpl};

    let Some(post) = stack
        .get_data_component::<MapPostProcessingImpl>()
        .and_then(|p| p.processing)
    else {
        return false;
    };
    let Some(orig_id) = stack.get_data_component::<MapIdImpl>().map(|m| m.id) else {
        return false;
    };
    let Some(orig_arc) = server.map_manager.get_map(orig_id) else {
        return false;
    };
    let Ok(orig) = orig_arc.try_lock() else {
        return false;
    };
    let new_id = server.next_map_id();
    match post {
        MapPostProcessing::Scale => {
            let new_scale = (orig.scale + 1).min(MAX_MAP_SCALE);
            let new_arc = server.map_manager.create_fresh_map(
                new_id,
                orig.dimension.clone(),
                f64::from(orig.center_x),
                f64::from(orig.center_z),
                new_scale,
            );
            if let Ok(mut new_map) = new_arc.try_lock() {
                new_map.tracking_position = orig.tracking_position;
                new_map.unlimited_tracking = orig.unlimited_tracking;
            }
        }
        MapPostProcessing::Lock => {
            let new_arc = server.map_manager.create_map(
                new_id,
                orig.dimension.clone(),
                orig.center_x,
                orig.center_z,
                orig.scale,
            );
            if let Ok(mut new_map) = new_arc.try_lock() {
                new_map.locked = true;
                new_map.tracking_position = orig.tracking_position;
                new_map.unlimited_tracking = orig.unlimited_tracking;
                *new_map.colors = *orig.colors;
                new_map.decorations.clone_from(&orig.decorations);
                new_map.banners.clone_from(&orig.banners);
                new_map.frames.clone_from(&orig.frames);
                new_map.dirty = true;
                new_map.save_dirty = true;
                new_map.fully_updated = true;
            }
        }
    }
    stack
        .patch
        .retain(|(id, _)| *id != DataComponent::MapPostProcessing);
    stack.set_data_component(MapIdImpl { id: new_id });
    true
}
