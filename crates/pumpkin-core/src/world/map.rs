use crate::entity::player::Player;
use dashmap::DashMap;
use pumpkin_data::dimension::Dimension;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::world_info::{
    WorldInfoError,
    data_files::{
        MAP_COLORS_LEN, MAX_MAP_SCALE, MapBannerSaveData, MapFrameSaveData, MapSavedData,
        NO_MAP_ID, read_map_data, read_map_index, write_map_data, write_map_index,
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
