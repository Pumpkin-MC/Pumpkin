use super::BlockEntity;
use crate::world::generation_cache::WorldGenerationCache;
use pumpkin_data::Block;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::{RandomGenerator, legacy_rand::LegacyRand};
use pumpkin_world::generation::feature::features::{
    end_gateway::EndGatewayFeature, end_island::EndIslandFeature,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::world::World;

pub struct EndGatewayBlockEntity {
    pub position: BlockPos,
    pub age: Mutex<i64>,
    dirty: AtomicBool,
    comparator_dirty: AtomicBool,
    pub teleport_cooldown: Mutex<i32>,
    pub exact_teleport: Mutex<bool>,
    pub exit_portal: Mutex<Option<BlockPos>>,
}

impl BlockEntity for EndGatewayBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let age = nbt
            .get_long("Age")
            .or_else(|| nbt.get_numeric_double("Age").map(|n| n.floor() as i64))
            .unwrap_or(0);
        let exact_teleport = nbt
            .get_numeric_byte("ExactTeleport")
            .is_some_and(|n| n != 0);
        let exit_portal = nbt
            .get_int_array("exit_portal")
            .and_then(|arr| (arr.len() == 3).then(|| BlockPos::new(arr[0], arr[1], arr[2])))
            .or_else(|| {
                // Older Pumpkin worlds wrote gateway exits as compounds.
                let c = nbt
                    .get_compound("exit_portal")
                    .or_else(|| nbt.get_compound("ExitPortal"))?;
                Some(BlockPos::new(
                    c.get_numeric_int("X").or_else(|| c.get_numeric_int("x"))?,
                    c.get_numeric_int("Y").or_else(|| c.get_numeric_int("y"))?,
                    c.get_numeric_int("Z").or_else(|| c.get_numeric_int("z"))?,
                ))
            })
            .filter(|pos| World::is_valid(*pos));
        Self {
            position,
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
            age: Mutex::new(age),
            teleport_cooldown: Mutex::new(0),
            exact_teleport: Mutex::new(exact_teleport),
            exit_portal: Mutex::new(exit_portal),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Ok(age) = self.age.lock() {
            nbt.put_long("Age", *age);
        }
        if let Ok(exact_teleport) = self.exact_teleport.lock()
            && *exact_teleport
        {
            nbt.put_bool("ExactTeleport", true);
        }
        if let Ok(exit_portal) = self.exit_portal.lock()
            && let Some(exit) = exit_portal.as_ref()
        {
            nbt.put(
                "exit_portal",
                pumpkin_nbt::tag::NbtTag::IntArray(vec![exit.0.x, exit.0.y, exit.0.z]),
            );
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Relaxed);
    }

    fn is_comparator_dirty(&self) -> bool {
        self.comparator_dirty.load(Ordering::Relaxed)
    }

    fn clear_comparator_dirty(&self) {
        self.comparator_dirty.store(false, Ordering::Relaxed);
    }

    fn has_unsaved_changes(&self, saved: &NbtCompound) -> bool {
        self.is_dirty() || saved.get_long("Age") != self.age.lock().ok().map(|age| *age)
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        let age = {
            let mut age = self
                .age
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *age = age.wrapping_add(1);
            *age
        };
        let previous = {
            let mut cooldown = self
                .teleport_cooldown
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let before = *cooldown;
            if before > 0 {
                *cooldown -= 1;
            }
            before
        };
        if previous == 0 && age % Self::ATTENTION_INTERVAL == 0 {
            self.trigger_cooldown(world, self.position);
        }
        if age == Self::SPAWN_TIME || previous == 1 {
            self.set_changed();
        }
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let age = self.age.try_lock().map_or(0, |g| *g);
        let exact = self.exact_teleport.try_lock().is_ok_and(|g| *g);
        let exit = self.exit_portal.try_lock().ok().and_then(|g| *g);
        let mut builder =
            super::bedrock::BedrockBlockActorBuilder::new("EndGateway", self.position)
                .movable(false)
                .put_int(
                    "Age",
                    age.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
                )
                .put_bool("ExactTeleport", exact);
        if let Some(exit) = exit {
            builder = builder.put_list(
                "ExitPortal",
                vec![
                    pumpkin_nbt::tag::NbtTag::Int(exit.0.x),
                    pumpkin_nbt::tag::NbtTag::Int(exit.0.y),
                    pumpkin_nbt::tag::NbtTag::Int(exit.0.z),
                ],
            );
        }
        Some(builder.finish())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl EndGatewayBlockEntity {
    pub const ID: &'static str = "minecraft:end_gateway";
    pub const SPAWN_TIME: i64 = 200;
    pub const COOLDOWN_TIME: i32 = 40;
    pub const ATTENTION_INTERVAL: i64 = 2400;
    pub const EVENT_COOLDOWN: u8 = 1;
    pub const GATEWAY_HEIGHT_ABOVE_SURFACE: i32 = 10;

    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
            age: Mutex::new(0),
            teleport_cooldown: Mutex::new(0),
            exact_teleport: Mutex::new(false),
            exit_portal: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn is_spawning(&self) -> bool {
        self.age.lock().is_ok_and(|age| *age < Self::SPAWN_TIME)
    }

    #[must_use]
    pub fn is_cooling_down(&self) -> bool {
        self.teleport_cooldown.lock().is_ok_and(|cd| *cd > 0)
    }

    #[must_use]
    pub fn get_spawn_percent(&self, a: f32) -> f32 {
        let age = self.age.lock().map_or(0, |g| *g);
        ((age as f32 + a) / Self::SPAWN_TIME as f32).clamp(0.0, 1.0)
    }

    #[must_use]
    pub fn get_cooldown_percent(&self, a: f32) -> f32 {
        let cd = self.teleport_cooldown.lock().map_or(0, |g| *g);
        1.0 - ((cd as f32 - a) / Self::COOLDOWN_TIME as f32).clamp(0.0, 1.0)
    }

    fn set_changed(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.comparator_dirty.store(true, Ordering::Relaxed);
    }

    pub fn trigger_cooldown(&self, world: &World, pos: BlockPos) {
        if let Ok(mut cd) = self.teleport_cooldown.lock() {
            *cd = Self::COOLDOWN_TIME;
        }
        self.set_changed();
        world.add_synced_block_event(pos, &Block::END_GATEWAY, Self::EVENT_COOLDOWN, 0);
    }

    pub fn trigger_event(&self, b0: u8, _b1: u8) -> bool {
        if b0 == Self::EVENT_COOLDOWN {
            if let Ok(mut cd) = self.teleport_cooldown.lock() {
                *cd = Self::COOLDOWN_TIME;
            }
            true
        } else {
            false
        }
    }

    pub fn set_exit_position(&self, exact_position: BlockPos, exact: bool) {
        if let Ok(mut exact_tp) = self.exact_teleport.lock() {
            *exact_tp = exact;
        }
        if let Ok(mut exit) = self.exit_portal.lock() {
            *exit = Some(exact_position);
            self.set_changed();
        }
    }

    const EXIT_SEARCH_RADIUS: i32 = 5;
    const ISLAND_SEARCH_RADIUS: i32 = 16;
    const GATEWAY_DISTANCE: f64 = 1024.0;
    const SEARCH_STEPS: usize = 16;
    const ISLAND_Y: i32 = 75;

    pub(crate) async fn prepare_exit(world: &Arc<World>, entry: BlockPos) -> Option<GatewayExit> {
        let gateway = Arc::downcast::<Self>(world.get_block_entity(&entry)?).ok()?;
        let known = *gateway.exit_portal.lock().ok()?;
        let (center, radius, island) = if let Some(exit) = known {
            (
                exit,
                if *gateway.exact_teleport.lock().ok()? {
                    0
                } else {
                    Self::EXIT_SEARCH_RADIUS
                },
                false,
            )
        } else {
            if world.dimension != pumpkin_data::dimension::Dimension::THE_END {
                return None;
            }
            let dir = Vector3::new(f64::from(entry.0.x), 0.0, f64::from(entry.0.z)).normalize();
            let mut point = dir * Self::GATEWAY_DISTANCE;
            for (empty, step) in [(false, -16.0), (true, 16.0)] {
                for _ in 0..Self::SEARCH_STEPS {
                    let chunk = BlockPos::floored_v(point).chunk_position();
                    if world
                        .level
                        .try_get_or_fetch_chunk(chunk, |data| {
                            Self::highest_section(data, world.dimension.min_y).is_none()
                        })
                        .await?
                        != empty
                    {
                        break;
                    }
                    point += dir * step;
                }
            }
            let chunk = BlockPos::floored_v(point).chunk_position();
            let candidate = world
                .level
                .try_get_or_fetch_chunk(chunk, |data| {
                    Self::highest_section(data, world.dimension.min_y)
                        .and_then(|top| Self::find_valid_spawn_in_chunk(data, top))
                })
                .await?;
            let center = candidate.unwrap_or_else(|| {
                BlockPos::new(
                    (point.x + 0.5).floor() as i32,
                    Self::ISLAND_Y,
                    (point.z + 0.5).floor() as i32,
                )
            });
            (
                center,
                Self::ISLAND_SEARCH_RADIUS + Self::EXIT_SEARCH_RADIUS,
                candidate.is_none(),
            )
        };
        let start = center.add(-radius, 0, -radius).chunk_position();
        let end = center.add(radius, 0, radius).chunk_position();
        for x in start.x..=end.x {
            for z in start.y..=end.y {
                world
                    .level
                    .try_get_or_fetch_chunk(Vector2::new(x, z), |_| ())
                    .await?;
            }
        }
        Some(GatewayExit {
            radius,
            gateway,
            center,
            island,
            known,
        })
    }

    fn highest_section(chunk: &pumpkin_world::chunk::ChunkData, min_y: i32) -> Option<i32> {
        let sections = chunk
            .section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sections
            .iter()
            .rposition(|section| section.non_air_block_count() != 0)
            .map(|index| min_y + (index as i32 + 1) * 16 - 1)
    }

    fn find_tallest_block(
        level: &World,
        around: BlockPos,
        dist: i32,
        allow_bedrock: bool,
    ) -> BlockPos {
        let mut tallest: Option<BlockPos> = None;
        let max_y = level.dimension.min_y + level.dimension.height - 1;
        let min_y = level.dimension.min_y;

        for xd in -dist..=dist {
            for zd in -dist..=dist {
                if xd != 0 || zd != 0 || allow_bedrock {
                    let mut y = max_y;
                    let target_min_y = tallest.map_or(min_y, |t| t.0.y);
                    while y > target_min_y {
                        let check_pos = BlockPos::new(around.0.x + xd, y, around.0.z + zd);
                        let (block, state) = level.get_block_and_state(&check_pos);
                        if !state.is_air()
                            && (allow_bedrock || block != &Block::BEDROCK)
                            && state.is_full_cube()
                        {
                            tallest = Some(check_pos);
                            break;
                        }
                        y -= 1;
                    }
                }
            }
        }
        tallest.unwrap_or(around)
    }

    fn find_valid_spawn_in_chunk(
        chunk: &pumpkin_world::chunk::ChunkData,
        max_y: i32,
    ) -> Option<BlockPos> {
        const MIN_SPAWN_Y: i32 = 30;
        let mut closest = None;
        let mut best_distance = f64::INFINITY;
        for z in 0..16 {
            for y in MIN_SPAWN_Y..=max_y {
                for x in 0..16 {
                    let state = |height| chunk.section.get_block_absolute_y(x, height, z);
                    if state(y) != Some(Block::END_STONE.default_state.id)
                        || [y + 1, y + 2].into_iter().any(|height| {
                            state(height).is_some_and(|id| id.to_state().is_full_cube())
                        })
                    {
                        continue;
                    }
                    let pos = BlockPos::new(chunk.x * 16 + x as i32, y, chunk.z * 16 + z as i32);
                    let distance = pos.dist_to_center_sqr(0.0, 0.0, 0.0);
                    if distance < best_distance {
                        closest = Some(pos);
                        best_distance = distance;
                    }
                }
            }
        }
        closest
    }
}

pub(crate) struct GatewayExit {
    radius: i32,
    gateway: Arc<EndGatewayBlockEntity>,
    center: BlockPos,
    island: bool,
    known: Option<BlockPos>,
}

impl GatewayExit {
    // Revalidate after asynchronous generation, then place features on the world tick.
    pub(crate) fn resolve(self, world: &Arc<World>) -> Option<Vector3<f64>> {
        let (x, z) = (self.center.0.x, self.center.0.z);
        if !world.has_chunks_at(
            x - self.radius,
            z - self.radius,
            x + self.radius,
            z + self.radius,
        ) {
            return None;
        }
        let gateway = self.gateway;
        let entry = gateway.position;
        let live =
            Arc::downcast::<EndGatewayBlockEntity>(world.get_live_block_entity(&entry)?).ok()?;
        if !Arc::ptr_eq(&live, &gateway) || *gateway.exit_portal.lock().ok()? != self.known {
            return None;
        }
        let exact = *gateway.exact_teleport.lock().ok()?;
        let exit = if let Some(exit) = self.known {
            exit
        } else {
            if self.island {
                let mut cache = WorldGenerationCache::new(world.clone(), &self.center);
                let mut random = RandomGenerator::Legacy(LegacyRand::from_seed(
                    self.center.as_long().cast_unsigned(),
                ));
                EndIslandFeature::place(&mut cache, &mut random, self.center);
                cache.apply();
            }
            let top = EndGatewayBlockEntity::find_tallest_block(
                world,
                self.center,
                EndGatewayBlockEntity::ISLAND_SEARCH_RADIUS,
                true,
            );
            let exit = top.add(0, EndGatewayBlockEntity::GATEWAY_HEIGHT_ABOVE_SURFACE, 0);
            let mut cache = WorldGenerationCache::new(world.clone(), &exit);
            EndGatewayFeature::known_exit(entry, false).generate(&mut cache, exit);
            cache.apply();
            gateway.set_exit_position(exit, exact);
            exit
        };
        let pos = if exact {
            exit
        } else {
            EndGatewayBlockEntity::find_tallest_block(
                world,
                exit.add(0, 2, 0),
                EndGatewayBlockEntity::EXIT_SEARCH_RADIUS,
                false,
            )
            .add(0, 1, 0)
        };
        Some(pos.to_f64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_nbt::tag::NbtTag;

    #[test]
    fn gateway_exit_bounds_and_transient_cooldown() {
        let mut tag = NbtCompound::new();
        tag.put("exit_portal", NbtTag::IntArray(vec![30_000_000, 70, 0]));
        let gateway = EndGatewayBlockEntity::from_nbt(&tag, BlockPos::ZERO);
        let mut saved = NbtCompound::new();
        gateway.write_nbt(&mut saved);
        assert!(saved.get("exit_portal").is_none());
        assert!(saved.get("ExactTeleport").is_none());

        gateway.set_exit_position(BlockPos::new(-30_000_000, 70, 0), true);
        gateway.trigger_event(1, 0);
        gateway.write_nbt(&mut saved);
        let restored = EndGatewayBlockEntity::from_nbt(&saved, BlockPos::ZERO);
        assert!(!restored.is_cooling_down());
        let update = restored.update_packet_nbt();
        assert_eq!(
            update
                .as_ref()
                .and_then(|tag| tag.get_bool("ExactTeleport")),
            Some(true)
        );
        assert_eq!(
            update.as_ref().and_then(|tag| tag.get("exit_portal")),
            Some(&NbtTag::IntArray(vec![-30_000_000, 70, 0]))
        );
    }

    #[tokio::test]
    async fn end_gateway_in_empty_chunks_builds_an_island_and_links_back()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::dimension::Dimension;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world_in_dimension(
            &folder,
            Dimension::THE_END.clone(),
        );
        let entry = BlockPos::new(100, 80, 0);
        let load = |x, z| {
            world
                .level
                .loaded_chunks
                .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
        };
        load(6, 0);
        // Empty terrain from 1024 to 1280 along +X, plus the exit search area.
        for x in 64..78 {
            load(x, 0);
        }
        for x in 78..=81 {
            for z in -2..=1 {
                load(x, z);
            }
        }
        world.set_block_state(
            &entry,
            Block::END_GATEWAY.default_state.id,
            BlockFlags::empty(),
        );
        let mut first = None;
        for _ in 0..2 {
            let position = EndGatewayBlockEntity::prepare_exit(&world, entry)
                .await
                .and_then(|exit| exit.resolve(&world))
                .ok_or("missing gateway exit")?;
            assert_eq!(position.y, 76.0);
            assert_eq!(
                world.get_block(&BlockPos::floored_v(position).down()),
                &Block::END_STONE
            );
            assert_eq!(*first.get_or_insert(position), position);
        }
        let gateway = |pos| {
            world
                .get_block_entity(&pos)
                .and_then(|be| Arc::downcast::<EndGatewayBlockEntity>(be).ok())
        };
        let source = gateway(entry).ok_or("missing source")?;
        let exit = source
            .exit_portal
            .lock()
            .ok()
            .and_then(|pos| *pos)
            .ok_or("missing link")?;
        assert_eq!(exit.0.y, 85);
        let target = gateway(exit).ok_or("missing return gateway")?;
        assert_eq!(
            target.exit_portal.lock().ok().and_then(|pos| *pos),
            Some(entry)
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn gateway_attention_flash_expires_after_forty_ticks()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let mut tag = NbtCompound::new();
        tag.put_long("Age", 2399);
        let gateway = EndGatewayBlockEntity::from_nbt(&tag, BlockPos::ZERO);
        gateway.tick(&world);
        assert!(gateway.is_dirty());
        gateway.clear_dirty();
        for _ in 0..39 {
            gateway.tick(&world);
        }
        assert!(gateway.is_cooling_down());
        assert!(!gateway.is_dirty());
        gateway.tick(&world);
        assert!(!gateway.is_cooling_down());
        assert!(gateway.is_dirty());
        Ok(())
    }
}
