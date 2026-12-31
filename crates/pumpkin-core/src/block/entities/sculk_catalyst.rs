use super::{BlockEntity, BlockEntityChanges};
use crate::block::{is_open_shulker_box_face, is_open_shulker_box_side, push_entities_up};
use crate::plugin::api::events::block::block_spread::BlockSpreadEvent;
use crate::plugin::block::SculkBloomEvent;
use crate::world::{
    World,
    game_event::{GameEventContext, GameEventListener},
};
use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, BlockStateId,
    block_properties::SculkCatalystLikeProperties,
    fluid::Fluid,
    game_event::GameEvent,
    particle::Particle,
    sound::{Sound, SoundCategory},
    world::WorldEvent,
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::{
    math::{position::BlockPos, vector3::Vector3},
    random::{RandomGenerator, get_seed, xoroshiro128::Xoroshiro},
};
use pumpkin_world::{
    generation::feature::features::sculk::{
        SculkLevel, SpreadResult,
        spreader::{ChargeCursor, MAX_CHARGE, MAX_CURSORS, SculkSpreader},
    },
    tick::TickPriority,
    world::BlockFlags,
};
use rand::RngExt;
use std::sync::{Arc, Mutex, MutexGuard};

const PULSE_TICKS: u8 = 8;
const LISTENER_RADIUS: i32 = 8;

pub struct SculkCatalystBlockEntity {
    pub position: BlockPos,
    spreader: Mutex<SculkSpreader>,
    changes: BlockEntityChanges,
}

impl SculkCatalystBlockEntity {
    pub const ID: &'static str = "minecraft:sculk_catalyst";
    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            spreader: Mutex::new(SculkSpreader::new_level_spreader()),
            changes: BlockEntityChanges::new(),
        }
    }

    fn spreader(&self) -> MutexGuard<'_, SculkSpreader> {
        self.spreader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn is_current(&self, world: &World) -> bool {
        world
            .get_live_block_entity(&self.position)
            .is_some_and(|be| {
                be.as_any()
                    .downcast_ref::<Self>()
                    .is_some_and(|current| std::ptr::eq(current, self))
            })
    }

    fn bloom(&self, world: &Arc<World>) {
        let pos = self.position;
        let state = SculkCatalystLikeProperties { bloom: true }.to_state_id(&Block::SCULK_CATALYST);
        world.set_block_state_if(&pos, state, BlockFlags::NOTIFY_ALL, |old| {
            old.to_block_id() == BlockId::SCULK_CATALYST
        });
        world.schedule_block_tick(
            &Block::SCULK_CATALYST,
            pos,
            PULSE_TICKS,
            TickPriority::Normal,
        );
        world.spawn_particle(
            pos.to_f64() + Vector3::new(0.0, 1.15, 0.),
            Vector3::new(0.2, 0.0, 0.2),
            0.0,
            2,
            Particle::SculkSoul,
        );
        world.play_sound_fine(
            Sound::BlockSculkCatalystBloom,
            SoundCategory::Blocks,
            &pos.to_centered_f64(),
            2.0,
            0.6 + rand::rng().random::<f32>() * 0.4,
        );
    }
}

impl GameEventListener for SculkCatalystBlockEntity {
    fn listener_position(&self) -> Vector3<f64> {
        self.position.to_centered_f64()
    }

    fn listener_radius(&self) -> i32 {
        LISTENER_RADIUS
    }

    fn delivery_by_distance(&self) -> bool {
        true
    }

    fn handle_game_event(
        &self,
        world: &World,
        event: GameEvent,
        context: &GameEventContext<'_>,
        origin: Vector3<f64>,
    ) -> bool {
        if event != GameEvent::EntityDie {
            return false;
        }
        let Some(source) = context.source_entity else {
            return false;
        };
        let Some(living) = source.get_living_entity() else {
            return false;
        };
        let level = source.get_entity().world.load_full();
        if !std::ptr::eq(world, level.as_ref())
            || !self.is_current(world)
            || !living.consume_experience()
        {
            return true;
        }
        let killer = living
            .get_last_damage_source()
            .and_then(|(_, id)| world.get_entity_by_id(id));
        let reward = source.get_experience_reward(killer.as_deref());
        if source.should_drop_experience() && reward > 0 {
            let pos = BlockPos::floored_v(origin + Vector3::new(0.0, 0.5, 0.0));
            let mut event = SculkBloomEvent::new(
                pos,
                level.clone(),
                i32::try_from(reward).unwrap_or(i32::MAX),
            );
            if let Some(server) = world.server.upgrade() {
                event = server.plugin_manager.fire_blocking(&server, event);
            }
            if event.cancelled || !self.is_current(world) {
                living.restore_experience();
                return true;
            }
            self.spreader().add_cursors(pos, event.charge);
            self.changes.mark_unsaved();
            living.award_it_spreads();
        }
        if self.is_current(world) {
            self.bloom(&level);
        }
        true
    }
}

fn load_cursor(tag: &NbtTag) -> Option<ChargeCursor> {
    let data = tag.extract_compound()?;
    let &[x, y, z] = data.get_int_array("pos")? else {
        return None;
    };
    let charge = u16::try_from(data.get_numeric_int("charge").unwrap_or(0)).ok()?;
    let decay_delay = u8::try_from(data.get_numeric_int("decay_delay").unwrap_or(1)).ok()?;
    let update_delay = data.get_numeric_int("update_delay").unwrap_or(0);
    if charge > MAX_CHARGE || decay_delay > 1 || update_delay < 0 {
        return None;
    }
    let faces = data.get_list("facings").and_then(|list| {
        list.iter().try_fold(0u8, |bits, tag| {
            let name = tag.extract_string()?;
            let dir = BlockDirection::all()
                .into_iter()
                .find(|d| d.to_facing().to_value() == name)?;
            Some(bits | (1 << dir.to_index()))
        })
    });
    Some(ChargeCursor {
        pos: BlockPos::new(x, y, z),
        charge,
        decay_delay,
        update_delay,
        faces,
    })
}

fn save_cursor(cursor: &ChargeCursor) -> NbtTag {
    let mut data = NbtCompound::new();
    let pos = cursor.pos.0;
    data.put("pos", NbtTag::IntArray(vec![pos.x, pos.y, pos.z]));
    if cursor.charge != 0 {
        data.put_int("charge", i32::from(cursor.charge));
    }
    if cursor.decay_delay != 1 {
        data.put_int("decay_delay", i32::from(cursor.decay_delay));
    }
    if cursor.update_delay != 0 {
        data.put_int("update_delay", cursor.update_delay);
    }
    if cursor.faces.is_some() {
        data.put_list(
            "facings",
            cursor
                .facing_directions()
                .map(|dir| NbtTag::String(dir.to_facing().to_value().into()))
                .collect(),
        );
    }
    NbtTag::Compound(data)
}

impl BlockEntity for SculkCatalystBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        let entity = Self::new(position);
        if let Some(list) = nbt
            .get_list("cursors")
            .filter(|list| list.len() <= MAX_CURSORS)
        {
            let mut spreader = entity.spreader();
            for tag in list {
                let Some(cursor) = load_cursor(tag) else {
                    spreader.clear();
                    break;
                };
                spreader.add_cursor(cursor);
            }
        }
        entity
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_list(
            "cursors",
            self.spreader().cursors().iter().map(save_cursor).collect(),
        );
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn game_event_listener(&self) -> Option<&dyn GameEventListener> {
        Some(self)
    }

    fn changes(&self) -> Option<&BlockEntityChanges> {
        Some(&self.changes)
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        let mut spreader = {
            let current = self.spreader();
            if current.cursors().is_empty() {
                return;
            }
            // Saves and spread callbacks must see the last complete tick.
            current.clone()
        };
        let active = spreader.cursors().len();
        let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(get_seed()));
        spreader.update_cursors(
            &mut CatalystLevel(world, self),
            self.position,
            &mut random,
            true,
        );
        let mut current = self.spreader();
        // Deaths delivered during spread append to the published queue.
        for cursor in current.cursors().iter().skip(active) {
            spreader.add_cursor(cursor.clone());
        }
        *current = spreader;
        self.changes.mark_unsaved();
    }
}

struct CatalystLevel<'a>(&'a Arc<World>, &'a SculkCatalystBlockEntity);
impl SculkLevel for CatalystLevel<'_> {
    fn sculk_get(&self, pos: BlockPos) -> Option<BlockStateId> {
        self.0.get_block_state_id_if_loaded(&pos)
    }

    fn sculk_set(&mut self, pos: BlockPos, state: &'static BlockState) {
        if self.1.is_current(self.0) {
            self.0
                .set_block_state(&pos, state.id, BlockFlags::NOTIFY_ALL);
        }
    }

    fn sculk_spread(
        &mut self,
        pos: BlockPos,
        state: &'static BlockState,
        still_valid: &dyn Fn(&dyn SculkLevel) -> bool,
    ) -> SpreadResult {
        if !self.1.is_current(self.0) {
            return SpreadResult::Rejected;
        }
        let Some(old) = self.sculk_get(pos) else {
            return SpreadResult::Rejected;
        };
        let target = if let Some(event) = self
            .0
            .plugin_event(|| BlockSpreadEvent::new(self.1.position, pos, self.0.clone(), state.id))
        {
            if !self.1.is_current(self.0) {
                return SpreadResult::Rejected;
            }
            // Direct edits take precedence even if the handler also cancels the event.
            if self.sculk_get(pos).is_some_and(|current| current != old) {
                return SpreadResult::Replaced;
            }
            if event.cancelled || event.new_state_id == old || !still_valid(self) {
                return SpreadResult::Rejected;
            }
            event.new_state_id
        } else {
            state.id
        };
        if self
            .0
            .set_block_state_if(&pos, target, BlockFlags::NOTIFY_ALL, |id| id == old)
            .is_none()
        {
            return SpreadResult::Rejected;
        }
        if target != state.id {
            return SpreadResult::Replaced;
        }
        match state.id.to_block_id() {
            BlockId::SCULK => push_entities_up(self.0, old.to_state(), state, &pos),
            BlockId::SCULK_SENSOR | BlockId::SCULK_SHRIEKER => {
                if let Some(sound) = state.get_sound_type().place_sound {
                    self.0
                        .play_sound(sound, SoundCategory::Blocks, &pos.down().to_centered_f64());
                }
            }
            _ => {}
        }
        SpreadResult::Placed
    }

    fn sculk_spread_sound(&self, pos: BlockPos) {
        self.0.play_sound(
            Sound::BlockSculkSpread,
            SoundCategory::Blocks,
            &pos.to_centered_f64(),
        );
    }

    fn sculk_charge_event(&self, pos: BlockPos, data: i32) {
        self.0
            .sync_world_event(WorldEvent::ParticlesSculkCharge, pos, data);
    }

    fn sculk_is_air(&self, pos: BlockPos) -> bool {
        self.sculk_get(pos).is_some_and(|s| s.to_state().is_air())
    }

    fn sculk_is_water_source(&self, pos: BlockPos) -> bool {
        self.sculk_get(pos).is_some_and(|state| {
            let (fluid, state) = Fluid::fluid_state_of(state);
            *fluid == Fluid::WATER && state.is_source
        })
    }

    fn sculk_is_water(&self, pos: BlockPos) -> bool {
        self.sculk_get(pos)
            .is_some_and(|s| *Fluid::of_block_state(s) == Fluid::WATER)
    }

    fn sculk_is_face_sturdy(&self, pos: BlockPos, face: BlockDirection) -> bool {
        self.sculk_get(pos)
            .is_some_and(|s| s.to_state().is_side_solid(face))
            && !is_open_shulker_box_face(self.0, &pos, face)
    }

    fn sculk_is_open_shulker_box_side(&self, pos: BlockPos, face: BlockDirection) -> bool {
        is_open_shulker_box_side(self.0, &pos, face)
    }

    fn sculk_is_full_cube(&self, pos: BlockPos) -> bool {
        self.sculk_get(pos)
            .is_some_and(|s| s.to_state().is_full_cube())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestServer;
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_bloom_leaves_experience_available() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::entity::{Entity, EntityBase, ai::test_support, mob::creeper::CreeperEntity};
        use crate::plugin::{BoxFuture, EventRwHandler, api::events::EventPriority};
        use crate::server::Server;
        use pumpkin_data::{dimension::Dimension, entity::EntityType};

        struct CancelBloom(AtomicBool);
        impl EventRwHandler<SculkBloomEvent> for CancelBloom {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut SculkBloomEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    self.0.store(true, Ordering::Relaxed);
                    event.cancelled = true;
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let cancel = Arc::new(CancelBloom(AtomicBool::new(false)));
        server
            .plugin_manager
            .register_blocking::<SculkBloomEvent, _>(cancel.clone(), EventPriority::Normal, None);
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos,
            Block::SCULK_CATALYST.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let origin = pos.north().to_centered_f64();
        let mob = CreeperEntity::new(Entity::new(world.clone(), origin, &EntityType::CREEPER));
        world.game_event(Some(mob.as_ref()), GameEvent::EntityDie, origin);
        assert!(cancel.0.load(Ordering::Relaxed));
        assert!(
            mob.get_living_entity()
                .ok_or("missing living entity")?
                .consume_experience()
        );
        assert!(!SculkCatalystLikeProperties::from_state_id(world.get_block_state_id(&pos)).bloom);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn kept_experience_still_pulses_without_adding_charge()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "CatalystTest")?;
        player.set_experience_level(10, false);
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.keep_inventory = true;
            info
        });
        world.set_block_state(
            &pos,
            Block::SCULK_CATALYST.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.emit_game_event_with_context(
            GameEvent::EntityDie.name(),
            pos.north().to_centered_f64(),
            &GameEventContext::new(Some(player.as_ref()), None),
        );
        assert!(SculkCatalystLikeProperties::from_state_id(world.get_block_state_id(&pos)).bloom);
        let mut saved = NbtCompound::new();
        world
            .get_block_entity(&pos)
            .ok_or("missing catalyst")?
            .write_nbt(&mut saved);
        assert!(saved.get_list("cursors").is_some_and(<[NbtTag]>::is_empty));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restored_charge_waits_then_converts_a_waterlogged_vein() {
        use crate::plugin::{BoxFuture, EventPriority, EventRwHandler};
        use crate::server::Server;
        use pumpkin_data::dimension::Dimension;

        struct ProtectStone(BlockPos, AtomicBool);
        impl EventRwHandler<BlockSpreadEvent> for ProtectStone {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut BlockSpreadEvent,
            ) -> BoxFuture<'a, ()> {
                if event.target_pos == self.0.down() {
                    assert_eq!(event.source_pos, self.0.north());
                    let saved = event.world.get_block_entity_nbt(&event.source_pos).unwrap();
                    assert_eq!(saved.get_list("cursors").unwrap().len(), 1);
                    self.1.store(true, Ordering::Relaxed);
                    event.cancelled = true;
                }
                Box::pin(std::future::ready(()))
            }
        }

        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.set_block_state(&pos, Block::WATER.default_state.id, BlockFlags::NOTIFY_ALL);
        let mut cursor = NbtCompound::new();
        cursor.put("pos", NbtTag::IntArray(vec![8, 64, 8]));
        cursor.put_int("charge", 1);
        cursor.put_int("update_delay", 1);
        cursor.put_list("facings", vec![NbtTag::String("down".into())]);
        let mut nbt = NbtCompound::new();
        nbt.put_list("cursors", vec![NbtTag::Compound(cursor)]);
        let catalyst = SculkCatalystBlockEntity::from_nbt(&nbt, pos.north());
        catalyst.tick(&world);
        assert_eq!(world.get_block(&pos.down()), &Block::STONE);
        let mut saved = NbtCompound::new();
        catalyst.write_nbt(&mut saved);
        let restored = Arc::new(SculkCatalystBlockEntity::from_nbt(&saved, pos.north()));
        world.set_block_state(
            &pos.north(),
            Block::SCULK_CATALYST.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.add_block_entity(restored.clone());
        restored.tick(&world);
        assert_eq!(world.get_block(&pos.down()), &Block::SCULK);
        assert_eq!(world.get_block(&pos), &Block::WATER);
        assert!(restored.spreader().cursors().is_empty());

        let listener = Arc::new(ProtectStone(pos, AtomicBool::new(false)));
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let protected = Arc::new(SculkCatalystBlockEntity::from_nbt(&saved, pos.north()));
        world.add_block_entity(protected.clone());
        protected.tick(&world);
        assert!(listener.1.load(Ordering::Relaxed));
        assert_eq!(world.get_block(&pos.down()), &Block::STONE);
    }

    enum SpreadHandler {
        Substitute,
        Direct,
        CancelFirst(AtomicBool),
        RemoveSource(BlockPos),
        ReplaceSculkSource(BlockPos),
        RemoveSupport,
        WriteAndCancel,
    }

    impl crate::plugin::EventRwHandler<BlockSpreadEvent> for SpreadHandler {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<crate::server::Server>,
            event: &'a mut BlockSpreadEvent,
        ) -> crate::plugin::BoxFuture<'a, ()> {
            let set = |pos, state| {
                event
                    .world
                    .set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
            };
            match self {
                Self::Substitute => event.new_state_id = Block::GOLD_BLOCK.default_state.id,
                Self::Direct => set(event.target_pos, Block::GOLD_BLOCK.default_state.id),
                Self::CancelFirst(first) if event.new_state_id == Block::SCULK.default_state.id => {
                    event.cancelled = first.swap(false, Ordering::Relaxed);
                }
                Self::RemoveSource(pos) if event.new_state_id == Block::SCULK.default_state.id => {
                    if event.world.get_block(pos) == &Block::SCULK_VEIN {
                        set(*pos, BlockStateId::AIR);
                        event.cancelled = true;
                    }
                }
                Self::ReplaceSculkSource(pos) if event.target_pos == pos.north() => {
                    let vein = VeinRules::with_face(
                        Block::SCULK_VEIN.default_state.id,
                        BlockDirection::East,
                        true,
                    );
                    set(*pos, vein);
                }
                Self::RemoveSupport => set(event.target_pos.down(), BlockStateId::AIR),
                Self::WriteAndCancel => {
                    set(event.target_pos, event.new_state_id);
                    event.cancelled = true;
                }
                _ => {}
            }
            Box::pin(std::future::ready(()))
        }
    }

    fn spread_fixture(
        pos: BlockPos,
        handler: SpreadHandler,
    ) -> (TestServer, Arc<World>, Arc<SculkCatalystBlockEntity>) {
        let server = TestServer::new();
        server.plugin_manager.register_blocking(
            Arc::new(handler),
            crate::plugin::EventPriority::Normal,
            None,
        );
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let catalyst = Arc::new(SculkCatalystBlockEntity::new(pos.up().up()));
        world.set_block_state(
            &catalyst.position,
            Block::SCULK_CATALYST.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.add_block_entity(catalyst.clone());
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        (server, world, catalyst)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn substituted_support_spends_charge_without_converting_another_face() {
        let pos = BlockPos::new(8, 64, 8);
        for (handler, expected) in [
            (SpreadHandler::Substitute, &Block::GOLD_BLOCK),
            (SpreadHandler::Direct, &Block::GOLD_BLOCK),
            (
                SpreadHandler::CancelFirst(AtomicBool::new(true)),
                &Block::SCULK,
            ),
            (SpreadHandler::RemoveSource(pos), &Block::STONE),
        ] {
            let (_server, world, catalyst) = spread_fixture(pos, handler);
            world.set_block_state(
                &pos.up(),
                Block::STONE.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            let mut vein = Block::SCULK_VEIN.default_state.id;
            for face in [BlockDirection::Down, BlockDirection::Up] {
                vein = VeinRules::with_face(vein, face, true);
            }
            world.set_block_state(&pos, vein, BlockFlags::NOTIFY_ALL);
            catalyst.spreader().add_cursors(pos, 1);
            catalyst.tick(&world);

            let supports = [world.get_block(&pos.down()), world.get_block(&pos.up())];
            if expected == &Block::STONE {
                assert_eq!(supports, [&Block::STONE; 2]);
            } else {
                assert!(supports.contains(&expected));
                assert!(supports.contains(&&Block::STONE));
                assert!(catalyst.spreader().cursors().is_empty());
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn substituted_vein_does_not_wrap_around_the_same_edge() {
        let pos = BlockPos::new(8, 64, 8);
        let (_server, world, catalyst) = spread_fixture(pos, SpreadHandler::Substitute);
        // Leaves support a new face without blocking the wrap-around path.
        world.set_block_state(
            &pos.north(),
            Block::AZALEA_LEAVES.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let vein = VeinRules::with_face(
            Block::SCULK_VEIN.default_state.id,
            BlockDirection::Down,
            true,
        );
        world.set_block_state(&pos, vein, BlockFlags::NOTIFY_ALL);
        VeinRules::spread_all(&mut CatalystLevel(&world, &catalyst), pos);
        assert_eq!(world.get_block(&pos), &Block::GOLD_BLOCK);
        assert_eq!(world.get_block(&pos.north().down()), &Block::AIR);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn replaced_sculk_cannot_spread_from_a_missing_face() {
        let pos = BlockPos::new(8, 64, 8);
        let (_server, world, catalyst) =
            spread_fixture(pos, SpreadHandler::ReplaceSculkSource(pos));
        for support in [pos.east(), pos.north().down()] {
            world.set_block_state(
                &support,
                Block::STONE.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
        }
        world.set_block_state(&pos, Block::SCULK.default_state.id, BlockFlags::NOTIFY_ALL);
        VeinRules::spread_all(&mut CatalystLevel(&world, &catalyst), pos);
        assert_eq!(world.get_block(&pos), &Block::SCULK_VEIN);
        assert_eq!(world.get_block(&pos.north()), &Block::AIR);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regrowth_rechecks_support_after_a_spread_handler() {
        let pos = BlockPos::new(8, 64, 8);
        let (_server, world, catalyst) = spread_fixture(pos, SpreadHandler::RemoveSupport);
        assert!(!VeinRules::regrow(
            &mut CatalystLevel(&world, &catalyst),
            pos,
            &[BlockDirection::Down]
        ));
        assert_eq!(world.get_block(&pos), &Block::AIR);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_direct_write_does_not_report_successful_regrowth() {
        let pos = BlockPos::new(8, 64, 8);
        let (_server, world, catalyst) = spread_fixture(pos, SpreadHandler::WriteAndCancel);
        assert!(!VeinRules::regrow(
            &mut CatalystLevel(&world, &catalyst),
            pos,
            &[BlockDirection::Down]
        ));
        assert_eq!(world.get_block(&pos), &Block::SCULK_VEIN);
    }

    #[tokio::test]
    async fn replaced_catalyst_cannot_discharge_a_vein() {
        let world = crate::test_support::TestWorld::new();
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos.down(),
            Block::SCULK.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let vein = VeinRules::with_face(
            Block::SCULK_VEIN.default_state.id,
            BlockDirection::Down,
            true,
        );
        world.set_block_state(&pos, vein, BlockFlags::NOTIFY_ALL);
        let old = Arc::new(SculkCatalystBlockEntity::new(pos.north()));
        world.set_block_state(
            &old.position,
            Block::SCULK_CATALYST.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.add_block_entity(old.clone());
        let replacement = Arc::new(SculkCatalystBlockEntity::new(old.position));
        world.add_block_entity(replacement.clone());
        VeinRules::on_discharged(&mut CatalystLevel(&world, &old), pos);
        assert_eq!(world.get_block_state_id(&pos), vein);
        VeinRules::on_discharged(&mut CatalystLevel(&world, &replacement), pos);
        assert_eq!(world.get_block(&pos), &Block::AIR);
    }

    #[tokio::test]
    async fn catalyst_cursors_are_saved_by_the_flush() -> Result<(), &'static str> {
        let world = crate::test_support::TestWorld::new();
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let state = Block::SCULK_CATALYST.default_state.id;
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        world.flush_block_entities();
        let entity = world.get_block_entity(&pos).ok_or("missing catalyst")?;
        let catalyst = entity
            .as_any()
            .downcast_ref::<SculkCatalystBlockEntity>()
            .ok_or("wrong entity")?;
        catalyst.tick(&world);
        assert!(!catalyst.is_dirty(), "a tick without cursors is no change");

        catalyst.spreader().add_cursors(pos, 5);
        catalyst.tick(&world);
        // Vanilla never calls `setChanged` here, so no comparator update
        assert!(catalyst.is_dirty() && !catalyst.is_comparator_dirty());
        let mut live = NbtCompound::new();
        catalyst.write_nbt(&mut live);
        let live = live.get_list("cursors").ok_or("missing cursors")?;
        assert!(!live.is_empty());

        world.flush_block_entities();
        assert!(!catalyst.is_dirty());
        let saved = world
            .level
            .read_chunk_sync(&pos.chunk_position(), |chunk| {
                let pending = chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                pending.get(&pos)?.get_list("cursors").map(<[_]>::to_vec)
            })
            .flatten();
        assert_eq!(saved.as_deref(), Some(live));
        Ok(())
    }

    #[test]
    fn catalyst_preserves_empty_facings_and_rejects_invalid_cursors() {
        let mut cursor = NbtCompound::new();
        cursor.put("pos", NbtTag::IntArray(vec![-8, 64, 9]));
        cursor.put_int("charge", 1000);
        cursor.put_int("update_delay", 300);
        cursor.put_int("decay_delay", 0);
        cursor.put_list("facings", vec![]);
        let mut nbt = NbtCompound::new();
        nbt.put_list("cursors", vec![NbtTag::Compound(cursor.clone())]);
        let pos = BlockPos::new(0, 64, 0);
        let catalyst = SculkCatalystBlockEntity::from_nbt(&nbt, pos);
        let mut saved = NbtCompound::new();
        catalyst.write_nbt(&mut saved);
        assert_eq!(saved, nbt);
        cursor.put_short("charge", 1000);
        cursor.put_long("update_delay", 300);
        cursor.put_byte("decay_delay", 0);
        let decoded = load_cursor(&NbtTag::Compound(cursor.clone()));
        assert_eq!(
            decoded
                .as_ref()
                .map(|c| (c.charge, c.update_delay, c.decay_delay)),
            Some((1000, 300, 0))
        );
        nbt.put_list("cursors", vec![NbtTag::Compound(cursor.clone()); 33]);
        assert!(
            SculkCatalystBlockEntity::from_nbt(&nbt, pos)
                .spreader()
                .cursors()
                .is_empty()
        );
        cursor.put_int("charge", 1001);
        nbt.put_list("cursors", vec![NbtTag::Compound(cursor)]);
        assert!(
            SculkCatalystBlockEntity::from_nbt(&nbt, pos)
                .spreader()
                .cursors()
                .is_empty()
        );
    }
}
