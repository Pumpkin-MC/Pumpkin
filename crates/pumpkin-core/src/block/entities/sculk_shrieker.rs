use super::BlockEntity;
use crate::block::blocks::sculk::sculk_shrieker::SculkShriekerBlock;
use crate::world::{
    World,
    game_event::{GameEventContext, GameEventListener},
    vibration::{
        VibrationData, VibrationInfo, is_occluded, is_valid_vibration, tick_block_listener,
    },
};
use pumpkin_data::{
    BlockStateId, block_properties::SculkShriekerLikeProperties, game_event::GameEvent, tag,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

const LISTENER_RADIUS: i32 = 8;

pub struct SculkShriekerBlockEntity {
    pub position: BlockPos,
    pub warning_level: Mutex<i32>,
    vibration: Mutex<VibrationData>,
    dirty: AtomicBool,
}

impl BlockEntity for SculkShriekerBlockEntity {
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
        let warning_level = nbt.get_int("warning_level").unwrap_or(0);
        Self {
            position,
            warning_level: Mutex::new(warning_level),
            dirty: AtomicBool::new(false),
            vibration: Mutex::new(
                nbt.get_compound("listener")
                    .map(VibrationData::read_nbt)
                    .unwrap_or_default(),
            ),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Ok(warning_level) = self.warning_level.lock() {
            nbt.put_int("warning_level", *warning_level);
        }
        nbt.put_compound(
            "listener",
            self.vibration
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .write_nbt(),
        );
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        nbt.put_int("warning_level", *self.warning_level.try_lock().ok()?);
        Some(nbt)
    }

    fn pre_remove_side_effects(&self, world: &Arc<World>, state: BlockStateId) {
        let props = SculkShriekerLikeProperties::from_state_id(state);
        if props.shrieking && props.can_summon {
            let warning_level = *self
                .warning_level
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            SculkShriekerBlock::respond(world, &self.position, warning_level);
        }
    }

    fn game_event_listener(&self) -> Option<&dyn GameEventListener> {
        Some(self)
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }
    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Relaxed);
    }
    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        tick_block_listener(
            world,
            self.position,
            &self.vibration,
            &self.dirty,
            |event| {
                let source = event.source_entity(world);
                let owner = source
                    .as_ref()
                    .filter(|entity| entity.get_projectile_owner().is_some())
                    .and_then(|entity| entity.get_owner_entity())
                    .or_else(|| {
                        event
                            .projectile_owner
                            .and_then(|id| world.get_entity_by_uuid(id))
                    });
                if let Some(responsible) = owner.or(source)
                    && let Some(player) = SculkShriekerBlock::player_from_source(&responsible)
                    && world
                        .get_live_block_entity(&self.position)
                        .is_some_and(|be| {
                            be.as_any()
                                .downcast_ref::<Self>()
                                .is_some_and(|current| std::ptr::eq(current, self))
                        })
                {
                    SculkShriekerBlock::try_shriek(world, &self.position, &player);
                }
            },
        );
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl SculkShriekerBlockEntity {
    pub const ID: &'static str = "minecraft:sculk_shrieker";
    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            warning_level: Mutex::new(0),
            dirty: AtomicBool::new(false),
            vibration: Mutex::new(VibrationData {
                current: None,
                candidate: None,
                delay: 0,
                reload_particle: false,
            }),
        }
    }
}

impl GameEventListener for SculkShriekerBlockEntity {
    fn listener_position(&self) -> Vector3<f64> {
        self.position.to_centered_f64()
    }

    fn listener_radius(&self) -> i32 {
        LISTENER_RADIUS
    }

    fn handle_game_event(
        &self,
        world: &World,
        event: GameEvent,
        context: &GameEventContext<'_>,
        source_position: Vector3<f64>,
    ) -> bool {
        if self
            .vibration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current
            .is_some()
        {
            return false;
        }
        let Some(source) = context.source_entity else {
            return false;
        };
        if !is_valid_vibration(
            event,
            context,
            &tag::GameEvent::MINECRAFT_SHRIEKER_CAN_LISTEN,
            false,
        ) || SculkShriekerLikeProperties::from_state_id(world.get_block_state_id(&self.position))
            .shrieking
            || context
                .captured_source
                .as_ref()
                .map_or_else(
                    || SculkShriekerBlock::try_get_player(world, source),
                    SculkShriekerBlock::player_from_source,
                )
                .is_none()
            || is_occluded(world, source_position, self.listener_position())
        {
            return false;
        }
        let info =
            VibrationInfo::from_context(event, source_position, self.listener_position(), context);
        let time = world.get_world_age();
        let mut data = self
            .vibration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if data.current.is_some() {
            return false;
        }
        data.offer(info, time);
        self.dirty.store(true, Ordering::Relaxed);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        block::{BlockBehaviour, OnEntityStepArgs},
        entity::{
            Entity, EntityBase, ai::test_support, item::ItemEntity, player::Player,
            projectile::snowball::SnowballEntity,
        },
        server::Server,
        world::game_event::GameEventContext,
    };
    use pumpkin_data::{
        Block, block_properties::SculkShriekerLikeProperties, dimension::Dimension,
        effect::StatusEffect, entity::EntityType, game_event::GameEvent, item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_util::{
        GameMode,
        math::{vector2::Vector2, vector3::Vector3},
    };
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    struct Fixture {
        _folder: tempfile::TempDir,
        server: Arc<Server>,
        _peer: tokio::io::DuplexStream,
        world: Arc<World>,
        player: Arc<Player>,
        pos: BlockPos,
    }

    impl Fixture {
        async fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let folder = tempfile::tempdir()?;
            let server = test_support::server(&folder).await?;
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            for x in -1..=1 {
                for z in -1..=1 {
                    world
                        .level
                        .loaded_chunks
                        .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
                }
            }
            *world
                .active_chunks
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(
                (-1..=1)
                    .flat_map(|x| (-1..=1).map(move |z| Vector2::new(x, z)))
                    .collect(),
            );
            let (player, peer) =
                test_support::java_sound_recipient(&server, &world, "ShriekerTest")?;
            let pos = BlockPos::new(1, 64, 1);
            player.get_entity().set_pos(pos.to_centered_f64());
            world.set_block_state(
                &pos,
                Block::SCULK_SHRIEKER.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            Ok(Self {
                _folder: folder,
                server,
                _peer: peer,
                world,
                player,
                pos,
            })
        }

        fn emit(&self, event: GameEvent, source: Option<&dyn EntityBase>, origin: Vector3<f64>) {
            self.world.emit_game_event_with_context(
                event.name(),
                origin,
                &GameEventContext::new(source, None),
            );
        }

        fn saved(&self) -> NbtCompound {
            self.world
                .get_block_entity_nbt(&self.pos)
                .unwrap_or_default()
        }

        fn reload(&self) {
            self.world
                .add_block_entity(Arc::new(SculkShriekerBlockEntity::from_nbt(
                    &self.saved(),
                    self.pos,
                )));
        }

        fn tick(&self, time: i64) {
            self.world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = time;
            if let Some(entity) = self.world.get_block_entity(&self.pos) {
                entity.tick(&self.world);
            }
        }

        fn shrieking(&self) -> bool {
            SculkShriekerLikeProperties::from_state_id(self.world.get_block_state_id(&self.pos))
                .shrieking
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sensor_dependency_four_tick_travel() -> Result<(), Box<dyn std::error::Error>> {
        let f = Fixture::new().await?;
        let time = f.world.get_world_age();
        f.emit(
            GameEvent::SculkSensorTendrilsClicking,
            Some(f.player.as_ref()),
            Vector3::new(5.5, 64.5, 1.5),
        );
        assert!(
            f.saved()
                .get_compound("listener")
                .and_then(|n| n.get_compound("selector"))
                .and_then(|n| n.get_compound("event"))
                .is_some()
        );
        let mut observed = Vec::new();
        for elapsed in 1..=4 {
            f.world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = time + elapsed;
            f.world.tick(&f.server).await?;
            observed.push(f.shrieking());
        }
        f.world.level.shutdown().await;
        assert_eq!(observed, [false, false, false, true]);
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn simultaneous_shriekers_share_one_warning_without_duplicate_shrieks()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::mob::warden_spawn_tracker::WardenSpawnTracker;
        let f = Fixture::new().await?;
        let server = f.world.server.upgrade().ok_or("Server stopped")?;
        f.player
            .get_entity()
            .set_pos(Vector3::new(20.5, 64.0, 20.5));
        let mut props = SculkShriekerLikeProperties::default(&Block::SCULK_SHRIEKER);
        props.can_summon = true;
        let positions: Vec<_> = (4..=12)
            .flat_map(|x| (4..=12).map(move |z| BlockPos::new(x, 64, z)))
            .collect();
        for time in 0..32 {
            *f.player
                .warden_spawn_tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = WardenSpawnTracker::default();
            for position in &positions {
                f.world.set_block_state(
                    position,
                    props.to_state_id(&Block::SCULK_SHRIEKER),
                    BlockFlags::NOTIFY_ALL,
                );
            }
            f.world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = time * 2;
            f.emit(
                GameEvent::SculkSensorTendrilsClicking,
                Some(f.player.as_ref()),
                Vector3::new(8.5, 64.5, 8.5),
            );
            f.world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = time * 2 + 1;
            f.world.tick(&server).await?;
            let shrieks = positions
                .iter()
                .filter(|pos| {
                    SculkShriekerLikeProperties::from_state_id(f.world.get_block_state_id(pos))
                        .shrieking
                })
                .count();
            assert_eq!(
                shrieks, 1,
                "One shared warning cooldown must suppress the other shriekers in the same tick"
            );
        }
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn summoned_warden_uses_emerging_spawn_data_and_requires_full_headroom()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::entity::EntityPose;
        let f = Fixture::new().await?;
        f.player
            .get_entity()
            .set_pos(f.pos.to_centered_f64().add_raw(20.0, 0.0, 20.0));
        for x in -5..=5 {
            for z in -5..=5 {
                f.world.set_block_state(
                    &f.pos.add(x, -1, z),
                    Block::STONE.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            }
        }
        SculkShriekerBlock::respond(&f.world, &f.pos, 4);
        let warden = f
            .world
            .entities
            .load()
            .iter()
            .find(|entity| entity.get_entity().entity_type == &EntityType::WARDEN)
            .cloned()
            .ok_or("The fourth warning did not summon a Warden")?;
        assert_eq!(warden.get_entity().pose.load(), EntityPose::Emerging);
        assert_eq!(
            warden.get_entity().create_spawn_packet().data.0,
            1,
            "The spawn packet must start the client emerging animation"
        );
        f.world.remove_entity(warden.as_ref());
        for x in -5..=5 {
            for z in -5..=5 {
                for y in 1..=7 {
                    f.world.set_block_state(
                        &f.pos.add(x, y, z),
                        Block::STONE.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            }
        }
        SculkShriekerBlock::respond(&f.world, &f.pos, 4);
        assert!(
            !f.world
                .entities
                .load()
                .iter()
                .any(|entity| entity.get_entity().entity_type == &EntityType::WARDEN),
            "Emerging pose dimensions must not permit spawning under a low ceiling"
        );
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn pending_vibration_keeps_the_source_player_after_they_leave_the_world()
    -> Result<(), Box<dyn std::error::Error>> {
        let f = Fixture::new().await?;
        f.emit(
            GameEvent::SculkSensorTendrilsClicking,
            Some(f.player.as_ref()),
            f.pos.to_centered_f64(),
        );
        f.world.remove_player(&f.player, false).await;
        f.tick(1);
        assert!(
            f.shrieking(),
            "An in-memory vibration retains its source entity in Vanilla"
        );
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn stepping_requires_a_shrieker_block_entity() -> Result<(), Box<dyn std::error::Error>> {
        let f = Fixture::new().await?;
        f.world.remove_block_entity(&f.pos);
        SculkShriekerBlock.on_entity_step(OnEntityStepArgs {
            world: &f.world,
            block: &Block::SCULK_SHRIEKER,
            state: f.world.get_block_state(&f.pos),
            position: &f.pos,
            entity: f.player.as_ref(),
        });
        assert!(
            !f.shrieking(),
            "A missing block entity must not produce an untracked shriek"
        );
        f.world.level.shutdown().await;
        Ok(())
    }
    #[tokio::test]
    async fn vibration_selection_travel_reload_and_adjacent_chunk_gate()
    -> Result<(), Box<dyn std::error::Error>> {
        let f = Fixture::new().await?;
        let origin = f.pos.to_centered_f64().add_raw(3.0, 0.0, 0.0);
        f.emit(
            GameEvent::SculkSensorTendrilsClicking,
            Some(f.player.as_ref()),
            origin,
        );
        assert!(
            f.saved()
                .get_compound("listener")
                .and_then(|n| n.get_compound("selector"))
                .and_then(|n| n.get_compound("event"))
                .is_some(),
            "The event must be queued before the next tick"
        );
        f.reload();
        f.tick(0);
        assert!(
            !f.shrieking(),
            "Selection must wait until the following tick"
        );
        f.tick(1);
        assert_eq!(
            f.saved()
                .get_compound("listener")
                .and_then(|n| n.get_int("event_delay")),
            Some(2)
        );
        f.reload();
        f.tick(2);
        assert!(!f.shrieking());
        let active = f
            .world
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        *f.world
            .active_chunks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::default();
        f.tick(3);
        assert!(
            !f.shrieking(),
            "Delivery must wait for the neighboring chunks"
        );
        *f.world
            .active_chunks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = active;
        f.tick(4);
        assert!(
            f.shrieking(),
            "The saved vibration must arrive once its chunks tick"
        );
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn shrieker_filters_events_sources_range_and_wool_occlusion()
    -> Result<(), Box<dyn std::error::Error>> {
        let f = Fixture::new().await?;
        let origin = f.pos.to_centered_f64().add_raw(4.0, 0.0, 0.0);
        for (event, source, distance, blocker, mode, accepted) in [
            (
                GameEvent::SculkSensorTendrilsClicking,
                true,
                8.0,
                &Block::STONE,
                GameMode::Survival,
                true,
            ),
            (
                GameEvent::SculkSensorTendrilsClicking,
                true,
                9.0,
                &Block::AIR,
                GameMode::Survival,
                false,
            ),
            (
                GameEvent::Step,
                true,
                4.0,
                &Block::AIR,
                GameMode::Survival,
                false,
            ),
            (
                GameEvent::SculkSensorTendrilsClicking,
                false,
                4.0,
                &Block::AIR,
                GameMode::Survival,
                false,
            ),
            (
                GameEvent::SculkSensorTendrilsClicking,
                true,
                4.0,
                &Block::AIR,
                GameMode::Spectator,
                false,
            ),
            (
                GameEvent::SculkSensorTendrilsClicking,
                true,
                4.0,
                &Block::WHITE_WOOL,
                GameMode::Survival,
                false,
            ),
        ] {
            f.world
                .add_block_entity(Arc::new(SculkShriekerBlockEntity::new(f.pos)));
            f.player.set_gamemode(mode);
            f.world.set_block_state(
                &f.pos.add(2, 0, 0),
                blocker.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            f.emit(
                event,
                source.then_some(f.player.as_ref() as &dyn EntityBase),
                origin.add_raw(distance - 4.0, 0.0, 0.0),
            );
            let queued = f
                .saved()
                .get_compound("listener")
                .and_then(|n| n.get_compound("selector"))
                .and_then(|n| n.get_compound("event"))
                .is_some();
            assert_eq!(
                queued, accepted,
                "event={event:?}, source={source}, distance={distance}, blocker={}, mode={mode:?}",
                blocker.name
            );
        }
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn projectile_owner_survives_projectile_removal_and_vibration_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        let f = Fixture::new().await?;
        let projectile = Arc::new(SnowballEntity::new_shot(
            Entity::new(
                f.world.clone(),
                f.pos.to_centered_f64(),
                &EntityType::SNOWBALL,
            ),
            f.player.get_entity(),
        ));
        f.world.spawn_entity(projectile.clone());
        f.emit(
            GameEvent::SculkSensorTendrilsClicking,
            Some(projectile.as_ref()),
            f.pos.to_centered_f64(),
        );
        let saved = f.saved();
        assert_eq!(
            saved
                .get_compound("listener")
                .and_then(|n| n.get_compound("selector"))
                .and_then(|n| n.get_compound("event"))
                .and_then(|n| n.get_uuid("projectile_owner")),
            Some(f.player.get_entity().entity_uuid)
        );
        f.world.remove_entity(projectile.as_ref());
        f.reload();
        f.tick(1);
        assert!(
            f.shrieking(),
            "The saved projectile owner must receive attribution"
        );
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn player_owned_items_trigger_shrieker_but_uncontrolled_passengers_do_not()
    -> Result<(), Box<dyn std::error::Error>> {
        let f = Fixture::new().await?;
        let item = ItemEntity::new(
            Entity::new(f.world.clone(), f.pos.to_centered_f64(), &EntityType::ITEM),
            ItemStack::new(1, &Item::STONE),
        );
        item.set_thrower(f.player.get_entity().entity_uuid);
        assert!(
            item.audited_reach().is_some_and(|reach| reach.global),
            "Shrieker contact must preserve ordering with warning recipients beyond block-update reach"
        );
        SculkShriekerBlock.on_entity_step(OnEntityStepArgs {
            world: &f.world,
            block: &Block::SCULK_SHRIEKER,
            state: f.world.get_block_state(&f.pos),
            position: &f.pos,
            entity: &item,
        });
        assert!(
            f.shrieking(),
            "A dropped item's player owner must be attributed"
        );
        f.world.set_block_state(
            &f.pos,
            Block::SCULK_SHRIEKER.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let entity = Entity::new(
            f.world.clone(),
            f.pos.to_centered_f64(),
            &EntityType::ARMOR_STAND,
        );
        entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(f.player.clone());
        SculkShriekerBlock.on_entity_step(OnEntityStepArgs {
            world: &f.world,
            block: &Block::SCULK_SHRIEKER,
            state: f.world.get_block_state(&f.pos),
            position: &f.pos,
            entity: &entity,
        });
        assert!(
            !f.shrieking(),
            "An arbitrary first passenger is not a controlling passenger"
        );
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shrieker_response_preserves_replacement_from_spawn_callback()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::plugin::{
            BoxFuture, EventRwHandler,
            api::events::{EventPriority, entity::entity_spawn::EntitySpawnEvent},
        };
        struct Replace(BlockPos);
        impl EventRwHandler<EntitySpawnEvent> for Replace {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut EntitySpawnEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    event.cancelled = true;
                    event.world.set_block_state(
                        &self.0,
                        Block::SCULK_SENSOR.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                    let mut data = NbtCompound::new();
                    data.put_int("last_vibration_frequency", 11);
                    event.world.add_block_entity(Arc::new(
                        crate::block::entities::sculk_sensor::SculkSensorBlockEntity::from_nbt(
                            &data, self.0,
                        ),
                    ));
                })
            }
        }
        let f = Fixture::new().await?;
        f.player
            .get_entity()
            .set_pos(f.pos.to_centered_f64().add_raw(20.0, 0.0, 20.0));
        for x in -5..=5 {
            for z in -5..=5 {
                f.world.set_block_state(
                    &f.pos.add(x, -1, z),
                    Block::STONE.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            }
        }
        let mut props = SculkShriekerLikeProperties::default(&Block::SCULK_SHRIEKER);
        props.shrieking = true;
        props.can_summon = true;
        f.world.set_block_state(
            &f.pos,
            props.to_state_id(&Block::SCULK_SHRIEKER),
            BlockFlags::NOTIFY_ALL,
        );
        let mut saved = NbtCompound::new();
        saved.put_int("warning_level", 4);
        f.world
            .add_block_entity(Arc::new(SculkShriekerBlockEntity::from_nbt(&saved, f.pos)));
        f.server.plugin_manager.register_blocking(
            Arc::new(Replace(f.pos)),
            EventPriority::Normal,
            None,
        );
        f.world
            .set_block_state(&f.pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        assert_eq!(f.world.get_block(&f.pos), &Block::SCULK_SENSOR);
        let replacement = f
            .world
            .get_live_block_entity(&f.pos)
            .ok_or("lost replacement")?;
        assert_eq!(replacement.resource_location(), "minecraft:sculk_sensor");
        assert_eq!(
            f.world
                .get_block_entity_nbt(&f.pos)
                .unwrap()
                .get_int("last_vibration_frequency"),
            Some(11)
        );
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn removing_reloaded_active_shrieker_keeps_its_response()
    -> Result<(), Box<dyn std::error::Error>> {
        let f = Fixture::new().await?;
        let mut props = SculkShriekerLikeProperties::default(&Block::SCULK_SHRIEKER);
        props.shrieking = true;
        props.can_summon = true;
        f.world.set_block_state(
            &f.pos,
            props.to_state_id(&Block::SCULK_SHRIEKER),
            BlockFlags::NOTIFY_ALL,
        );
        let mut saved = NbtCompound::new();
        saved.put_int("warning_level", 1);
        f.world
            .add_block_entity(Arc::new(SculkShriekerBlockEntity::from_nbt(&saved, f.pos)));
        f.world
            .set_block_state(&f.pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        assert!(
            f.player.living_entity.has_effect(&StatusEffect::DARKNESS),
            "Breaking a reloaded active shrieker must still apply Darkness"
        );
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn warnings_exclude_players_exactly_sixteen_blocks_away()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::mob::warden_spawn_tracker::WardenSpawnTracker;
        let f = Fixture::new().await?;
        let server = f.world.server.upgrade().ok_or("Server stopped")?;
        let (other, _peer) = test_support::java_sound_recipient(&server, &f.world, "WarningEdge")?;
        other
            .get_entity()
            .set_pos(f.pos.to_centered_f64().add_raw(16.0, 0.0, 0.0));
        assert_eq!(
            WardenSpawnTracker::try_warn(&f.world, &f.pos, &f.player),
            Some(1)
        );
        assert_eq!(
            other
                .warden_spawn_tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .to_nbt()
                .get_int("warning_level"),
            Some(0)
        );
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn warnings_exclude_dead_players_on_cooldown() -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::mob::warden_spawn_tracker::WardenSpawnTracker;
        let f = Fixture::new().await?;
        let (other, _peer) = test_support::java_sound_recipient(&f.server, &f.world, "Bystander")?;
        other
            .get_entity()
            .set_pos(f.pos.to_centered_f64().add_raw(17.0, 0.0, 0.0));
        assert_eq!(
            WardenSpawnTracker::try_warn(&f.world, &f.pos, &f.player),
            Some(1)
        );
        f.player.living_entity.set_health(0.0);
        other.get_entity().set_pos(f.pos.to_centered_f64());
        assert_eq!(
            WardenSpawnTracker::try_warn(&f.world, &f.pos, &other),
            Some(1)
        );
        f.world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn shrieker_placement_only_waterlogs_in_source_water()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::{BlockIsReplacing, BlockPlaceContext, OnPlaceArgs};
        use pumpkin_data::BlockDirection;
        use pumpkin_data::block_properties::WaterLikeProperties;
        let f = Fixture::new().await?;
        let server = f.world.server.upgrade().ok_or("Server stopped")?;
        let place_context = BlockPlaceContext {
            clicked_pos: f.pos,
            clicked_face: BlockDirection::Up,
            cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        };
        for level in [0, 3, 8] {
            f.world.set_block_state(
                &f.pos,
                WaterLikeProperties { level }.to_state_id(&Block::WATER),
                BlockFlags::UPDATE_KNOWN_SHAPE,
            );
            let state = SculkShriekerBlock.on_place(OnPlaceArgs {
                server: &server,
                world: &f.world,
                block: &Block::SCULK_SHRIEKER,
                position: &f.pos,
                direction: BlockDirection::Up,
                player: &f.player,
                replacing: BlockIsReplacing::Water(level),
                place_context: &place_context,
            });
            assert_eq!(
                SculkShriekerLikeProperties::from_state_id(state).waterlogged,
                level == 0,
                "Unexpected waterlogging at water level {level}"
            );
        }
        f.world.level.shutdown().await;
        Ok(())
    }
}
