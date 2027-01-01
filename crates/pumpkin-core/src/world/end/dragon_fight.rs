//! End Dragon fight manager. Handles the dragon lifecycle, end crystal
//! spawning, boss bar, gateway spawning, respawn sequence, and exit portal.
//!
//! See vanilla `EnderDragonFight` and `DragonRespawnStage`.

use crate::entity::{
    ai::brain::memory::codec::{block_pos_from_tag, block_pos_to_tag},
    player::advancement::trigger::AdvancementTrigger,
};
use crate::world::generation_cache::WorldGenerationCache;
use pumpkin_data::fluid::Fluid;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::{
    math::boundingbox::BoundingBox,
    random::{RandomImpl, legacy_rand::LegacyRand},
};
use pumpkin_world::{
    chunk::ChunkHeightmapType,
    chunk_system::ChunkLoading,
    generation::feature::features::end_spike::EndSpikeFeature,
    level::Level,
    world_info::{WorldInfoError, data_files::read_saved_data},
};
use std::sync::{Arc, Mutex};
use tracing::{debug, info};
use uuid::Uuid;

use pumpkin_data::{Block, dimension::Dimension, entity::EntityType, world::WorldEvent};
use pumpkin_util::{
    math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
    text::TextComponent,
};
use pumpkin_world::world::BlockFlags;

use crate::entity::{
    Entity, EntityBase, boss::ender_dragon::EnderDragonEntity,
    decoration::end_crystal::EndCrystalEntity,
};
use crate::world::{
    World,
    bossbar::{Bossbar, BossbarColor, BossbarDivisions, BossbarFlags},
};

// ── Constants (match vanilla exactly) ────────────────────────────────────────

pub(in crate::world) const SAVE_FILE: &str = "ender_dragon_fight.dat";
pub const MAX_TICKS_BEFORE_DRAGON_RESPAWN: i32 = 1200;
pub const TIME_BETWEEN_CRYSTAL_SCANS: i32 = 100;
pub const TIME_BETWEEN_PLAYER_SCANS: i32 = 20;
pub const ARENA_SIZE_CHUNKS: i32 = 8;
pub const ARENA_TICKET_LEVEL: i32 = 9;
pub const GATEWAY_COUNT: usize = 20;
pub const GATEWAY_DISTANCE: f64 = 96.0;
pub const GATEWAY_Y: i32 = 75;
pub const DRAGON_SPAWN_Y: i32 = 128;
pub const ARENA_RADIUS: f64 = 192.0;
pub const EVENT_DISPLAY_NAME: &str = "entity.minecraft.ender_dragon";

// ── End Spike definition ─────────────────────────────────────────────────────

pub use pumpkin_world::generation::feature::features::end_spike::Spike as EndSpike;

// ── Respawn stage ─────────────────────────────────────────────────────────────

/// Mirrors vanilla `net.minecraft.world.level.dimension.end.DragonRespawnStage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragonRespawnStage {
    Start,
    PreparingToSummonPillars,
    SummoningPillars,
    SummoningDragon,
    End,
}

// ── DragonFight ───────────────────────────────────────────────────────────────

pub struct DragonFight {
    // ── Persistent state (SavedData in vanilla) ───────────────────────────────
    pub needs_state_scanning: bool,
    pub dragon_killed: bool,
    pub previously_killed: bool,
    pub respawn_stage: Option<DragonRespawnStage>,
    pub respawn_time: i32,
    pub dragon_uuid: Option<Uuid>,
    pub exit_portal_location: Option<BlockPos>,
    portal_was_closed: bool,
    pub origin: BlockPos,
    pub gateways: Vec<i32>,
    pub respawn_crystals: Vec<Uuid>,

    // ── Transient counters & testing flags ────────────────────────────────────
    check_saved_arena: bool,
    pub(in crate::world) arena_revision: u64,
    pub(in crate::world) arena_updates: usize,
    pub skip_arena_loaded_check: bool,
    pub alive_crystals: i32,
    ticks_since_dragon_seen: i32,
    ticks_since_crystals_scanned: i32,
    ticks_since_last_player_scan: i32,

    // ── Boss bar ──────────────────────────────────────────────────────────────
    bossbar_uuid: Uuid,
    bar_health: f32,
    bar_title: TextComponent,
    visible: bool,
    spikes: [EndSpike; 10],
    bossbar_players: Vec<Uuid>,
}

// A callback may save the server or destroy another crystal. Track nested changes
// without holding a mutex while plugins run.
#[must_use]
pub(crate) struct ArenaUpdate<'a>(&'a Mutex<DragonFight>);

impl<'a> ArenaUpdate<'a> {
    const fn begin(mutex: &'a Mutex<DragonFight>, fight: &mut DragonFight) -> Self {
        fight.arena_updates += 1;
        fight.arena_revision += 1;
        Self(mutex)
    }
}

impl Drop for ArenaUpdate<'_> {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .arena_updates -= 1;
    }
}

impl Default for DragonFight {
    fn default() -> Self {
        Self::new()
    }
}

impl DragonFight {
    #[must_use]
    pub fn new() -> Self {
        Self::new_with_seed(0, BlockPos::new(0, 0, 0))
    }

    #[must_use]
    pub fn new_with_seed(seed: u64, origin: BlockPos) -> Self {
        let mut gateways: Vec<i32> = (0..(GATEWAY_COUNT as i32)).collect();
        let mut rng = LegacyRand::from_seed(seed);
        for i in (1..gateways.len()).rev() {
            gateways.swap(i, rng.next_bounded_i32(i as i32 + 1) as usize);
        }

        Self {
            needs_state_scanning: true,
            dragon_killed: false,
            previously_killed: false,
            respawn_stage: None,
            respawn_time: 0,
            dragon_uuid: None,
            exit_portal_location: None,
            portal_was_closed: false,
            origin,
            gateways,
            respawn_crystals: Vec::new(),
            check_saved_arena: false,
            arena_revision: 0,
            arena_updates: 0,
            skip_arena_loaded_check: false,
            alive_crystals: 0,
            ticks_since_dragon_seen: 0,
            ticks_since_crystals_scanned: 0,
            // Start above threshold so first tick with players triggers a scan
            ticks_since_last_player_scan: TIME_BETWEEN_PLAYER_SCANS + 1,
            bossbar_uuid: Uuid::new_v4(),
            bar_health: 1.0,
            bar_title: TextComponent::translate(EVENT_DISPLAY_NAME, Vec::<TextComponent>::new()),
            visible: true,
            spikes: EndSpikeFeature::get_spikes_for_seed(seed),
            bossbar_players: Vec::new(),
        }
    }

    pub(in crate::world) fn for_dimension(
        level: &Level,
        dimension: &Dimension,
    ) -> Option<Mutex<Self>> {
        if dimension.minecraft_name != Dimension::THE_END.minecraft_name {
            return None;
        }

        let folder = &level.level_folder.dim_folder;
        match Self::load(folder, level.seed.0) {
            Ok(fight) => Some(Mutex::new(fight)),
            Err(error) => {
                tracing::warn!(
                    "Dragon fight disabled, failed to load {}: {error}",
                    folder.display()
                );
                None
            }
        }
    }

    fn load(folder: &std::path::Path, seed: u64) -> Result<Self, WorldInfoError> {
        let mut fight = Self::new_with_seed(seed, BlockPos::new(0, 0, 0));
        let Some(data) = read_saved_data(folder, SAVE_FILE)? else {
            return Ok(fight);
        };
        let invalid = |field: &str| {
            WorldInfoError::DeserializationError(format!("invalid {field} in {SAVE_FILE}"))
        };
        for key in [
            "needs_state_scanning",
            "dragon_killed",
            "previously_killed",
            "respawn_time",
        ] {
            if data.get(key).is_some() && data.get_numeric_int(key).is_none() {
                return Err(invalid(key));
            }
        }
        fight.needs_state_scanning =
            data.get_numeric_byte("needs_state_scanning").unwrap_or(1) != 0;
        fight.dragon_killed = data.get_numeric_byte("dragon_killed").unwrap_or_default() != 0;
        fight.previously_killed = data
            .get_numeric_byte("previously_killed")
            .unwrap_or_default()
            != 0;
        fight.respawn_stage = match data.get_string("respawn_stage") {
            Some("start") => Some(DragonRespawnStage::Start),
            Some("preparing_to_summon_pillars") => {
                Some(DragonRespawnStage::PreparingToSummonPillars)
            }
            Some("summoning_pillars") => Some(DragonRespawnStage::SummoningPillars),
            Some("summoning_dragon") => Some(DragonRespawnStage::SummoningDragon),
            Some("end") => Some(DragonRespawnStage::End),
            None if data.get("respawn_stage").is_none() => None,
            _ => return Err(invalid("respawn_stage")),
        };
        fight.respawn_time = data
            .get_numeric_int("respawn_time")
            .unwrap_or_default()
            .max(0);
        fight.dragon_uuid = data.get_uuid("dragon_uuid");
        fight.portal_was_closed = data
            .get_numeric_byte("portal_was_closed")
            .unwrap_or_default()
            != 0;
        fight.exit_portal_location = data
            .get("exit_portal_location")
            .and_then(block_pos_from_tag)
            .filter(|p| BlockPos::from_i64(p.as_long()) == *p);
        let gateways: Vec<_> = data.get_int_array("gateways").map_or_else(
            || {
                data.get_list("gateways")
                    .unwrap_or_default()
                    .iter()
                    .take(GATEWAY_COUNT)
                    .filter_map(NbtTag::extract_int)
                    .collect()
            },
            |list| list.iter().take(GATEWAY_COUNT).copied().collect(),
        );
        if !gateways.is_empty() {
            fight.gateways = gateways;
        }
        if data.get("respawn_crystals").is_some() {
            let crystals = data
                .get_list("respawn_crystals")
                .ok_or_else(|| invalid("respawn_crystals"))?;
            fight.respawn_crystals = crystals
                .iter()
                .map(|tag| {
                    tag.extract_uuid()
                        .ok_or_else(|| invalid("respawn_crystals"))
                })
                .collect::<Result<_, _>>()?;
        }
        fight.check_saved_arena = !fight.needs_state_scanning;
        Ok(fight)
    }

    pub(in crate::world) fn save(&self) -> NbtCompound {
        let mut data = NbtCompound::new();
        data.put_bool("needs_state_scanning", self.needs_state_scanning);
        data.put_bool("dragon_killed", self.dragon_killed);
        if !self.dragon_killed && self.portal_was_closed {
            data.put_bool("portal_was_closed", true);
        }
        data.put_bool("previously_killed", self.previously_killed);
        if let Some(stage) = self.respawn_stage {
            data.put_string(
                "respawn_stage",
                match stage {
                    DragonRespawnStage::Start => "start",
                    DragonRespawnStage::PreparingToSummonPillars => "preparing_to_summon_pillars",
                    DragonRespawnStage::SummoningPillars => "summoning_pillars",
                    DragonRespawnStage::SummoningDragon => "summoning_dragon",
                    DragonRespawnStage::End => "end",
                }
                .to_owned(),
            );
        }
        data.put_int("respawn_time", self.respawn_time);
        if let Some(uuid) = self.dragon_uuid {
            data.put_uuid("dragon_uuid", uuid);
        }
        if let Some(pos) = self.exit_portal_location {
            data.put("exit_portal_location", block_pos_to_tag(pos));
        }
        if !self.gateways.is_empty() {
            data.put("gateways", NbtTag::IntArray(self.gateways.clone()));
        }
        if self.is_respawning() && !self.respawn_crystals.is_empty() {
            data.put_list(
                "respawn_crystals",
                self.respawn_crystals
                    .iter()
                    .copied()
                    .map(NbtTag::uuid)
                    .collect(),
            );
        }
        data
    }

    pub const fn skip_arena_loaded_check(&mut self) {
        self.skip_arena_loaded_check = true;
    }

    /// An empty arena only advances the player scan. Leave the scan due if
    /// a player entered range so the regular tick can add the ticket and
    /// publish the boss bar with the player's region held.
    pub(in crate::world) fn tick_if_idle(&mut self, world: &World) -> bool {
        if self.has_players() {
            return false;
        }
        if self.ticks_since_last_player_scan + 1 >= TIME_BETWEEN_PLAYER_SCANS {
            if self.nearby_players(&world.players.load()).next().is_some() {
                return false;
            }
            self.ticks_since_last_player_scan = 0;
        } else {
            self.ticks_since_last_player_scan += 1;
        }
        self.visible = !self.dragon_killed;
        true
    }

    pub fn tick(fight_mutex: &Mutex<Self>, world: &Arc<World>) {
        let mut fight = fight_mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        fight.ticks_since_last_player_scan += 1;
        if fight.ticks_since_last_player_scan >= TIME_BETWEEN_PLAYER_SCANS
            || fight.visible == fight.dragon_killed
        {
            let was_visible = fight.visible;
            let previous = fight.bossbar_players.clone();
            fight.visible = !fight.dragon_killed;
            if fight.ticks_since_last_player_scan >= TIME_BETWEEN_PLAYER_SCANS {
                fight.update_players(world);
                fight.ticks_since_last_player_scan = 0;
            }
            let current = fight.bossbar_players.clone();
            let visible = fight.visible;
            let bar = fight.make_bossbar();
            drop(fight);
            if previous.is_empty() != current.is_empty() {
                let mut loading = world
                    .level
                    .chunk_loading
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let level = ChunkLoading::FULL_CHUNK_LEVEL - ARENA_TICKET_LEVEL as i8;
                let pos = Vector2::new(0, 0);
                if previous.is_empty() {
                    loading.add_ticket(pos, level);
                } else {
                    loading.remove_ticket(pos, level);
                }
                loading.send_change();
            }
            for player in world.players.load().iter() {
                let before = was_visible && previous.contains(&player.gameprofile.id);
                let after = visible && current.contains(&player.gameprofile.id);
                if before && !after {
                    player.remove_bossbar(bar.uuid);
                }
                if !before && after {
                    player.send_bossbar(&bar);
                }
            }
            fight = fight_mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }

        // Nothing to do without nearby players
        if fight.bossbar_players.is_empty() || !fight.is_arena_loaded(world) {
            return;
        }

        if fight.check_saved_arena || fight.needs_state_scanning {
            fight = Self::check_arena(fight_mutex, fight, world);
        }

        if fight.is_respawning() {
            drop(fight);
            Self::tick_respawn(fight_mutex, world);
            fight = fight_mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }

        // 4. Normal fight ticking
        if !fight.dragon_killed {
            fight.ticks_since_dragon_seen += 1;
            if (fight.dragon_uuid.is_none() && fight.ticks_since_dragon_seen == 1)
                || fight.ticks_since_dragon_seen >= MAX_TICKS_BEFORE_DRAGON_RESPAWN
            {
                let origin = fight.origin;
                fight.ticks_since_dragon_seen = 0;
                drop(fight);
                let uuid = Self::find_or_create_dragon(world, origin);
                fight = fight_mutex
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(id) = uuid {
                    fight.dragon_uuid = Some(id);
                } else {
                    fight.ticks_since_dragon_seen = 1;
                }
            }

            fight.ticks_since_crystals_scanned += 1;
            if fight.ticks_since_crystals_scanned >= TIME_BETWEEN_CRYSTAL_SCANS {
                fight.update_crystal_count(world);
                fight.ticks_since_crystals_scanned = 0;
            }
        }
    }

    // ── State scanning ────────────────────────────────────────────────────────

    fn check_arena<'a>(
        fight_mutex: &'a Mutex<Self>,
        mut fight: std::sync::MutexGuard<'a, Self>,
        world: &Arc<World>,
    ) -> std::sync::MutexGuard<'a, Self> {
        if fight.check_saved_arena {
            drop(fight);
            Self::reconcile_saved_arena(fight_mutex, world);
        } else {
            let (portal, stale_dragon) = fight.scan_state(world);
            fight.needs_state_scanning = false;
            let _update = ArenaUpdate::begin(fight_mutex, &mut fight);
            let spikes = fight.spikes;
            let first_arena = portal.is_some() && stale_dragon.is_none();
            drop(fight);
            // Older Pumpkin terrain has bedrock caps but no feature-generated crystals.
            if first_arena {
                // Legacy generation used seed zero for every world.
                for (spike, legacy) in spikes.iter().zip(EndSpikeFeature::get_spikes_for_seed(0)) {
                    if let Some(spike) = [spike, &legacy].into_iter().find(|s| {
                        world.get_block(&BlockPos::new(s.center_x, s.height, s.center_z))
                            == &Block::BEDROCK
                    }) && Self::spike_crystals(world, spike).is_empty()
                    {
                        world.spawn_entity(Self::new_spike_crystal(world, spike));
                    }
                }
            }
            if let Some(pos) = portal {
                super::end_podium::place(world, pos, false);
            }
            if let Some(dragon) = stale_dragon {
                dragon.get_entity().remove();
            }
        }

        fight_mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn scan_state(
        &mut self,
        world: &Arc<World>,
    ) -> (Option<BlockPos>, Option<Arc<dyn EntityBase>>) {
        let mut portal = None;
        info!("Scanning for legacy world dragon fight...");

        let active_portal_exists = Self::has_active_exit_portal(world);
        self.portal_was_closed = !active_portal_exists;

        if active_portal_exists {
            self.find_exit_portal(world);
            info!("Found that the dragon has been killed in this world already.");
            self.previously_killed = true;
        } else {
            info!("Found that the dragon has not yet been killed in this world.");
            self.previously_killed = false;
            if self.find_exit_portal(world).is_none() {
                portal = Some(self.portal_location(world));
            }
        }

        // Reconcile any live dragon entity.
        let existing = {
            let entities = world.entities.load();
            entities
                .iter()
                .find(|e| {
                    !e.get_entity().is_removed()
                        && e.get_entity().entity_type == &EntityType::ENDER_DRAGON
                })
                .map(|e| (e.get_entity().entity_uuid, e.clone()))
        };

        self.dragon_killed = existing.is_none();
        if let Some((uuid, entity)) = existing {
            self.dragon_uuid = Some(uuid);
            if !active_portal_exists {
                self.dragon_uuid = None;
                return (portal, Some(entity));
            }
        }

        if !self.previously_killed && self.dragon_killed {
            self.dragon_killed = false;
        }
        (portal, None)
    }

    /// Checks whether an active exit portal (`EndPortalBlockEntity`) exists within an 8-chunk radius
    /// of the origin, matching vanilla's `hasActiveExitPortal`.
    pub fn has_active_exit_portal(world: &Arc<World>) -> bool {
        for cx in -8i32..=8 {
            for cz in -8i32..=8 {
                let entities = world
                    .block_entities
                    .get(&Vector2::new(cx, cz))
                    .map(|m| m.values().cloned().collect::<Vec<_>>());
                if let Some(list) = entities {
                    for be in list {
                        if be
                            .as_any()
                            .is::<crate::block::entities::end_portal::EndPortalBlockEntity>()
                        {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    // ── Exit portal pattern & discovery ───────────────────────────────────────

    fn matches_exit_portal_pattern(world: &Arc<World>, pos: BlockPos) -> bool {
        let check = |dx: i32, dy: i32, dz: i32| -> bool {
            let p = BlockPos::new(pos.0.x + dx, pos.0.y + dy, pos.0.z + dz);
            world.get_block(&p) == &Block::BEDROCK
        };

        // Central pillar (height 4: dy 0..=3)
        for dy in 0..=3 {
            if !check(0, dy, 0) {
                return false;
            }
        }

        // Rim at dy = 0
        for dx in -1..=1 {
            if !check(dx, 0, -3) || !check(dx, 0, 3) {
                return false;
            }
        }
        if !check(-2, 0, -2) || !check(2, 0, -2) || !check(-2, 0, 2) || !check(2, 0, 2) {
            return false;
        }
        if !check(-3, 0, -1)
            || !check(3, 0, -1)
            || !check(-3, 0, 0)
            || !check(3, 0, 0)
            || !check(-3, 0, 1)
            || !check(3, 0, 1)
        {
            return false;
        }

        // Bowl at dy = -1
        for dx in -1..=1 {
            if !check(dx, -1, -2) || !check(dx, -1, 2) {
                return false;
            }
        }
        for dz in -1..=1 {
            for dx in -2..=2 {
                if !check(dx, -1, dz) {
                    return false;
                }
            }
        }

        true
    }

    pub fn find_exit_portal(&mut self, world: &Arc<World>) -> Option<BlockPos> {
        if let Some(loc) = self.exit_portal_location
            && Self::matches_exit_portal_pattern(world, loc)
        {
            return Some(loc);
        }

        let origin_chunk_x = self.origin.0.x >> 4;
        let origin_chunk_z = self.origin.0.z >> 4;

        for cx in (-8 + origin_chunk_x)..=(8 + origin_chunk_x) {
            for cz in (-8 + origin_chunk_z)..=(8 + origin_chunk_z) {
                let entities = world
                    .block_entities
                    .get(&Vector2::new(cx, cz))
                    .map(|m| m.iter().map(|(p, be)| (*p, be.clone())).collect::<Vec<_>>());
                if let Some(list) = entities {
                    for (pos, be) in list {
                        if be
                            .as_any()
                            .is::<crate::block::entities::end_portal::EndPortalBlockEntity>()
                            || world.get_block(&pos) == &Block::END_PORTAL
                        {
                            for candidate in
                                BlockPos::between_closed(pos.add(-2, 0, -2), pos.add(2, 0, 2))
                            {
                                if Self::matches_exit_portal_pattern(world, candidate) {
                                    self.exit_portal_location.get_or_insert(candidate);
                                    return Some(candidate);
                                }
                            }
                        }
                    }
                }
            }
        }

        let top_y = world.get_heightmap_height(
            ChunkHeightmapType::MotionBlocking,
            self.origin.0.x,
            self.origin.0.z,
        ) + 1;
        for y in (world.dimension.min_y..=top_y).rev() {
            let candidate = BlockPos::new(self.origin.0.x, y, self.origin.0.z);
            if Self::matches_exit_portal_pattern(world, candidate) {
                self.exit_portal_location.get_or_insert(candidate);
                return Some(candidate);
            }
        }

        None
    }

    pub(in crate::world) fn arena_chunks(&self) -> impl Iterator<Item = Vector2<i32>> + use<> {
        let center = self.origin.chunk_position();
        // A discovered podium can straddle the arena boundary. Include crystals whose
        // hitboxes overlap the four placement blocks, even in an adjacent chunk.
        let podium = self.exit_portal_location.into_iter().flat_map(move |pos| {
            let min = pos.add(-5, 0, -5).chunk_position();
            let max = pos.add(5, 0, 5).chunk_position();
            (min.x..=max.x)
                .flat_map(move |x| (min.y..=max.y).map(move |z| Vector2::new(x, z)))
                .filter(move |p| {
                    (p.x - center.x).abs() > ARENA_SIZE_CHUNKS
                        || (p.y - center.y).abs() > ARENA_SIZE_CHUNKS
                })
        });
        (-ARENA_SIZE_CHUNKS..=ARENA_SIZE_CHUNKS)
            .flat_map(move |dx| {
                (-ARENA_SIZE_CHUNKS..=ARENA_SIZE_CHUNKS)
                    .map(move |dz| Vector2::new(center.x + dx, center.y + dz))
            })
            .chain(podium)
    }
    pub(in crate::world) const fn has_players(&self) -> bool {
        !self.bossbar_players.is_empty()
    }

    #[must_use]
    pub fn is_arena_loaded(&self, world: &Arc<World>) -> bool {
        // Pumpkin activates saved entities asynchronously. Scanning earlier can duplicate the dragon or abort a ritual.
        self.skip_arena_loaded_check
            || self.arena_chunks().all(|pos| {
                world.level.is_chunk_loaded(&pos)
                    && world
                        .level
                        .get_entity_chunk_sync(&pos)
                        .is_some_and(|chunk| chunk.live.load(std::sync::atomic::Ordering::Acquire))
            })
    }

    // ── Dragon lifecycle ──────────────────────────────────────────────────────

    fn find_or_create_dragon(world: &Arc<World>, origin: BlockPos) -> Option<Uuid> {
        let uuid = {
            let entities = world.entities.load();
            entities
                .iter()
                .find(|e| {
                    !e.get_entity().is_removed()
                        && e.get_entity().entity_type == &EntityType::ENDER_DRAGON
                })
                .map(|e| e.get_entity().entity_uuid)
        };

        uuid.or_else(|| {
            let dragon = Self::create_new_dragon(world, origin, None);
            let uuid = dragon.get_entity().entity_uuid;
            world.spawn_entity(dragon).then_some(uuid)
        })
    }

    fn create_new_dragon(
        world: &Arc<World>,
        origin: BlockPos,
        summoning_crystal: Option<Uuid>,
    ) -> Arc<dyn EntityBase> {
        let uuid = Uuid::new_v4();
        let position = Vector3::new(
            origin.0.x as f64,
            (origin.0.y + DRAGON_SPAWN_Y) as f64,
            origin.0.z as f64,
        );
        let dragon =
            crate::entity::r#type::from_type(&EntityType::ENDER_DRAGON, position, world, uuid);

        if let Some(dragon_entity) = dragon.cast_any().downcast_ref::<EnderDragonEntity>() {
            dragon_entity.summoning_crystal.store(summoning_crystal);
            dragon_entity.start_fight(origin);
            let yaw = world
                .random
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .next_f32()
                * 360.0;
            dragon.get_entity().set_rotation(yaw, 0.0);
        }

        dragon
    }

    pub fn update_dragon(living: &crate::entity::living::LivingEntity, killed: bool) -> bool {
        let entity = &living.entity;
        let world = entity.world.load();
        let Some(mutex) = &world.dragon_fight else {
            return false;
        };
        let mut fight = mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if fight.dragon_uuid != Some(entity.entity_uuid) || fight.dragon_killed {
            return false;
        }
        fight.ticks_since_dragon_seen = 0;
        let first = !fight.previously_killed;
        let fraction = if killed {
            0.0
        } else {
            living.health.load() / living.get_max_health()
        };
        let changed = fight.bar_health != fraction;
        let name = entity.custom_name.load();
        let title = name
            .as_ref()
            .as_ref()
            .filter(|name| **name != fight.bar_title);
        if !changed && title.is_none() && !killed {
            return first;
        }
        fight.bar_health = fraction;
        if let Some(name) = title {
            fight.bar_title = name.clone();
        }
        let visible = fight.visible;
        let id = fight.bossbar_uuid;
        let players = fight.bossbar_players.clone();
        let origin = fight.origin;
        let death = killed.then(|| {
            let update = ArenaUpdate::begin(mutex, &mut fight);
            fight.visible = false;
            fight.previously_killed = true;
            fight.dragon_killed = true;
            let portal = fight.portal_location(&world);
            (portal, fight.gateways.pop(), update)
        });
        drop(fight);
        if visible {
            for player in world
                .players
                .load()
                .iter()
                .filter(|p| players.contains(&p.gameprofile.id))
            {
                if changed {
                    player.update_bossbar_health(&id, fraction);
                }
                if let Some(title) = title {
                    player.update_bossbar_title(&id, title.clone());
                }
                if killed {
                    player.remove_bossbar(id);
                }
            }
        }
        if let Some((portal, gateway, _update)) = death {
            super::end_podium::place(&world, portal, true);
            if let Some(index) = gateway {
                Self::spawn_new_gateway(&world, index);
            }
            if first {
                let y = world.get_heightmap_height(
                    ChunkHeightmapType::MotionBlocking,
                    origin.0.x,
                    origin.0.z,
                ) + 1;
                world.set_block_state(
                    &BlockPos::new(origin.0.x, y, origin.0.z),
                    Block::DRAGON_EGG.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            }
        }
        first
    }

    fn spike_crystals(world: &Arc<World>, spike: &EndSpike) -> Vec<Arc<dyn EntityBase>> {
        let (x, y, z, xx, yy, zz) = spike.top_bounding_box();
        world
            .get_entities_of_type_at_box(
                &BoundingBox::new(Vector3::new(x, y, z), Vector3::new(xx, yy, zz)),
                |ty| ty == &EntityType::END_CRYSTAL,
            )
            .into_iter()
            .filter(|e| !e.get_entity().is_removed())
            .collect()
    }
    pub fn update_crystal_count(&mut self, world: &Arc<World>) {
        self.ticks_since_crystals_scanned = 0;
        self.alive_crystals = self
            .spikes
            .iter()
            .map(|spike| Self::spike_crystals(world, spike).len() as i32)
            .sum();
    }

    pub(crate) fn removing_crystal(world: &World, id: Uuid) -> Option<ArenaUpdate<'_>> {
        let mutex = world.dragon_fight.as_ref()?;
        let mut fight = mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (fight.is_respawning() && fight.respawn_crystals.contains(&id))
            .then(|| ArenaUpdate::begin(mutex, &mut fight))
    }

    pub fn on_crystal_destroyed(
        mutex: &Mutex<Self>,
        world: &Arc<World>,
        crystal_uuid: Uuid,
    ) -> Option<Uuid> {
        let mut fight = mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if fight.respawn_stage.is_some() && fight.respawn_crystals.contains(&crystal_uuid) {
            Self::abort_respawn_sequence(fight, world);
            None
        } else {
            fight.update_crystal_count(world);
            fight.dragon_uuid
        }
    }

    fn abort_respawn_sequence(mut fight: std::sync::MutexGuard<'_, Self>, world: &Arc<World>) {
        debug!("Aborting dragon respawn sequence.");
        fight.respawn_stage = None;
        fight.respawn_time = 0;
        let spikes = fight.spikes;
        let crystals = std::mem::take(&mut fight.respawn_crystals);
        let pos = fight.portal_location(world);
        drop(fight);
        for id in crystals {
            if let Some(entity) = world.get_entity_by_uuid(id)
                && let Some(crystal) = entity.cast_any().downcast_ref::<EndCrystalEntity>()
            {
                crystal.set_beam_target(None);
            }
        }
        Self::clear_spike_beams(world, &spikes);
        super::end_podium::place(world, pos, true);
    }

    pub fn try_respawn(mutex: &Mutex<Self>, world: &Arc<World>) {
        let lock = || {
            mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let mut fight = lock();
        if fight.arena_updates != 0 || !fight.dragon_killed || fight.respawn_stage.is_some() {
            return;
        }
        if fight.exit_portal_location.is_none() && fight.find_exit_portal(world).is_none() {
            let pos = fight.portal_location(world);
            drop(fight);
            super::end_podium::place(world, pos, true);
            fight = lock();
            if !fight.dragon_killed || fight.respawn_stage.is_some() {
                return;
            }
        }
        let portal = fight.portal_location(world);
        let center = portal.up();
        let mut crystals = Vec::new();
        for (dx, dz) in [(0, -3), (3, 0), (0, 3), (-3, 0)] {
            let target = center.add(dx, 0, dz);
            let before = crystals.len();
            crystals.extend(
                world
                    .get_entities_of_type_at_box(&BoundingBox::from_block(&target), |ty| {
                        ty == &EntityType::END_CRYSTAL
                    })
                    .iter()
                    .filter(|entity| !entity.get_entity().is_removed())
                    .map(|entity| entity.get_entity().entity_uuid),
            );
            if crystals.len() == before {
                return;
            }
        }
        fight.respawn_stage = Some(DragonRespawnStage::Start);
        fight.respawn_time = 0;
        fight.respawn_crystals = crystals;
        let _update = ArenaUpdate::begin(mutex, &mut fight);
        drop(fight);
        let mut previous = None;
        loop {
            let Some(loc) = lock().find_exit_portal(world) else {
                break;
            };
            if previous == Some(loc) {
                break;
            }
            previous = Some(loc);
            for pos in BlockPos::between_closed(loc.add(-3, -1, -3), loc.add(3, 3, 3)) {
                let block = world.get_block(&pos);
                if block == &Block::BEDROCK || block == &Block::END_PORTAL {
                    world.set_block_state(
                        &pos,
                        Block::END_STONE.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            }
        }
        // Block callbacks can abort the ritual while the old podium is being cleared.
        let active = !lock().is_respawning();
        super::end_podium::place(world, portal, active);
        if !active && !lock().is_respawning() {
            super::end_podium::place(world, portal, true);
        }
    }

    const fn set_respawn_stage(&mut self, stage: DragonRespawnStage) {
        if self.respawn_stage.is_some() {
            self.respawn_time = 0;
            self.respawn_stage = Some(stage);
        }
    }

    fn finish_respawn(fight_mutex: &Mutex<Self>, world: &Arc<World>, crystals: &[Uuid]) -> bool {
        let lock = || {
            fight_mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let origin = lock().origin;
        let dragon = Self::create_new_dragon(world, origin, crystals.first().copied());
        let uuid = dragon.get_entity().entity_uuid;
        let current = |fight: &Self| {
            fight.respawn_stage == Some(DragonRespawnStage::SummoningDragon)
                && fight.respawn_crystals == crystals
        };
        // A spawn handler can destroy a crystal before the dragon is registered.
        if !world.spawn_entity_with(dragon, || {
            let mut fight = lock();
            if !current(&fight) {
                return false;
            }
            fight.dragon_uuid = Some(uuid);
            fight.dragon_killed = false;
            fight.portal_was_closed = true;
            fight.respawn_stage = None;
            fight.respawn_time = 0;
            true
        }) {
            let fight = lock();
            if current(&fight) {
                Self::abort_respawn_sequence(fight, world);
            }
            return false;
        }
        let players = lock().bossbar_players.clone();
        for player in world
            .players
            .load()
            .iter()
            .filter(|p| players.contains(&p.gameprofile.id))
        {
            player.trigger_advancement(AdvancementTrigger::SummonedEntity {
                entity_type: format!("minecraft:{}", EntityType::ENDER_DRAGON.resource_name),
            });
        }
        true
    }

    fn tick_respawn(mutex: &Mutex<Self>, world: &Arc<World>) {
        let mut fight = mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(stage) = fight.respawn_stage else {
            return;
        };
        if fight.arena_updates != 0 || world.dimension_data_save_lock.try_lock().is_err() {
            return;
        }
        let time = fight.respawn_time;
        fight.respawn_time = time.saturating_add(1);
        let crystals = fight.respawn_crystals.clone();
        let _update = ArenaUpdate::begin(mutex, &mut fight);
        drop(fight);
        Self::tick_respawn_stage(mutex, world, stage, time, &crystals);
    }

    fn matches_summon(&self, dragon: &EnderDragonEntity) -> bool {
        dragon
            .summoning_crystal
            .load()
            .is_some_and(|id| self.respawn_crystals.contains(&id))
    }

    pub(crate) fn can_tick_death(mutex: &Mutex<Self>, dragon: &EnderDragonEntity) -> bool {
        let fight = mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The ritual checkpoint can predate registration of this dragon's UUID.
        if fight.check_saved_arena && fight.is_respawning() && fight.matches_summon(dragon) {
            return false;
        }
        let entity = dragon.get_entity();
        if fight.dragon_uuid != Some(entity.entity_uuid) {
            return true;
        }
        if fight.dragon_killed {
            // The checkpoint may have committed before the last entity removal.
            drop(fight);
            entity.remove();
            return false;
        }
        !fight.check_saved_arena
    }

    // Region writes precede the fight file. Recover completed effects without replaying them.
    fn reconcile_saved_arena(mutex: &Mutex<Self>, world: &Arc<World>) {
        let mut fight = mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        fight.check_saved_arena = false;
        if fight.exit_portal_location.is_none() {
            fight.find_exit_portal(world);
        }
        let active = fight.exit_portal_location.map_or_else(
            || Self::has_active_exit_portal(world),
            |pos| super::end_podium::is_active(world, pos),
        );
        let reopened = active && fight.portal_was_closed;
        fight.portal_was_closed = !active;
        let entities = world.entities.load();
        let mut arena_dragons = entities.iter().filter(|entity| {
            let base = entity.get_entity();
            base.entity_type == &EntityType::ENDER_DRAGON
                && !base.is_removed()
                && fight.arena_chunks().any(|pos| pos == base.chunk_pos.load())
        });
        let mut dragons = arena_dragons.clone().filter(|entity| {
            entity
                .get_living_entity()
                .is_some_and(crate::entity::living::LivingEntity::is_alive)
        });
        if fight.is_respawning() {
            let mut matches = arena_dragons.filter(|entity| {
                entity
                    .cast_any()
                    .downcast_ref::<EnderDragonEntity>()
                    .is_some_and(|dragon| fight.matches_summon(dragon))
            });
            if let (Some(dragon), None) = (matches.next(), matches.next()) {
                Self::recover_completed_summon(
                    mutex,
                    fight,
                    world,
                    dragon.get_entity().entity_uuid,
                );
            } else if active || !fight.has_saved_crystals(world) {
                let _update = ArenaUpdate::begin(mutex, &mut fight);
                Self::abort_respawn_sequence(fight, world);
            }
        } else if !fight.dragon_killed && active {
            let gateway_placed = fight.gateways.last().is_some_and(|&index| {
                world.get_block(&Self::gateway_position(index)) == &Block::END_GATEWAY
            });
            // A terrain flush can precede removal of the dying dragon from entity storage.
            // Only the UUID from the old checkpoint can be discarded as stale.
            let stale = arena_dragons
                .find(|dragon| Some(dragon.get_entity().entity_uuid) == fight.dragon_uuid);
            let mut successor = None;
            for dragon in dragons {
                let uuid = dragon.get_entity().entity_uuid;
                if Some(uuid) != fight.dragon_uuid
                    && dragon
                        .cast_any()
                        .downcast_ref::<EnderDragonEntity>()
                        .is_some_and(|boss| boss.summoning_crystal.load().is_some())
                {
                    if successor.is_some() {
                        return;
                    }
                    successor = Some(uuid);
                }
            }
            // Legacy scans can adopt a live dragon alongside an already open portal.
            if !gateway_placed && !reopened && (stale.is_some() || successor.is_some()) {
                return;
            }
            if gateway_placed {
                fight.gateways.pop();
            }
            fight.previously_killed = true;
            fight.dragon_killed = successor.is_none();
            fight.dragon_uuid = successor;
            if let Some(dragon) = stale {
                let _update = ArenaUpdate::begin(mutex, &mut fight);
                drop(fight);
                dragon.get_entity().remove();
            }
        } else if fight.dragon_killed && !active {
            match (dragons.next(), dragons.next()) {
                (Some(dragon), None) => {
                    fight.dragon_uuid = Some(dragon.get_entity().entity_uuid);
                    fight.dragon_killed = false;
                }
                (None, None) if fight.exit_portal_location.is_some() => {
                    drop(fight);
                    Self::recover_closed_podium(mutex, world);
                }
                _ => {}
            }
        }
    }

    // The closed podium reached disk before the ritual checkpoint.
    fn recover_closed_podium(mutex: &Mutex<Self>, world: &Arc<World>) {
        Self::try_respawn(mutex, world);
        let mut fight = mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !fight.is_respawning() && fight.dragon_killed {
            let _update = ArenaUpdate::begin(mutex, &mut fight);
            Self::abort_respawn_sequence(fight, world);
        }
    }

    fn has_saved_crystals(&self, world: &World) -> bool {
        !self.respawn_crystals.is_empty()
            && self.respawn_crystals.iter().all(|id| {
                world.get_entity_by_uuid(*id).is_some_and(|entity| {
                    !entity.get_entity().is_removed()
                        && entity.get_entity().entity_type == &EntityType::END_CRYSTAL
                })
            })
    }

    fn recover_completed_summon(
        mutex: &Mutex<Self>,
        mut fight: std::sync::MutexGuard<'_, Self>,
        world: &Arc<World>,
        uuid: Uuid,
    ) {
        fight.dragon_uuid = Some(uuid);
        fight.dragon_killed = false;
        fight.respawn_stage = None;
        fight.respawn_time = 0;
        let crystals = std::mem::take(&mut fight.respawn_crystals);
        let spikes = fight.spikes;
        let _update = ArenaUpdate::begin(mutex, &mut fight);
        drop(fight);
        Self::clear_spike_beams(world, &spikes);
        for id in crystals {
            if let Some(entity) = world.get_entity_by_uuid(id)
                && entity.get_entity().entity_type == &EntityType::END_CRYSTAL
            {
                entity.get_entity().remove();
            }
        }
    }

    fn tick_respawn_stage(
        fight_mutex: &Mutex<Self>,
        world: &Arc<World>,
        stage: DragonRespawnStage,
        time: i32,
        crystals: &[Uuid],
    ) {
        let lock = || {
            fight_mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let origin_target = BlockPos::new(0, DRAGON_SPAWN_Y, 0);
        let entities: Vec<_> = crystals
            .iter()
            .filter_map(|uuid| world.get_entity_by_uuid(*uuid))
            .collect();
        let live_crystals: Vec<_> = entities
            .iter()
            .filter_map(|e| e.cast_any().downcast_ref::<EndCrystalEntity>())
            .collect();

        if live_crystals.is_empty() {
            Self::abort_respawn_sequence(lock(), world);
            return;
        }

        match stage {
            DragonRespawnStage::Start => {
                for crystal in &live_crystals {
                    crystal.set_beam_target(Some(origin_target));
                }
                lock().set_respawn_stage(DragonRespawnStage::PreparingToSummonPillars);
            }
            DragonRespawnStage::PreparingToSummonPillars => {
                if time < 100 {
                    if time == 0 || time == 50 || time == 51 || time == 52 || time >= 95 {
                        world.sync_world_event(
                            WorldEvent::AnimationDragonSummonRoar,
                            origin_target,
                            0,
                        );
                    }
                } else {
                    lock().set_respawn_stage(DragonRespawnStage::SummoningPillars);
                }
            }
            DragonRespawnStage::SummoningPillars => {
                let flag = time % 40 == 0;
                let flag1 = time % 40 == 39;
                if flag || flag1 {
                    let spikes = lock().spikes;
                    let j = (time / 40) as usize;
                    if j < spikes.len() {
                        let spike = &spikes[j];
                        if flag {
                            let spike_target =
                                BlockPos::new(spike.center_x, spike.height + 1, spike.center_z);
                            for crystal in &live_crystals {
                                crystal.set_beam_target(Some(spike_target));
                            }
                        } else if !Self::regenerate_spike(
                            fight_mutex,
                            world,
                            spike,
                            origin_target,
                            crystals,
                        ) {
                            for crystal in &live_crystals {
                                crystal.set_beam_target(None);
                            }
                        }
                    } else if flag {
                        lock().set_respawn_stage(DragonRespawnStage::SummoningDragon);
                    }
                }
            }
            DragonRespawnStage::SummoningDragon => {
                if time >= 100 {
                    if !Self::finish_respawn(fight_mutex, world, crystals) {
                        for crystal in &live_crystals {
                            crystal.set_beam_target(None);
                        }
                        return;
                    }
                    let spikes = lock().spikes;
                    Self::clear_spike_beams(world, &spikes);
                    for crystal in &live_crystals {
                        crystal.set_beam_target(None);
                        world.explode_from(
                            *crystal,
                            crystal.get_entity().pos.load(),
                            6.0,
                            crate::world::ExplosionInteraction::None,
                        );
                        crystal.get_entity().remove();
                    }
                } else if time == 0 {
                    for crystal in &live_crystals {
                        crystal.set_beam_target(Some(origin_target));
                    }
                } else if !(5..80).contains(&time) {
                    world.sync_world_event(WorldEvent::AnimationDragonSummonRoar, origin_target, 0);
                }
            }
            DragonRespawnStage::End => {}
        }
    }

    fn new_spike_crystal(world: &Arc<World>, spike: &EndSpike) -> Arc<EndCrystalEntity> {
        let crystal_entity = Entity::new(
            world.clone(),
            Vector3::new(
                spike.center_x as f64 + 0.5,
                (spike.height + 1) as f64,
                spike.center_z as f64 + 0.5,
            ),
            &EntityType::END_CRYSTAL,
        );
        let yaw = world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_f32()
            * 360.0;
        crystal_entity.set_rotation(yaw, 0.0);
        Arc::new(EndCrystalEntity::new(crystal_entity))
    }

    fn regenerate_spike(
        fight_mutex: &Mutex<Self>,
        world: &Arc<World>,
        spike: &EndSpike,
        origin_target: BlockPos,
        crystals: &[Uuid],
    ) -> bool {
        let lock = || {
            fight_mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let current = |fight: &Self| {
            fight.respawn_stage == Some(DragonRespawnStage::SummoningPillars)
                && fight.respawn_crystals == crystals
        };
        // A saved pillar can be one step ahead of the ritual timer.
        if Self::spike_crystals(world, spike).iter().any(|existing| {
            existing.get_entity().block_pos.load()
                == BlockPos::new(spike.center_x, spike.height + 1, spike.center_z)
                && existing
                    .get_entity()
                    .invulnerable
                    .load(std::sync::atomic::Ordering::Relaxed)
                && existing
                    .cast_any()
                    .downcast_ref::<EndCrystalEntity>()
                    .is_some_and(|c| {
                        c.beam_target() == Some(origin_target)
                            && c.summoning_crystal
                                .load()
                                .is_some_and(|id| crystals.first() == Some(&id))
                    })
        }) {
            return current(&lock());
        }
        let crystal = Self::new_spike_crystal(world, spike);
        crystal.summoning_crystal.store(crystals.first().copied());
        crystal.get_entity().set_invulnerable(true);
        crystal.set_beam_target(Some(origin_target));
        if world.spawn_entity_with(crystal, || {
            if !current(&lock()) {
                return false;
            }
            Self::rebuild_spike(world, spike, || current(&lock()));
            current(&lock())
        }) {
            return true;
        }
        let fight = lock();
        if current(&fight) {
            Self::abort_respawn_sequence(fight, world);
        }
        false
    }

    fn rebuild_spike(world: &Arc<World>, spike: &EndSpike, current: impl Fn() -> bool) {
        let top = BlockPos::new(spike.center_x, spike.height, spike.center_z);
        for pos in BlockPos::between_closed(top.add(-10, -10, -10), top.add(10, 10, 10)) {
            let state = world.get_block_state_id(&pos);
            let replacement = Fluid::fluid_state_of(state).1.block_state_id;
            if state != replacement {
                if !current() {
                    return;
                }
                world.set_block_state(&pos, replacement, BlockFlags::NOTIFY_ALL);
            }
        }
        if !current() {
            return;
        }
        world.explode(
            Vector3::new(
                spike.center_x as f64 + 0.5,
                spike.height as f64,
                spike.center_z as f64 + 0.5,
            ),
            5.0,
            crate::world::ExplosionInteraction::Block,
        );

        let mut cache = WorldGenerationCache::new(world.clone(), &top);
        EndSpikeFeature::gen_spike(spike, &mut cache);
        cache.apply_while(current);
    }

    fn clear_spike_beams(world: &Arc<World>, spikes: &[EndSpike]) {
        for spike in spikes {
            for entity in Self::spike_crystals(world, spike) {
                if let Some(crystal) = entity.cast_any().downcast_ref::<EndCrystalEntity>() {
                    crystal.summoning_crystal.store(None);
                    crystal.get_entity().set_invulnerable(false);
                    crystal.set_beam_target(None);
                }
            }
        }
    }
    // ── Gateway spawning ──────────────────────────────────────────────────────

    pub fn remove_all_gateways(&mut self) {
        self.gateways.clear();
    }

    fn gateway_position(gateway: i32) -> BlockPos {
        let angle = 2.0 * (-std::f64::consts::PI + (std::f64::consts::PI / 20.0) * gateway as f64);
        let x = (GATEWAY_DISTANCE * angle.cos()).floor() as i32;
        let z = (GATEWAY_DISTANCE * angle.sin()).floor() as i32;
        BlockPos::new(x, GATEWAY_Y, z)
    }

    fn spawn_new_gateway(world: &Arc<World>, gateway: i32) {
        let pos = Self::gateway_position(gateway);
        info!("Spawning new end gateway at pos {:?}", pos);
        Self::spawn_new_gateway_at(world, pos);
    }

    pub fn spawn_new_gateway_at(world: &Arc<World>, pos: BlockPos) {
        world.sync_world_event(WorldEvent::AnimationEndGatewaySpawn, pos, 0);

        for dx in -1i32..=1 {
            for dy in -2i32..=2 {
                for dz in -1i32..=1 {
                    let same_x = dx == 0;
                    let same_y = dy == 0;
                    let same_z = dz == 0;
                    let end = dy.abs() == 2;
                    let target = BlockPos::new(pos.0.x + dx, pos.0.y + dy, pos.0.z + dz);

                    if same_x && same_y && same_z {
                        world.set_block_state(
                            &target,
                            Block::END_GATEWAY.default_state.id,
                            BlockFlags::NOTIFY_LISTENERS,
                        );
                    } else if same_y {
                        world.set_block_state(
                            &target,
                            Block::AIR.default_state.id,
                            BlockFlags::NOTIFY_LISTENERS,
                        );
                    } else if (end && same_x && same_z) || ((same_x || same_z) && !end) {
                        world.set_block_state(
                            &target,
                            Block::BEDROCK.default_state.id,
                            BlockFlags::NOTIFY_LISTENERS,
                        );
                    } else {
                        world.set_block_state(
                            &target,
                            Block::AIR.default_state.id,
                            BlockFlags::NOTIFY_LISTENERS,
                        );
                    }
                }
            }
        }
    }

    fn portal_location(&mut self, world: &Arc<World>) -> BlockPos {
        *self.exit_portal_location.get_or_insert_with(|| {
            let mut y = world.get_heightmap_height(
                ChunkHeightmapType::MotionBlockingNoLeaves,
                self.origin.0.x,
                self.origin.0.z,
            );
            while y > 63
                && world.get_block(&BlockPos::new(self.origin.0.x, y, self.origin.0.z))
                    == &Block::BEDROCK
            {
                y -= 1;
            }
            BlockPos::new(
                self.origin.0.x,
                y.max(world.dimension.min_y + 1),
                self.origin.0.z,
            )
        })
    }

    // ── Boss-bar management ───────────────────────────────────────────────────

    fn make_bossbar(&self) -> Bossbar {
        Bossbar {
            uuid: self.bossbar_uuid,
            title: self.bar_title.clone(),
            health: self.bar_health,
            color: BossbarColor::Pink,
            division: BossbarDivisions::NoDivision,
            flags: BossbarFlags::DRAGON_BAR | BossbarFlags::CREATE_FOG,
        }
    }

    fn update_players(&mut self, world: &Arc<World>) {
        self.bossbar_players = self.nearby_players(&world.players.load()).collect();
    }

    fn nearby_players<'a>(
        &self,
        players: &'a [Arc<crate::entity::player::Player>],
    ) -> impl Iterator<Item = Uuid> + 'a + use<'a> {
        let target_y = self.origin.0.y as f64 + DRAGON_SPAWN_Y as f64;
        let origin_x = self.origin.0.x as f64;
        let origin_z = self.origin.0.z as f64;

        players
            .iter()
            .filter(move |p| {
                let pos = p.living_entity.entity.pos.load();
                let dx = pos.x - origin_x;
                let dy = pos.y - target_y;
                let dz = pos.z - origin_z;
                p.living_entity.is_alive()
                    && dx * dx + dy * dy + dz * dz <= ARENA_RADIUS * ARENA_RADIUS
            })
            .map(|p| p.gameprofile.id)
    }

    // ── Public queries ────────────────────────────────────────────────────────

    #[must_use]
    pub const fn alive_crystals(&self) -> i32 {
        self.alive_crystals
    }

    #[must_use]
    pub const fn has_previously_killed_dragon(&self) -> bool {
        self.previously_killed
    }

    #[must_use]
    pub const fn is_respawning(&self) -> bool {
        self.respawn_stage.is_some()
    }

    #[must_use]
    pub const fn dragon_uuid(&self) -> Option<Uuid> {
        self.dragon_uuid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_world::world_info::data_files::write_saved_data;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dragon_fight_veto_restores_portal_without_consuming_crystals()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            entity::ai::test_support,
            plugin::{
                BoxFuture, EventRwHandler, Payload,
                api::events::{
                    Cancellable, EventPriority, block::block_break::BlockBreakEvent,
                    entity::entity_spawn::EntitySpawnEvent,
                },
            },
            server::Server,
        };
        use pumpkin_data::dimension::Dimension;
        use pumpkin_world::chunk::ChunkData;

        struct Cancel;
        impl<E: Payload + Cancellable> EventRwHandler<E> for Cancel {
            fn handle<'a>(&'a self, _: &'a Arc<Server>, event: &'a mut E) -> BoxFuture<'a, ()> {
                Box::pin(async move { event.set_cancelled(true) })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let portal = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(portal.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(&portal, Block::STONE.default_state.id, BlockFlags::empty());
        let crystal = Arc::new(EndCrystalEntity::new(Entity::new(
            world.clone(),
            portal.add(3, 1, 0).to_f64(),
            &EntityType::END_CRYSTAL,
        )));
        assert!(world.spawn_entity(crystal.clone()));
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                Arc::new(Cancel),
                EventPriority::Normal,
                None,
            );
        server
            .plugin_manager
            .register_blocking::<BlockBreakEvent, _>(Arc::new(Cancel), EventPriority::Normal, None);
        let ids = [crystal.get_entity().entity_uuid];
        let stage = DragonRespawnStage::SummoningDragon;
        let fight = Mutex::new(DragonFight {
            dragon_killed: true,
            exit_portal_location: Some(portal),
            respawn_stage: Some(stage),
            respawn_crystals: ids.to_vec(),
            ..DragonFight::new()
        });
        DragonFight::tick_respawn_stage(&fight, &world, stage, 0, &ids);
        assert!(crystal.beam_target().is_some());
        DragonFight::tick_respawn_stage(&fight, &world, stage, 100, &ids);
        assert!(crystal.beam_target().is_none());
        let fight = fight
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(fight.dragon_killed && !fight.is_respawning());
        assert!(!crystal.get_entity().is_removed());
        assert_eq!(world.get_block(&portal.east()), &Block::END_PORTAL);
        assert_eq!(world.get_block(&portal), &Block::STONE);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn dragon_fight_replays_only_its_own_pillar() -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::world_in_dimension;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_END);
        let mut fight = DragonFight::new();
        let spike = fight.spikes[0];
        let cap = BlockPos::new(spike.center_x, spike.height, spike.center_z);
        let pos = cap.chunk_position();
        world
            .level
            .loaded_chunks
            .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        let ids = [Uuid::new_v4()];
        fight.respawn_stage = Some(DragonRespawnStage::SummoningPillars);
        fight.respawn_crystals = ids.to_vec();
        let mutex = Mutex::new(fight);
        let target = BlockPos::new(0, DRAGON_SPAWN_Y, 0);
        let unrelated = DragonFight::new_spike_crystal(&world, &spike);
        unrelated.get_entity().set_invulnerable(true);
        unrelated.set_beam_target(Some(target));
        assert!(world.spawn_entity(unrelated));
        let rebuild = || DragonFight::regenerate_spike(&mutex, &world, &spike, target, &ids);
        assert!(rebuild());
        assert_eq!(world.get_block(&cap), &Block::BEDROCK);
        let crystals = DragonFight::spike_crystals(&world, &spike);
        for crystal in &crystals {
            let mut nbt = NbtCompound::new();
            crystal.write_nbt(&mut nbt);
            crystal.get_entity().remove();
            let restored =
                crate::entity::r#type::load_entity_from_nbt(&nbt, Vector3::default(), &world)
                    .ok_or("missing saved crystal")?;
            assert!(world.add_entity_silent(restored));
        }
        assert!(rebuild());
        assert_eq!(
            DragonFight::spike_crystals(&world, &spike).len(),
            crystals.len()
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn dragon_fight_first_beam_and_abort() -> Result<(), Box<dyn std::error::Error>> {
        use crate::test_support::TestWorld;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_world::chunk::ChunkData;
        let world = TestWorld::in_dimension(Dimension::THE_END.clone());
        let portal = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(portal.chunk_position(), ChunkData::empty_sync(0, 0));
        let mutex = world.dragon_fight.as_ref().ok_or("no fight")?;
        let fight = || {
            mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        fight().dragon_killed = true;
        fight().exit_portal_location = Some(portal);
        super::super::end_podium::place(&world, portal, true);
        let mut crystals = Vec::new();
        for (x, z) in [(8, 5), (8, 11), (5, 8), (11, 8)] {
            let entity = Entity::new(
                world.clone(),
                Vector3::new(f64::from(x) + 0.5, 65., f64::from(z) + 0.5),
                &EntityType::END_CRYSTAL,
            );
            let crystal = Arc::new(EndCrystalEntity::new(entity));
            assert!(world.spawn_entity(crystal.clone()));
            crystals.push(crystal);
            DragonFight::try_respawn(mutex, &world);
        }
        let ids = fight().respawn_crystals.clone();
        assert_eq!(ids.len(), 4);
        assert_eq!(world.get_block(&portal.east()), &Block::AIR);
        DragonFight::tick_respawn_stage(mutex, &world, DragonRespawnStage::Start, 0, &ids);
        assert!(
            crystals
                .iter()
                .all(|c| c.beam_target() == Some(BlockPos::new(0, 128, 0)))
        );
        crystals[0].kill(crystals[0].as_ref());
        assert!(!fight().is_respawning());
        assert_eq!(world.get_block(&portal.east()), &Block::END_PORTAL);
        Ok(())
    }

    #[tokio::test]
    async fn dragon_fight_recovers_interrupted_podium_saves()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::world_in_dimension;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_END);
        let portal = BlockPos::new(0, 64, 0);
        for x in -1..=0 {
            for z in -1..=0 {
                world
                    .level
                    .loaded_chunks
                    .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
            }
        }
        let mutex = world.dragon_fight.as_ref().ok_or("missing fight")?;
        let fight = || {
            mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        fight().dragon_killed = true;
        // Legacy checkpoints can lack the coordinates even after the podium closes.
        super::super::end_podium::place(&world, portal, false);
        for (x, z) in [(0, -3), (0, 3), (-3, 0), (3, 0)] {
            let entity = Entity::new(
                world.clone(),
                Vector3::new(f64::from(x) + 0.5, 65., f64::from(z) + 0.5),
                &EntityType::END_CRYSTAL,
            );
            assert!(world.spawn_entity(Arc::new(EndCrystalEntity::new(entity))));
        }
        DragonFight::reconcile_saved_arena(mutex, &world);
        assert!(fight().is_respawning());
        // A protected east tile must not hide an otherwise active portal.
        world.set_block_state(
            &portal.west(),
            Block::END_PORTAL.default_state.id,
            BlockFlags::empty(),
        );
        DragonFight::reconcile_saved_arena(mutex, &world);
        assert!(!fight().is_respawning());

        DragonFight::try_respawn(mutex, &world);
        let id = fight().respawn_crystals[0];
        world
            .get_entity_by_uuid(id)
            .ok_or("missing crystal")?
            .get_entity()
            .remove();
        DragonFight::reconcile_saved_arena(mutex, &world);
        assert!(!fight().is_respawning());
        assert_eq!(world.get_block(&portal.east()), &Block::END_PORTAL);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn dragon_fight_requires_a_reopened_portal_to_retire_a_dragon_without_a_gateway()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::world_in_dimension;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_END);
        let portal = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(portal.chunk_position(), ChunkData::empty_sync(0, 0));
        let dragon = DragonFight::create_new_dragon(&world, BlockPos::new(0, 0, 0), None);
        let uuid = dragon.get_entity().entity_uuid;
        assert!(world.spawn_entity(dragon.clone()));
        let mutex = world.dragon_fight.as_ref().ok_or("missing fight")?;
        let fight = || {
            mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        fight().needs_state_scanning = false;
        fight().dragon_uuid = Some(uuid);
        fight().exit_portal_location = Some(portal);
        world.set_block_state(
            &portal.west(),
            Block::END_PORTAL.default_state.id,
            BlockFlags::empty(),
        );
        DragonFight::reconcile_saved_arena(mutex, &world);
        assert!(!dragon.get_entity().is_removed());
        world.set_block_state(
            &portal.west(),
            Block::AIR.default_state.id,
            BlockFlags::empty(),
        );
        DragonFight::reconcile_saved_arena(mutex, &world);
        write_saved_data(folder.path(), SAVE_FILE, fight().save())?;
        *fight() = DragonFight::load(folder.path(), 42)?;
        // A saved dragon may already be partway through its XP animation.
        let mut saved = NbtCompound::new();
        saved.put_int("DragonDeathTime", 199);
        let mob = dragon.get_mob().ok_or("missing dragon mob")?;
        mob.mob_read_nbt(&saved);
        dragon
            .get_living_entity()
            .ok_or("not living")?
            .set_health(0.0);
        mob.base_tick();
        assert!(!dragon.get_entity().is_removed());
        world.set_block_state(
            &portal.west(),
            Block::END_PORTAL.default_state.id,
            BlockFlags::empty(),
        );
        DragonFight::reconcile_saved_arena(mutex, &world);
        assert!(dragon.get_entity().is_removed());
        assert!(fight().dragon_killed);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn dragon_fight_recovers_dying_summon_before_last_death_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::world_in_dimension;
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_END);
        let crystal = Uuid::new_v4();
        let mut checkpoint = NbtCompound::new();
        checkpoint.put_bool("needs_state_scanning", false);
        checkpoint.put_bool("dragon_killed", true);
        checkpoint.put_bool("previously_killed", true);
        checkpoint.put_string("respawn_stage", "summoning_dragon".into());
        checkpoint.put_list("respawn_crystals", vec![NbtTag::uuid(crystal)]);
        write_saved_data(folder.path(), SAVE_FILE, checkpoint)?;
        let mutex = world.dragon_fight.as_ref().ok_or("missing fight")?;
        let fight = || {
            mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        *fight() = DragonFight::load(folder.path(), 42)?;

        let dragon = DragonFight::create_new_dragon(&world, BlockPos::new(0, 0, 0), None);
        let mob = dragon.get_mob().ok_or("missing dragon mob")?;
        let mut saved = NbtCompound::new();
        saved.put_uuid("PumpkinSummoningCrystal", crystal);
        saved.put_int("DragonDeathTime", 199);
        mob.mob_read_nbt(&saved);
        assert!(world.spawn_entity(dragon.clone()));
        dragon
            .get_living_entity()
            .ok_or("not living")?
            .set_health(0.0);
        mob.base_tick();
        assert!(!dragon.get_entity().is_removed());
        DragonFight::reconcile_saved_arena(mutex, &world);
        assert_eq!(fight().dragon_uuid, Some(dragon.get_entity().entity_uuid));
        assert!(!fight().is_respawning());
        assert!(!fight().dragon_killed);
        mob.base_tick();
        assert!(fight().dragon_killed);
        assert!(dragon.get_entity().is_removed());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dragon_fight_busy_unload_keeps_world_open() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world =
            server.create_world("arena".into(), pumpkin_data::dimension::Dimension::THE_END);
        let mutex = world.dragon_fight.as_ref().ok_or("missing fight")?;
        let update = ArenaUpdate::begin(
            mutex,
            &mut mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        assert!(server.unload_world("arena").await.is_err());
        assert!(!world.level.cancel_token.is_cancelled());
        drop(update);
        let age = world.get_world_age();
        world.tick(&server).await?;
        assert_eq!(world.get_world_age(), age + 1);
        server.unload_world("arena").await?;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn dragon_fight_keeps_failed_save_intact() -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::server;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_world::{level::Level, world_info::data_files::minecraft_data_dir};

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let end = Level::dimension_folder(&folder.path().join("arena"), &Dimension::THE_END);
        let mut data = NbtCompound::new();
        data.put_string("respawn_stage", "unknown".into());
        write_saved_data(&end, SAVE_FILE, data)?;
        let path = minecraft_data_dir(&end).join(SAVE_FILE);
        let original = std::fs::read(&path)?;
        let world = server.try_create_world_with_seed("arena".into(), Dimension::THE_END, None)?;
        assert!(world.dragon_fight.is_none());
        assert!(world.save_dimension_data(false).await.is_err());
        server.unload_world("arena").await?;
        assert!(world.level.cancel_token.is_cancelled());
        assert_eq!(std::fs::read(&path)?, original);

        std::fs::write(&path, b"corrupt")?;
        assert!(DragonFight::load(&end, 42).is_err());
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn dragon_fight_resumes_mid_pillar_with_recorded_crystals()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let mut data = NbtCompound::new();
        let id = Uuid::new_v4();
        data.put_bool("dragon_killed", true);
        data.put_bool("previously_killed", true);
        data.put_bool("needs_state_scanning", false);
        data.put_string("respawn_stage", "summoning_pillars".into());
        data.put_int("respawn_time", 79);
        data.put("exit_portal_location", NbtTag::IntArray(vec![0, 63, 0]));
        data.put_list("respawn_crystals", vec![NbtTag::uuid(id)]);
        data.put("gateways", NbtTag::IntArray(vec![2, 6]));
        write_saved_data(folder.path(), SAVE_FILE, data)?;
        let mut fight = DragonFight::load(folder.path(), 42)?;
        assert_eq!(
            fight.respawn_stage,
            Some(DragonRespawnStage::SummoningPillars)
        );
        assert_eq!(fight.gateways.pop(), Some(6));
        write_saved_data(folder.path(), SAVE_FILE, fight.save())?;
        let loaded = DragonFight::load(folder.path(), 42)?;
        assert!(loaded.dragon_killed && loaded.previously_killed && !loaded.needs_state_scanning);
        assert_eq!(loaded.respawn_time, 79);
        assert_eq!(
            loaded.respawn_stage,
            Some(DragonRespawnStage::SummoningPillars)
        );
        assert_eq!(loaded.respawn_crystals, [id]);
        assert_eq!(loaded.exit_portal_location, Some(BlockPos::new(0, 63, 0)));
        assert_eq!(loaded.gateways, [2]);
        Ok(())
    }
}
