use super::*;
use crate::entity::{ai::test_support, passive::cow::CowEntity};
use crate::{
    plugin::{
        BoxFuture, EventRwHandler,
        api::events::{
            EventPriority,
            entity::{
                entity_damage::EntityDamageEvent, entity_pose_change::EntityPoseChangeEvent,
                entity_spawn::EntitySpawnEvent,
            },
        },
        server::packet::PacketSentEvent,
    },
    server::Server,
};
use pumpkin_data::environment_attribute::Activity;
use pumpkin_nbt::tag::NbtTag;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn warden(world: &Arc<World>) -> Arc<WardenEntity> {
    WardenEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.0, 64.0, 0.0),
        &EntityType::WARDEN,
    ))
}

fn cow(world: &Arc<World>, x: f64) -> Arc<dyn EntityBase> {
    CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(x, 64.0, 0.0),
        &EntityType::COW,
    ))
}

#[tokio::test]
async fn triggered_spawn_pairs_underground_and_replays_emergence_after_reload() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let body = warden(&world);
    body.finalize_spawn(&world, EntitySpawnReason::Triggered, None);
    assert_eq!(body.get_entity().create_spawn_packet().data.0, 1);
    assert_eq!(body.get_entity().height(), 1.0);
    assert!(body.is_invulnerable_to(&DamageType::MOB_ATTACK, None, None));
    assert!(!body.is_invulnerable_to(&DamageType::GENERIC_KILL, None, None));
    let mut saved = NbtCompound::new();
    body.write_custom_nbt(&mut saved);
    let loaded = warden(&world);
    loaded.read_custom_nbt(&saved);
    assert_eq!(loaded.java_spawn_data().0, 0);
    loaded.mob_entity.with_brain(loaded.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::DIG_COOLDOWN.id()),
            Some(1200)
        );
        ai::update_activity(brain);
        assert!(brain.is_active(Activity::Emerge));
    });
    loaded.custom_server_ai_step(loaded.as_ref());
    assert_eq!(loaded.java_spawn_data().0, 1);
    assert_eq!(loaded.get_entity().height(), 1.0);
    loaded.mob_entity.refresh_brain(loaded.as_ref());
    assert_eq!(loaded.java_spawn_data().0, 0);
    assert_eq!(loaded.get_entity().height(), EntityType::WARDEN.height());
    Ok(())
}

#[tokio::test]
async fn saved_suspect_is_merged_after_the_live_anger_cap_and_decays_once() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let body = warden(&world);
    let suspect = cow(&world, 3.0);
    body.increase_anger(&suspect, 140, false);
    let mut saved = NbtCompound::new();
    body.write_custom_nbt(&mut saved);
    let restored = warden(&world);
    restored.read_custom_nbt(&saved);
    assert_eq!(restored.active_anger(), 0);
    restored.increase_anger(&suspect, 35, false);
    assert_eq!(restored.active_anger(), 175);
    restored.anger().tick(&restored);
    assert_eq!(restored.active_anger(), 174);
    restored.increase_anger(&suspect, 35, false);
    assert_eq!(restored.active_anger(), 150);

    let mut bad = NbtCompound::new();
    bad.put_uuid("uuid", uuid::Uuid::nil());
    bad.put_int("anger", -1);
    let mut anger = saved.get_compound("anger").ok_or("missing anger")?.clone();
    let mut pairs = anger
        .get_list("suspects")
        .ok_or("missing suspects")?
        .to_vec();
    pairs.push(NbtTag::Compound(bad));
    anger.put_list("suspects", pairs);
    saved.put_compound("anger", anger);
    restored.read_custom_nbt(&saved);
    restored.increase_anger(&suspect, 35, false);
    assert_eq!(restored.active_anger(), 35);
    Ok(())
}

#[tokio::test]
async fn angry_warden_keeps_an_unreachable_target_until_it_becomes_invalid() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let body = warden(&world);
    let target = cow(&world, 16.0);
    world.add_entity_silent(target.clone());
    body.finalize_spawn(&world, EntitySpawnReason::Command, None);
    body.increase_anger(&target, 100, false);
    body.set_attack_target(target.clone());
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        brain.set(
            types::CANT_REACH_WALK_TARGET_SINCE,
            world.get_world_age() - 201,
        );
        ai::update_activity(brain);
        assert!(brain.is_active(Activity::Fight));
    });
    body.custom_server_ai_step(body.as_ref());
    assert!(
        body.mob_entity
            .stored_target()
            .is_some_and(|t| Arc::ptr_eq(&t, &target))
    );
    target
        .get_entity()
        .invulnerable
        .store(true, Ordering::Relaxed);
    body.custom_server_ai_step(body.as_ref());
    assert!(body.mob_entity.stored_target().is_none());
    assert_eq!(body.active_anger(), 0);
    Ok(())
}

#[tokio::test]
async fn bedrock_pairing_tracks_pose_and_the_last_synchronized_heartbeat() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let body = warden(&world);
    let entity = body.get_entity();
    let interval = || {
        let data = body.mob_bedrock_spawn_metadata()?;
        match data.0.get(&key::HEARTBEAT_INTERVAL_TICKS)? {
            MetadataValue::Int(ticks) => Some(*ticks),
            _ => None,
        }
    };
    let flags = || entity.bedrock_flags_two.load(Ordering::Relaxed);
    let mask = |flag: u32| 1i64 << (flag - 64);
    entity.set_pose(EntityPose::Emerging);
    assert_ne!(flags() & mask(flag::EMERGING), 0);
    entity.set_pose(EntityPose::Sniffing);
    assert_eq!(flags() & mask(flag::EMERGING), 0);
    assert_ne!(flags() & mask(flag::SNIFFING), 0);
    entity.set_pose(EntityPose::Standing);
    assert_eq!(flags() & mask(flag::SNIFFING), 0);
    let suspect = cow(&world, 4.0);
    body.increase_anger(&suspect, 40, false);
    assert_eq!(interval(), Some(40));
    body.sync_anger();
    assert_eq!(interval(), Some(25));
    body.increase_anger(&suspect, 40, false);
    body.sync_anger();
    assert_eq!(interval(), Some(10));
    assert_ne!(
        entity.bedrock_flags.load(Ordering::Relaxed) & (1 << flag::ANGRY),
        0
    );
    body.read_custom_nbt(&NbtCompound::new());
    assert_eq!(interval(), Some(40));
    assert_eq!(
        entity.bedrock_flags.load(Ordering::Relaxed) & (1 << flag::ANGRY),
        0
    );
    Ok(())
}

#[tokio::test]
async fn rejected_hits_provoke_only_an_active_warden() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let body = warden(&world);
    let attacker = cow(&world, 6.0);
    world.add_entity_silent(attacker.clone());
    body.get_entity()
        .invulnerable
        .store(true, Ordering::Relaxed);
    let hit = || {
        body.damage_with_context(
            body.as_ref(),
            2.0,
            DamageType::MOB_ATTACK,
            None,
            Some(attacker.as_ref()),
            Some(attacker.as_ref()),
        )
    };
    body.mob_entity.set_no_ai(true);
    assert!(!hit());
    assert_eq!(body.active_anger(), 0);
    body.mob_entity.set_no_ai(false);
    body.get_entity().set_pose(EntityPose::Emerging);
    assert!(!hit());
    assert_eq!(body.active_anger(), 0);
    body.get_entity().set_pose(EntityPose::Standing);
    assert!(!hit());
    assert_eq!(body.active_anger(), 100);
    assert!(
        body.mob_entity
            .stored_target()
            .is_some_and(|target| Arc::ptr_eq(&target, &attacker))
    );
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::SONIC_BOOM_COOLDOWN.id()),
            Some(200)
        );
    });
    Ok(())
}

#[tokio::test]
async fn mob_policies_distinguish_underground_wardens_from_other_mobs() -> TestResult {
    use crate::world::{BlockInteraction, Explosion};
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let explosion = Explosion::new(1.0, Vector3::default(), BlockInteraction::Keep);
    let other = cow(&world, 1.0);
    assert!(!other.ignore_explosion(&explosion, &world));
    assert!(!other.dampens_vibrations());
    let body = warden(&world);
    let mob: &dyn EntityBase = body.as_ref();
    for pose in [
        EntityPose::Standing,
        EntityPose::Emerging,
        EntityPose::Digging,
    ] {
        body.get_entity().set_pose(pose);
        assert!(mob.dampens_vibrations());
        assert_eq!(
            mob.ignore_explosion(&explosion, &world),
            pose != EntityPose::Standing
        );
    }
    Ok(())
}

#[tokio::test]
async fn ground_takes_priority_over_water_when_digging() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    for (ground, water) in [(false, false), (true, true), (true, false), (false, true)] {
        let body = warden(&world);
        let entity = body.get_entity();
        entity.on_ground.store(ground, Ordering::Relaxed);
        entity.touching_water.store(water, Ordering::Relaxed);
        body.mob_entity
            .with_brain(body.as_ref(), |brain| ai::update_activity(brain));
        body.custom_server_ai_step(body.as_ref());
        assert_eq!(entity.pose.load() == EntityPose::Digging, ground);
        assert_eq!(entity.is_removed(), water && !ground);
        if ground {
            assert!(!body.is_pushable());
            assert!(body.dampens_vibrations());
            body.mob_entity.refresh_brain(body.as_ref());
            assert!(entity.is_removed());
        }
    }
    Ok(())
}

#[tokio::test]
async fn angry_players_outrank_mobs_and_interrupt_non_player_attacks() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Suspect")?;
    let player: Arc<dyn EntityBase> = player;
    let body = warden(&world);
    let mob = cow(&world, 5.0);
    world.add_entity_silent(mob.clone());
    body.increase_anger(&mob, 100, false);
    body.set_attack_target(mob.clone());
    body.increase_anger(&player, 79, false);
    assert_eq!(body.active_anger(), 100);
    assert!(body.mob_entity.stored_target().is_some());
    body.increase_anger(&player, 21, false);
    assert!(body.mob_entity.stored_target().is_none());
    assert!(
        body.anger()
            .active_entity(&body)
            .is_some_and(|target| Arc::ptr_eq(&target, &player))
    );
    body.anger().tick(&body);
    assert_eq!(body.active_anger(), 99);
    body.set_attack_target(cow(&world, 1.0));
    assert_eq!(body.active_anger(), 0);
    Ok(())
}

#[tokio::test]
async fn missed_sonic_boom_consumes_its_shot_and_interruption_sets_cooldown() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let body = warden(&world);
    let target = cow(&world, 15.0);
    world.add_entity_silent(target.clone());
    body.finalize_spawn(&world, EntitySpawnReason::Command, None);
    body.increase_anger(&target, 100, false);
    body.set_attack_target(target.clone());
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        brain.erase(types::SONIC_BOOM_COOLDOWN.id());
        ai::update_activity(brain);
    });
    let entity = target.get_entity();
    let health = &target
        .get_living_entity()
        .ok_or("cow must be alive")?
        .health;
    let initial = health.load();
    let charge = || {
        body.get_entity().bedrock_flags_two.load(Ordering::Relaxed) & (1 << (flag::SONIC_BOOM - 64))
            != 0
    };
    body.custom_server_ai_step(body.as_ref());
    assert!(!charge());
    entity.set_pos(Vector3::new(8.0, 84.0, 0.0));
    body.custom_server_ai_step(body.as_ref());
    assert!(!charge());
    entity.set_pos(Vector3::new(8.0, 64.0, 0.0));
    body.custom_server_ai_step(body.as_ref());
    assert!(charge());
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::SONIC_BOOM_SOUND_DELAY.id()),
            Some(34)
        );
        brain.erase(types::SONIC_BOOM_SOUND_DELAY.id());
    });
    entity.set_pos(Vector3::new(15.0, 64.0, 0.0));
    body.custom_server_ai_step(body.as_ref());
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::SONIC_BOOM_SOUND_COOLDOWN.id()),
            Some(26)
        );
    });
    entity.set_pos(Vector3::new(8.0, 64.0, 0.0));
    body.custom_server_ai_step(body.as_ref());
    assert_eq!(health.load(), initial);
    body.mob_entity.refresh_brain(body.as_ref());
    assert!(!charge());
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::SONIC_BOOM_COOLDOWN.id()),
            Some(40)
        );
    });
    Ok(())
}

#[derive(Default)]
struct SpawnOrder {
    emerging: AtomicI32,
    spawning: AtomicI32,
}
impl EventRwHandler<EntityPoseChangeEvent> for SpawnOrder {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityPoseChangeEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.pose == (EntityPose::Emerging as u8).to_string() {
                self.emerging.store(event.entity_id, Ordering::Relaxed);
            }
        })
    }
}
impl EventRwHandler<EntitySpawnEvent> for SpawnOrder {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_type == EntityType::WARDEN.id.to_string() {
                self.spawning
                    .store(self.emerging.load(Ordering::Relaxed), Ordering::Relaxed);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fourth_warning_requires_space_for_the_standing_warden() -> TestResult {
    use crate::{
        block::{
            BlockBehaviour, OnScheduledTickArgs, blocks::sculk::sculk_shrieker::SculkShriekerBlock,
        },
        entity::mob::warden_spawn_tracker::WardenSpawnTracker,
    };
    use pumpkin_data::{
        Block, block_properties::SculkShriekerLikeProperties, dimension::Dimension,
    };
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    let order = Arc::new(SpawnOrder::default());
    server
        .plugin_manager
        .register_blocking::<EntityPoseChangeEvent, _>(order.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(order.clone(), EventPriority::Normal, None);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Warning")?;
    player
        .get_entity()
        .set_pos(pos.to_centered_f64().add_raw(7.0, 0.0, 0.0));
    let block = &Block::SCULK_SHRIEKER;
    let mut props = SculkShriekerLikeProperties::default(block);
    props.can_summon = true;
    world.set_block_state(&pos, props.to_state_id(block), BlockFlags::NOTIFY_ALL);
    for obstructed in [true, false] {
        for x in -5..=5 {
            for z in -5..=5 {
                world.set_block_state(
                    &pos.add(x, -1, z),
                    Block::STONE.default_state.id,
                    BlockFlags::FORCE_STATE,
                );
                for y in 2..=7 {
                    let ceiling = if obstructed {
                        &Block::STONE
                    } else {
                        &Block::AIR
                    };
                    world.set_block_state(
                        &pos.add(x, y, z),
                        ceiling.default_state.id,
                        BlockFlags::FORCE_STATE,
                    );
                }
            }
        }
        let mut warning = NbtCompound::new();
        warning.put_int("warning_level", 3);
        *player
            .warden_spawn_tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            WardenSpawnTracker::from_nbt(&warning);
        SculkShriekerBlock::try_shriek(&world, &pos, &player);
        assert!(
            SculkShriekerLikeProperties::from_state_id(world.get_block_state(&pos).id).shrieking
        );
        SculkShriekerBlock.on_scheduled_tick(OnScheduledTickArgs {
            world: &world,
            block,
            position: &pos,
        });
        let entities = world.entities.load();
        let mut wardens = entities
            .iter()
            .filter(|entity| entity.get_entity().entity_type == &EntityType::WARDEN);
        if !obstructed {
            let summoned = wardens.next().ok_or("missing Warden")?;
            assert_eq!(
                order.spawning.load(Ordering::Relaxed),
                summoned.get_entity().entity_id
            );
            assert_eq!(summoned.get_entity().pose.load(), EntityPose::Emerging);
            assert_eq!(summoned.java_spawn_data().0, 1);
        }
        assert!(wardens.next().is_none());
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_observer_receives_attack_event_for_the_warden() -> TestResult {
    use pumpkin_data::packet::{CURRENT_MC_VERSION, clientbound::play::ENTITY_EVENT};
    use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "Observer")?;
    let body = warden(&world);
    let entity = body.get_entity();
    assert!(world.add_entity_silent(body.clone()));
    world
        .entity_tracker
        .get_tracked_entity(entity.entity_id)
        .ok_or("missing Warden tracker")?
        .add_pairing(&player);
    let target = cow(&world, 1.0);
    body.do_hurt_target(target.as_ref());
    let client = player.client.java().ok_or("missing Java client")?;
    assert!(client.try_send_packet(&CKeepAlive::new(4123)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let packets =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 4123)
            .await?;
    let mut expected = entity.entity_id.to_be_bytes().to_vec();
    expected.push(4);
    assert_eq!(
        packets
            .iter()
            .filter(|packet| packet.id == ENTITY_EVENT.0
                && packet.payload.as_ref() == expected.as_slice())
            .count(),
        1
    );
    world.level.shutdown().await;
    Ok(())
}

fn advance_listener(body: &WardenEntity, world: &World) {
    world
        .level_time
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .world_age += 1;
    body.tick_listener();
}

#[tokio::test]
async fn breaking_a_painting_angers_the_warden_at_the_actual_attacker() -> TestResult {
    use crate::entity::decoration::painting::PaintingEntity;
    use pumpkin_world::chunk::ChunkData;
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    let body = warden(&world);
    body.get_entity().set_pos(pos.to_centered_f64());
    let attacker = cow(&world, 8.0);
    attacker
        .get_entity()
        .set_pos(pos.add(4, 0, 0).to_centered_f64());
    let painting = Arc::new(PaintingEntity::new(Entity::new(
        world.clone(),
        pos.add(3, 2, 0).to_centered_f64(),
        &EntityType::PAINTING,
    )));
    assert!(world.add_entity_silent(body.clone()));
    assert!(world.add_entity_silent(attacker.clone()));
    assert!(world.add_entity_silent(painting.clone()));
    assert!(painting.damage_with_context(
        painting.as_ref(),
        1.0,
        DamageType::MOB_ATTACK,
        None,
        Some(attacker.as_ref()),
        Some(attacker.as_ref())
    ));
    assert!(painting.get_entity().is_removed());
    for _ in 0..2 {
        advance_listener(&body, &world);
        assert_eq!(body.active_anger(), 0);
    }
    advance_listener(&body, &world);
    assert_eq!(body.anger().active_anger(Some(attacker.as_ref())), 35);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::VIBRATION_COOLDOWN.id()),
            Some(40)
        );
        assert_eq!(
            brain.get(types::DISTURBANCE_LOCATION),
            Some(&pos.add(3, 2, 0))
        );
    });
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restored_vibration_retries_particle_once_and_delivers_after_pose_change() -> TestResult {
    use crate::world::game_event::{GameEventContext, GameEventListener};
    use pumpkin_data::{
        dimension::Dimension,
        game_event::GameEvent,
        packet::{CURRENT_MC_VERSION, clientbound::play::LEVEL_PARTICLES},
    };
    use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};
    use pumpkin_world::chunk::ChunkData;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    test_support::load_entities(&world, pos.chunk_position());
    let body = warden(&world);
    body.get_entity().set_pos(pos.to_centered_f64());
    let source = cow(&world, 8.0);
    source
        .get_entity()
        .set_pos(pos.add(6, 0, 0).to_centered_f64());
    assert!(world.add_entity_silent(source.clone()));
    assert!(world.add_entity_silent(body.clone()));
    let destination = body.listener_position();
    world.emit_game_event_with_context(
        GameEvent::Step.name(),
        destination.add_raw(6.0, 0.0, 0.0),
        &GameEventContext::from_source(Some(&source), None),
    );
    advance_listener(&body, &world);
    let mut saved = NbtCompound::new();
    body.write_custom_nbt(&mut saved);
    assert_eq!(
        saved
            .get_compound("listener")
            .and_then(|n| n.get_int("event_delay")),
        Some(5)
    );
    body.read_custom_nbt(&saved);
    body.get_entity().set_pose(EntityPose::Emerging);
    assert_eq!(body.listener_position(), destination);
    advance_listener(&body, &world);
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "Recipient")?;
    player.get_entity().set_pos(pos.to_centered_f64());
    for _ in 0..3 {
        advance_listener(&body, &world);
        assert_eq!(body.active_anger(), 0);
    }
    advance_listener(&body, &world);
    advance_listener(&body, &world);
    assert_eq!(body.active_anger(), 35);
    assert!(
        player
            .client
            .java()
            .ok_or("missing client")?
            .try_send_packet(&CKeepAlive::new(61))
    );
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let packets =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 61)
            .await?;
    assert_eq!(
        packets
            .iter()
            .filter(|packet| packet.id == LEVEL_PARTICLES.0)
            .count(),
        1
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn distant_projectile_primes_the_next_shot_after_the_projectile_disappears() -> TestResult {
    use crate::{
        entity::projectile::snowball::SnowballEntity,
        world::game_event::{GameEventContext, GameEventListener},
    };
    use pumpkin_data::game_event::GameEvent;
    use pumpkin_world::chunk::ChunkData;
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    let body = warden(&world);
    body.get_entity().set_pos(pos.to_centered_f64());
    let owner = cow(&world, 40.0);
    assert!(world.add_entity_silent(owner.clone()));
    assert!(world.add_entity_silent(body.clone()));
    let origin = body.listener_position().add_raw(1.0, 0.0, 0.0);
    let shoot = || {
        let ball: Arc<dyn EntityBase> = Arc::new(SnowballEntity::new_shot(
            Entity::new(world.clone(), origin, &EntityType::SNOWBALL),
            owner.get_entity(),
        ));
        assert!(world.add_entity_silent(ball.clone()));
        world.emit_game_event_with_context(
            GameEvent::ProjectileLand.name(),
            origin,
            &GameEventContext::from_source(Some(&ball), None),
        );
        world.remove_entity(ball.as_ref());
    };
    shoot();
    let mut saved = NbtCompound::new();
    body.write_custom_nbt(&mut saved);
    body.read_custom_nbt(&saved);
    advance_listener(&body, &world);
    assert_eq!(body.active_anger(), 0);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::RECENT_PROJECTILE.id()),
            Some(100)
        );
        assert_eq!(
            brain.time_until_expiry(types::VIBRATION_COOLDOWN.id()),
            Some(40)
        );
    });
    owner
        .get_entity()
        .set_pos(pos.add(4, 0, 0).to_centered_f64());
    shoot();
    advance_listener(&body, &world);
    assert_eq!(body.active_anger(), 0);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        brain.erase(types::VIBRATION_COOLDOWN.id());
    });
    shoot();
    advance_listener(&body, &world);
    assert_eq!(body.active_anger(), 35);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.get(types::DISTURBANCE_LOCATION),
            Some(&pos.add(4, 0, 0))
        );
    });
    Ok(())
}

async fn sonic_packets(player: &crate::entity::player::Player) -> usize {
    use pumpkin_protocol::{
        Packet, bedrock::client::level_event::CSonicExplosion, codec::var_uint::VarUInt,
        serial::PacketRead,
    };
    let client = player.client.bedrock().unwrap();
    let packets = crate::net::bedrock::nethernet::test_packets(client).await;
    client.clear_player();
    packets
        .iter()
        .filter(|packet| {
            let mut payload = packet.as_ref();
            VarUInt::read(&mut payload).unwrap().0 as i32 == CSonicExplosion::PACKET_ID
                && VarInt::read(&mut payload).unwrap().0 == 2039
        })
        .count()
}

struct MoveOnBoom(Arc<dyn EntityBase>);
impl EventRwHandler<crate::plugin::server::packet::PacketSentEvent> for MoveOnBoom {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut crate::plugin::server::packet::PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{
            Packet, bedrock::client::level_event::CSonicExplosion, serial::PacketRead,
        };
        Box::pin(async move {
            if event.packet_id == CSonicExplosion::PACKET_ID
                && VarInt::read(&mut event.payload.as_ref()).is_ok_and(|id| id.0 == 2039)
            {
                self.0.get_entity().set_pos(Vector3::new(16.0, 64.0, 0.0));
            }
        })
    }
}

struct ResistOnHit(Arc<dyn EntityBase>);
impl EventRwHandler<EntityDamageEvent> for ResistOnHit {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityDamageEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.0.get_entity().entity_id
                && event.damage_type == DamageType::SONIC_BOOM
                && let Some(living) = self.0.get_living_entity()
            {
                living.set_attribute_base(
                    &pumpkin_data::attributes::Attributes::KNOCKBACK_RESISTANCE,
                    0.5,
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sonic_boom_uses_scaled_chest_and_post_damage_resistance() -> TestResult {
    check_sonic_boom(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sonic_boom_rechecks_range_after_particle_observers() -> TestResult {
    check_sonic_boom(true).await
}

async fn check_sonic_boom(move_target: bool) -> TestResult {
    use pumpkin_data::attributes::Attributes;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let near = bedrock_viewer(&server, &world, 1).await?;
    let high = bedrock_viewer(&server, &world, 2).await?;
    for (viewer, y) in [(&near, 64.0), (&high, 115.0)] {
        viewer.get_entity().set_pos(Vector3::new(4.5, y, 0.5));
        viewer
            .watched_section
            .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
                viewer.get_entity().chunk_pos.load(),
                std::num::NonZeroU8::new(8).unwrap(),
            ));
        world.add_player(viewer)?;
    }
    let body = warden(&world);
    let target = cow(&world, 8.0);
    let living = target.get_living_entity().ok_or("cow must be alive")?;
    living.set_attribute_base(&Attributes::MAX_HEALTH, 30.0);
    living.set_health(30.0);
    if move_target {
        server.plugin_manager.register_blocking(
            Arc::new(MoveOnBoom(target.clone())),
            EventPriority::Normal,
            None,
        );
    }
    server.plugin_manager.register_blocking(
        Arc::new(ResistOnHit(target.clone())),
        EventPriority::Normal,
        None,
    );
    assert_eq!(
        living.get_attribute_value(&Attributes::KNOCKBACK_RESISTANCE),
        0.0
    );
    body.get_entity().scale.store(2.0);
    world.add_entity_silent(target.clone());
    body.finalize_spawn(&world, EntitySpawnReason::Command, None);
    body.increase_anger(&target, 100, false);
    body.set_attack_target(target.clone());
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        brain.erase(types::SONIC_BOOM_COOLDOWN.id());
        ai::update_activity(brain);
    });
    body.custom_server_ai_step(body.as_ref());
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::SONIC_BOOM_SOUND_DELAY.id()),
            Some(34)
        );
    });
    for time in 1..=35 {
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = time;
        body.get_entity()
            .tick_count
            .store(time as i32, Ordering::Relaxed);
        assert_eq!(living.health.load(), 30.0);
        body.custom_server_ai_step(body.as_ref());
    }
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::SONIC_BOOM_SOUND_COOLDOWN.id()),
            Some(26)
        );
    });
    if move_target {
        assert_eq!(target.get_entity().pos.load().x, 16.0);
        assert_eq!(living.health.load(), 30.0);
        assert_eq!(target.get_entity().velocity.load(), Vector3::default());
        server.shutdown().await;
        return Ok(());
    }
    assert_eq!(living.health.load(), 20.0);
    let source = body.get_entity().pos.load().add_raw(
        0.0,
        EntityType::WARDEN_CHEST_ATTACHMENT[1] * 2.0,
        0.0,
    );
    let direction = (target.get_eye_pos() - source).normalize();
    let push = target.get_entity().velocity.load();
    // LivingEntity applies its ordinary hit impulse before SonicBoom pushes.
    let hit = f64::from(0.4f32) * 0.5;
    assert!(
        (push.x - hit - direction.x * 1.25).abs() < 1.0e-6,
        "{push:?}"
    );
    assert!((push.y - direction.y * 0.25).abs() < 1.0e-6, "{push:?}");
    assert_eq!(push.z, 0.0);
    assert!(sonic_packets(&near).await > 0);
    assert_eq!(sonic_packets(&high).await, 0);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anger_callback_can_save_and_veto_a_player_switch() -> TestResult {
    use crate::{
        plugin::{BoxFuture, EventRwHandler, api::events::EventPriority},
        server::Server,
    };
    struct ProtectPlayer(Arc<WardenEntity>, AtomicI32);
    impl EventRwHandler<WardenAngerChangeEvent> for ProtectPlayer {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut WardenAngerChangeEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let mut nbt = NbtCompound::new();
                self.1.fetch_add(1, Ordering::Relaxed);
                self.0.write_custom_nbt(&mut nbt);
                assert!(nbt.get_compound("anger").is_some());
                assert_eq!((event.old_anger, event.new_anger), (0, 100));
                event.cancelled = true;
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Protected")?;
    let body = warden(&world);
    let original = cow(&world, 5.0);
    world.add_entity_silent(original.clone());
    body.increase_anger(&original, 90, false);
    body.set_attack_target(original.clone());
    let hook = Arc::new(ProtectPlayer(body.clone(), AtomicI32::new(0)));
    server
        .plugin_manager
        .register_blocking(hook.clone(), EventPriority::Normal, None);
    body.post_damage_with_context(
        DamageType::PLAYER_ATTACK,
        Some(player.as_ref()),
        Some(player.as_ref()),
    );
    assert_eq!(hook.1.load(Ordering::Relaxed), 1);
    assert_eq!(body.anger().active_anger(Some(player.as_ref())), 0);
    assert!(
        body.mob_entity
            .stored_target()
            .is_some_and(|target| Arc::ptr_eq(&target, &original))
    );
    server.shutdown().await;
    Ok(())
}

struct PoseVeto {
    pose: EntityPose,
    attempts: AtomicI32,
    limit: AtomicI32,
}
impl EventRwHandler<EntityPoseChangeEvent> for PoseVeto {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityPoseChangeEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.pose == (self.pose as u8).to_string() {
                event.cancelled = self.attempts.fetch_add(1, Ordering::Relaxed)
                    < self.limit.load(Ordering::Relaxed);
            }
        })
    }
}

fn check_emergence_exit(world: &World, body: &WardenEntity, veto: &PoseVeto, limit: i32) {
    for tick in 1..=175 {
        world.level_time.lock().unwrap().world_age += 1;
        if tick == 161 && limit == i32::MAX {
            veto.limit.store(0, Ordering::Relaxed);
        }
        assert!(body.prepare_mob_tick());
        body.custom_server_ai_step(body);
        // Normal stop at 135, then attempts at 145, 155 and 165 if vetoed.
        let retries = limit.min(3);
        let attempts = if tick < 135 {
            0
        } else {
            1 + ((tick - 135) / 10).min(retries)
        };
        assert_eq!(
            veto.attempts.load(Ordering::Relaxed),
            attempts,
            "tick {tick}"
        );
        let emerging = tick < 135 + retries * 10;
        assert_eq!(
            body.get_entity().pose.load(),
            if emerging {
                EntityPose::Emerging
            } else {
                EntityPose::Standing
            }
        );
        assert_eq!(body.java_spawn_data().0, i32::from(emerging));
        assert_eq!(
            body.get_entity().height(),
            if emerging {
                1.0
            } else {
                EntityType::WARDEN.height()
            }
        );
        assert_eq!(
            body.is_invulnerable_to(&DamageType::MOB_ATTACK, None, None),
            emerging
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vetoed_pose_exits_retry_without_restarting_the_animation() -> TestResult {
    use pumpkin_data::packet::{CURRENT_MC_VERSION, clientbound::play::SOUND};
    use pumpkin_protocol::{
        java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder},
        ser::NetworkReadExt,
    };

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "Emergence")?;
    // A nearby attackable player can start sniffing instead of returning to Standing.
    player.gamemode.store(pumpkin_util::GameMode::Spectator);
    player.get_entity().set_pos(Vector3::new(5.0, 64.0, 0.0));
    let client = player.client.java().ok_or("missing client")?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let veto = Arc::new(PoseVeto {
        pose: EntityPose::Standing,
        attempts: 0.into(),
        limit: 0.into(),
    });
    server
        .plugin_manager
        .register_blocking(veto.clone(), EventPriority::Normal, None);
    for limit in [0, 1, i32::MAX] {
        veto.attempts.store(0, Ordering::Relaxed);
        veto.limit.store(limit, Ordering::Relaxed);
        let body = warden(&world);
        body.emerge();
        body.mob_entity
            .with_brain(body.as_ref(), |brain| ai::update_activity(brain));
        body.custom_server_ai_step(body.as_ref());
        check_emergence_exit(&world, &body, &veto, limit);
        let marker = i64::from(limit);
        assert!(client.try_send_packet(&CKeepAlive::new(marker)));
        let packets = test_support::read_java_packets_through_marker(
            &mut decoder,
            CURRENT_MC_VERSION,
            marker,
        )
        .await?;
        assert_eq!(
            packets
                .iter()
                .filter(|p| p.id == SOUND.0
                    && p.payload
                        .as_ref()
                        .get_var_int()
                        .is_ok_and(|id| id.0 == Sound::EntityWardenEmerge as i32 + 1))
                .count(),
            1
        );
    }
    // A Brain refresh also stops the running behavior. The regular exit
    // check must survive the replacement until a new behavior takes over.
    veto.attempts.store(0, Ordering::Relaxed);
    veto.limit.store(1, Ordering::Relaxed);
    let interrupted = warden(&world);
    interrupted.emerge();
    interrupted
        .mob_entity
        .with_brain(interrupted.as_ref(), |brain| ai::update_activity(brain));
    interrupted.custom_server_ai_step(interrupted.as_ref());
    interrupted.mob_entity.refresh_brain(interrupted.as_ref());
    for tick in 1..=10 {
        assert!(interrupted.prepare_mob_tick());
        assert_eq!(interrupted.java_spawn_data().0, i32::from(tick < 10));
    }
    let sniffing = warden(&world);
    veto.attempts.store(0, Ordering::Relaxed);
    assert!(sniffing.change_pose(EntityPose::Sniffing));
    assert!(!sniffing.change_pose(EntityPose::Standing));
    for tick in 1..=10 {
        assert!(sniffing.prepare_mob_tick());
        assert_eq!(
            sniffing.get_entity().pose.load() == EntityPose::Standing,
            tick == 10
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vetoed_emergence_entry_keeps_the_initial_dig_cooldown() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    server.plugin_manager.register_blocking(
        Arc::new(PoseVeto {
            pose: EntityPose::Emerging,
            attempts: 0.into(),
            limit: 1.into(),
        }),
        EventPriority::Normal,
        None,
    );
    let standing = warden(&world);
    standing.finalize_spawn(&world, EntitySpawnReason::Triggered, None);
    assert_eq!(standing.java_spawn_data().0, 0);
    standing.mob_entity.with_brain(standing.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::DIG_COOLDOWN.id()),
            Some(1200)
        );
        assert!(!brain.has_memory_value(types::IS_EMERGING.id()));
        ai::update_activity(brain);
        assert!(!brain.is_active(Activity::Dig));
    });
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn item_splash_does_not_prime_a_projectile_and_callback_save_recovers_the_first_shot()
-> TestResult {
    use crate::{
        entity::{item::ItemEntity, projectile::snowball::SnowballEntity},
        plugin::{BoxFuture, EventRwHandler, api::events::EventPriority},
        server::Server,
        world::game_event::{GameEventContext, GameEventListener},
    };
    use pumpkin_data::game_event::GameEvent;
    use pumpkin_world::chunk::ChunkData;
    struct SaveOnAnger {
        body: Arc<WardenEntity>,
        snapshot: std::sync::OnceLock<NbtCompound>,
    }
    impl EventRwHandler<WardenAngerChangeEvent> for SaveOnAnger {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut WardenAngerChangeEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.snapshot.get_or_init(|| {
                    let mut nbt = NbtCompound::new();
                    self.body.write_custom_nbt(&mut nbt);
                    nbt
                });
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    let body = warden(&world);
    body.get_entity().set_pos(pos.to_centered_f64());
    let owner = cow(&world, 8.0);
    assert!(world.add_entity_silent(owner.clone()));
    assert!(world.add_entity_silent(body.clone()));
    let origin = body.listener_position().add_raw(1.0, 0.0, 0.0);
    let item = ItemEntity::new_empty(Entity::new(world.clone(), origin, &EntityType::ITEM));
    item.set_thrower(owner.get_entity().entity_uuid);
    let item: Arc<dyn EntityBase> = Arc::new(item);
    assert!(world.add_entity_silent(item.clone()));
    assert!(item.get_owner_entity().is_some());
    world.emit_game_event_with_context(
        GameEvent::Splash.name(),
        origin,
        &GameEventContext::from_source(Some(&item), None),
    );
    advance_listener(&body, &world);
    assert_eq!(body.active_anger(), 0);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert!(brain.has_memory_value(types::VIBRATION_COOLDOWN.id()));
        assert!(!brain.has_memory_value(types::RECENT_PROJECTILE.id()));
        brain.erase(types::VIBRATION_COOLDOWN.id());
    });
    let save = Arc::new(SaveOnAnger {
        body: body.clone(),
        snapshot: std::sync::OnceLock::new(),
    });
    server
        .plugin_manager
        .register_blocking(save.clone(), EventPriority::Normal, None);
    let ball: Arc<dyn EntityBase> = Arc::new(SnowballEntity::new_shot(
        Entity::new(world.clone(), origin, &EntityType::SNOWBALL),
        owner.get_entity(),
    ));
    assert!(world.add_entity_silent(ball.clone()));
    world.emit_game_event_with_context(
        GameEvent::ProjectileLand.name(),
        origin,
        &GameEventContext::from_source(Some(&ball), None),
    );
    advance_listener(&body, &world);
    assert_eq!(body.active_anger(), 10);
    world.remove_entity(ball.as_ref());
    let restored = warden(&world);
    restored.get_entity().set_pos(pos.to_centered_f64());
    restored.read_custom_nbt(save.snapshot.get().ok_or("missing vibration callback")?);
    advance_listener(&restored, &world);
    advance_listener(&restored, &world);
    assert_eq!(restored.active_anger(), 10);
    restored.mob_entity.with_brain(restored.as_ref(), |brain| {
        assert!(brain.has_memory_value(types::RECENT_PROJECTILE.id()));
        assert!(brain.has_memory_value(types::VIBRATION_COOLDOWN.id()));
    });
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn touch_anger_stops_at_the_cooldown_and_rechecks_brain_ownership() -> TestResult {
    use crate::{
        plugin::{BoxFuture, EventRwHandler, api::events::EventPriority},
        server::Server,
    };
    struct ReplaceBrain(Arc<WardenEntity>);
    impl EventRwHandler<WardenAngerChangeEvent> for ReplaceBrain {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut WardenAngerChangeEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let mut fresh = NbtCompound::new();
                fresh.put_compound("Brain", NbtCompound::new());
                self.0.read_custom_nbt(&fresh);
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let body = warden(&world);
    let target = cow(&world, 1.0);
    assert!(world.add_entity_silent(target.clone()));
    body.do_push(&target);
    body.do_push(&target);
    assert_eq!(body.active_anger(), 35);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::TOUCH_COOLDOWN.id()),
            Some(20)
        );
        assert_eq!(
            brain.get(types::DISTURBANCE_LOCATION),
            Some(&target.get_entity().block_pos.load())
        );
        brain.erase(types::TOUCH_COOLDOWN.id());
    });
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceBrain(body.clone())),
        EventPriority::Normal,
        None,
    );
    body.do_push(&target);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert!(!brain.has_memory_value(types::DISTURBANCE_LOCATION.id()));
    });
    body.post_damage_with_context(
        DamageType::MOB_ATTACK,
        Some(target.as_ref()),
        Some(target.as_ref()),
    );
    assert!(body.mob_entity.stored_target().is_none());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn sniff_leads_to_investigation_then_roar_delays_the_first_sonic_boom() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let body = warden(&world);
    let target = cow(&world, 5.0);
    assert!(world.add_entity_silent(target.clone()));
    body.finalize_spawn(&world, EntitySpawnReason::Command, None);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        brain.set(types::NEAREST_ATTACKABLE, target.clone());
        ai::update_activity(brain);
    });
    let tick = |time| {
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = time;
        body.get_entity()
            .tick_count
            .store(time as i32, Ordering::Relaxed);
        body.custom_server_ai_step(body.as_ref());
    };
    tick(1);
    assert_eq!(body.get_entity().pose.load(), EntityPose::Sniffing);
    tick(2);
    tick(86);
    assert_eq!(body.active_anger(), 0);
    tick(87);
    assert_eq!(body.active_anger(), 35);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert!(brain.is_active(Activity::Investigate));
        assert_eq!(
            brain.get(types::DISTURBANCE_LOCATION),
            Some(&target.get_entity().block_pos.load())
        );
    });
    body.increase_anger(&target, 45, false);
    tick(88);
    tick(89);
    assert_eq!(body.get_entity().pose.load(), EntityPose::Roaring);
    assert_eq!(body.active_anger(), 100);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::ROAR_SOUND_DELAY.id()),
            Some(25)
        );
    });
    for time in 90..=115 {
        tick(time);
    }
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert_eq!(
            brain.time_until_expiry(types::ROAR_SOUND_COOLDOWN.id()),
            Some(59)
        );
    });
    tick(173);
    assert!(body.mob_entity.stored_target().is_none());
    tick(174);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        assert!(
            brain
                .get(types::ATTACK_TARGET)
                .is_some_and(|entity| Arc::ptr_eq(entity, &target))
        );
        assert_eq!(
            brain.time_until_expiry(types::SONIC_BOOM_COOLDOWN.id()),
            Some(200)
        );
    });
    Ok(())
}

fn sonic_flag(mut payload: &[u8], id: i32) -> Option<bool> {
    use pumpkin_protocol::{
        codec::{var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
        serial::PacketRead,
    };
    if VarULong::read(&mut payload).ok()?.0 != id as u64 {
        return None;
    }
    for _ in 0..VarUInt::read(&mut payload).ok()?.0 {
        let field = VarUInt::read(&mut payload).ok()?.0;
        let kind = MetadataValue::Int64(0).type_id();
        if VarUInt::read(&mut payload).ok()?.0 != kind || u8::read(&mut payload).ok()? != kind as u8
        {
            return None;
        }
        let flags = VarLong::read(&mut payload).ok()?.0;
        if field == key::FLAGS_TWO {
            return Some(flags & (1 << (flag::SONIC_BOOM - 64)) != 0);
        }
    }
    None
}

async fn bedrock_viewer(
    server: &Arc<crate::server::Server>,
    world: &Arc<World>,
    id: u128,
) -> Result<Arc<crate::entity::player::Player>, Box<dyn std::error::Error>> {
    use crate::{
        entity::player::Player,
        net::{ClientPlatform, GameProfile, PlayerConfig, bedrock::nethernet::test_client},
    };
    use pumpkin_util::GameMode;
    let client = test_client(server).await?;
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::Bedrock(client.clone())),
        GameProfile {
            id: uuid::Uuid::from_u128(id),
            name: "Observer".to_owned(),
            properties: arc_swap::ArcSwap::default(),
            profile_actions: None,
        },
        PlayerConfig::default(),
        world,
        GameMode::Survival,
    ));
    client.set_player(player.clone());
    Ok(player)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_retries_rejected_metadata_and_removal_during_a_swing_stops_damage() -> TestResult {
    use crate::{
        plugin::{BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent},
        server::Server,
    };
    use pumpkin_protocol::{
        Packet,
        bedrock::{client::CSetActorData, server::SActorEvent},
    };
    use std::sync::atomic::AtomicUsize;

    struct Observer {
        body: Arc<WardenEntity>,
        updates: AtomicUsize,
    }

    impl EventRwHandler<PacketSentEvent> for Observer {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetActorData::PACKET_ID {
                    if let Some(charging) =
                        sonic_flag(&event.payload, self.body.get_entity().entity_id)
                    {
                        let attempt = self.updates.fetch_add(1, Ordering::Relaxed);
                        assert_eq!(charging, attempt < 3);
                        event.cancelled = attempt < 2;
                    }
                } else if event.packet_id == SActorEvent::PACKET_ID {
                    let world = self.body.get_entity().world.load_full();
                    world.remove_entity(self.body.as_ref());
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let player = bedrock_viewer(&server, &world, 1).await?;
    let body = warden(&world);
    let entity = body.get_entity();
    assert!(world.add_entity_silent(body.clone()));
    world
        .entity_tracker
        .get_tracked_entity(entity.entity_id)
        .ok_or("missing Warden tracker")?
        .add_pairing(&player);
    let observer = Arc::new(Observer {
        body: body.clone(),
        updates: AtomicUsize::new(0),
    });
    server
        .plugin_manager
        .register_blocking(observer.clone(), EventPriority::Normal, None);
    entity.set_bedrock_flag(flag::SONIC_BOOM, true);
    for expected in [2, 3, 3] {
        assert!(body.prepare_mob_tick());
        assert_eq!(observer.updates.load(Ordering::Relaxed), expected);
    }
    body.read_custom_nbt(&NbtCompound::new());
    assert_ne!(
        entity.bedrock_flags_two.load(Ordering::Relaxed) & (1 << (flag::SONIC_BOOM - 64)),
        0
    );
    let mut fresh = NbtCompound::new();
    fresh.put_compound("Brain", NbtCompound::new());
    body.read_custom_nbt(&fresh);
    assert_eq!(
        entity.bedrock_flags_two.load(Ordering::Relaxed) & (1 << (flag::SONIC_BOOM - 64)),
        0
    );
    assert!(observer.updates.load(Ordering::Relaxed) >= 4);

    let target = cow(&world, 1.0);
    let living = target.get_living_entity().ok_or("missing cow")?;
    let health = living.health.load();
    assert!(!body.do_hurt_target(target.as_ref()));
    assert!(entity.is_removed());
    assert_eq!(living.health.load(), health);
    player.client.bedrock().unwrap().clear_player();
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn reloaded_projectile_uses_the_live_owner_or_one_resolved_at_selection() -> TestResult {
    use crate::{
        entity::projectile::snowball::SnowballEntity,
        world::game_event::{GameEventContext, GameEventListener},
    };
    use pumpkin_data::game_event::GameEvent;
    use pumpkin_world::chunk::ChunkData;

    for (present, removed, expected) in [(true, true, 10), (false, true, 0), (false, false, 10)] {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let body = warden(&world);
        body.get_entity().set_pos(pos.to_centered_f64());
        assert!(world.add_entity_silent(body.clone()));
        let owner = cow(&world, 8.0);
        if present {
            assert!(world.add_entity_silent(owner.clone()));
        }
        let origin = body.listener_position().add_raw(1.0, 0.0, 0.0);
        let ball: Arc<dyn EntityBase> = Arc::new(SnowballEntity::new_shot(
            Entity::new(world.clone(), origin, &EntityType::SNOWBALL),
            owner.get_entity(),
        ));
        assert!(world.add_entity_silent(ball.clone()));
        world.emit_game_event_with_context(
            GameEvent::ProjectileLand.name(),
            origin,
            &GameEventContext::from_source(Some(&ball), None),
        );
        let mut saved = NbtCompound::new();
        body.write_custom_nbt(&mut saved);
        if removed {
            world.remove_entity(ball.as_ref());
        }
        if !present {
            assert!(world.add_entity_silent(owner));
        }
        let restored = warden(&world);
        restored.get_entity().set_pos(pos.to_centered_f64());
        restored.read_custom_nbt(&saved);
        advance_listener(&restored, &world);
        assert_eq!(
            restored.active_anger(),
            expected,
            "present={present}, removed={removed}"
        );
        restored.mob_entity.with_brain(restored.as_ref(), |brain| {
            assert!(brain.has_memory_value(types::VIBRATION_COOLDOWN.id()));
            assert_eq!(
                brain.has_memory_value(types::RECENT_PROJECTILE.id()),
                expected != 0
            );
        });
    }
    Ok(())
}

fn assert_uncharged_pairing(entity: &Entity, pairing: &[u8]) -> TestResult {
    use pumpkin_protocol::serial::PacketWrite;
    // AddActor includes all metadata in arbitrary key order. Match the complete
    // FLAGS_TWO entry without the one-byte count of the single-entry list.
    let flags = entity.bedrock_flags_two.load(Ordering::Relaxed);
    assert_eq!(flags & (1 << (flag::SONIC_BOOM - 64)), 0);
    let mut entry = SyncedActorDataList::new();
    entry.set(key::FLAGS_TWO, MetadataValue::Int64(flags));
    let mut bytes = Vec::new();
    entry.write(&mut bytes)?;

    assert!(
        pairing
            .windows(bytes.len() - 1)
            .any(|window| window == &bytes[1..])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_metadata_retry_belongs_only_to_the_rejecting_pairing() -> TestResult {
    use crate::{
        plugin::{BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent},
        server::Server,
    };
    use pumpkin_protocol::{
        Packet,
        bedrock::client::{CAddActor, CSetActorData},
        codec::var_long::VarLong,
        serial::PacketRead,
    };
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct Capture {
        id: i32,
        rejected: AtomicUsize,
        delivered: AtomicUsize,
        paired: std::sync::OnceLock<Vec<u8>>,
    }
    impl EventRwHandler<PacketSentEvent> for Capture {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CAddActor::PACKET_ID
                    && event.player.gameprofile.id == uuid::Uuid::from_u128(1)
                    && VarLong::read(&mut &event.payload[..]).ok().map(|id| id.0)
                        == Some(i64::from(self.id))
                {
                    let _ = self.paired.set(event.payload.to_vec());
                }
                if event.packet_id == CSetActorData::PACKET_ID
                    && sonic_flag(&event.payload, self.id) == Some(true)
                {
                    if event.player.gameprofile.id == uuid::Uuid::from_u128(1) {
                        self.rejected.fetch_add(1, Ordering::Relaxed);
                        event.cancelled = true;
                    } else {
                        self.delivered.fetch_add(1, Ordering::Relaxed);
                    }
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let first = bedrock_viewer(&server, &world, 1).await?;
    let second = bedrock_viewer(&server, &world, 2).await?;
    let body = warden(&world);
    let entity = body.get_entity();
    assert!(world.add_entity_silent(body.clone()));
    let tracker = world
        .entity_tracker
        .get_tracked_entity(entity.entity_id)
        .ok_or("missing Warden tracker")?;
    tracker.add_pairing(&first);
    tracker.add_pairing(&second);
    let capture = Arc::new(Capture {
        id: entity.entity_id,
        ..Capture::default()
    });
    server
        .plugin_manager
        .register_blocking(capture.clone(), EventPriority::Normal, None);
    entity.set_bedrock_flag(flag::SONIC_BOOM, true);
    assert!(body.prepare_mob_tick());
    assert!(body.prepare_mob_tick());
    assert_eq!(capture.rejected.load(Ordering::Relaxed), 3);
    for _ in 0..19 {
        assert!(body.prepare_mob_tick());
    }
    let attempts = capture.rejected.load(Ordering::Relaxed);
    assert!(body.prepare_mob_tick());
    let delivered = capture.delivered.load(Ordering::Relaxed);
    tracker.remove_player(&first);
    tracker.remove_player(&second);
    entity.set_bedrock_flag(flag::SONIC_BOOM, false);
    tracker.add_pairing(&first);
    assert!(body.prepare_mob_tick());
    assert_uncharged_pairing(entity, capture.paired.get().ok_or("missing AddActor")?)?;
    assert_eq!(
        (
            attempts,
            capture.rejected.load(Ordering::Relaxed),
            delivered
        ),
        (3, 4, 1)
    );
    first.client.bedrock().unwrap().clear_player();
    second.client.bedrock().unwrap().clear_player();
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacing_the_brain_on_charge_prevents_the_java_charge_event() -> TestResult {
    use crate::{
        plugin::{BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent},
        server::Server,
    };
    use pumpkin_data::packet::{CURRENT_MC_VERSION, clientbound::play::ENTITY_EVENT};
    use pumpkin_protocol::{
        Packet,
        bedrock::client::CSetActorData,
        java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder},
    };
    use std::sync::atomic::AtomicBool;

    struct Replace(Arc<WardenEntity>, AtomicBool);
    impl EventRwHandler<PacketSentEvent> for Replace {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetActorData::PACKET_ID
                    && sonic_flag(&event.payload, self.0.get_entity().entity_id) == Some(true)
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    let mut nbt = NbtCompound::new();
                    nbt.put_compound("Brain", NbtCompound::new());
                    self.0.read_custom_nbt(&nbt);
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let bedrock = bedrock_viewer(&server, &world, 1).await?;
    let (java, peer) = test_support::java_sound_recipient(&server, &world, "Watcher")?;
    let body = warden(&world);
    let entity = body.get_entity();
    let target = cow(&world, 8.0);
    assert!(world.add_entity_silent(target.clone()));
    assert!(world.add_entity_silent(body.clone()));
    let tracker = world
        .entity_tracker
        .get_tracked_entity(entity.entity_id)
        .ok_or("missing Warden tracker")?;
    tracker.add_pairing(&java);
    tracker.add_pairing(&bedrock);
    let handler = Arc::new(Replace(body.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking(handler.clone(), EventPriority::Normal, None);
    body.finalize_spawn(&world, EntitySpawnReason::Command, None);
    body.increase_anger(&target, 100, false);
    body.set_attack_target(target);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        brain.erase(types::SONIC_BOOM_COOLDOWN.id());
        ai::update_activity(brain);
    });
    body.custom_server_ai_step(body.as_ref());
    assert!(handler.1.load(Ordering::Relaxed));
    assert!(
        java.client
            .java()
            .unwrap()
            .try_send_packet(&CKeepAlive::new(62))
    );
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let packets =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 62)
            .await?;
    let mut expected = entity.entity_id.to_be_bytes().to_vec();
    expected.push(62);
    assert!(!packets.iter().any(
        |packet| packet.id == ENTITY_EVENT.0 && packet.payload.as_ref() == expected.as_slice()
    ));
    bedrock.client.bedrock().unwrap().clear_player();
    server.shutdown().await;
    Ok(())
}

fn roar_outcome(
    body: &WardenEntity,
    other: &Arc<dyn EntityBase>,
    target: &dyn EntityBase,
) -> (bool, i32, bool, bool) {
    (
        body.mob_entity
            .stored_target()
            .is_some_and(|t| Arc::ptr_eq(&t, other)),
        body.active_anger(),
        body.anger().active_anger(Some(target)) > 0,
        body.mob_entity.with_brain(body, |brain| {
            brain.has_memory_value(types::SONIC_BOOM_COOLDOWN.id())
        }),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roar_respects_a_pose_callback_target_and_an_empty_or_cancelled_decision() -> TestResult {
    use crate::{
        plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            api::events::entity::{
                entity_pose_change::EntityPoseChangeEvent, entity_target::EntityTargetEvent,
            },
        },
        server::Server,
    };
    #[derive(Copy, Clone)]
    enum Decision {
        Replace,
        Clear,
        Cancel,
    }
    struct Hook {
        body: Arc<WardenEntity>,
        other: Arc<dyn EntityBase>,
        decision: Decision,
    }
    impl EventRwHandler<EntityPoseChangeEvent> for Hook {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityPoseChangeEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_id == self.body.get_entity().entity_id
                    && event.pose == (EntityPose::Standing as u8).to_string()
                    && matches!(self.decision, Decision::Replace)
                {
                    assert!(
                        self.body
                            .set_mob_target(Some(self.other.clone()), TargetReason::Angry)
                    );
                }
            })
        }
    }
    impl EventRwHandler<EntityTargetEvent> for Hook {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityTargetEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_id == self.body.get_entity().entity_id {
                    match self.decision {
                        Decision::Replace => {}
                        Decision::Clear => event.target_id = None,
                        Decision::Cancel => event.cancelled = true,
                    }
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let target = cow(&world, 5.);
    let other = cow(&world, 4.);
    assert!(world.add_entity_silent(target.clone()));
    assert!(world.add_entity_silent(other.clone()));
    let mut outcomes = Vec::new();
    for decision in [Decision::Replace, Decision::Clear, Decision::Cancel] {
        let body = warden(&world);
        let hook = Arc::new(Hook {
            body: body.clone(),
            other: other.clone(),
            decision,
        });
        server
            .plugin_manager
            .register_blocking::<EntityPoseChangeEvent, _>(
                hook.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .plugin_manager
            .register_blocking::<EntityTargetEvent, _>(hook, EventPriority::Normal, None);
        body.finalize_spawn(&world, EntitySpawnReason::Command, None);
        body.increase_anger(&target, 90, false);
        body.mob_entity.with_brain(body.as_ref(), |brain| {
            brain.set(types::ROAR_TARGET, target.clone());
            ai::update_activity(brain);
        });
        body.custom_server_ai_step(body.as_ref());
        assert_eq!(body.get_entity().pose.load(), EntityPose::Roaring);
        world.level_time.lock().unwrap().world_age += 85;
        body.custom_server_ai_step(body.as_ref());
        assert_eq!(body.get_entity().pose.load(), EntityPose::Standing);
        outcomes.push(roar_outcome(&body, &other, target.as_ref()));
    }
    let rejected = (false, 0, false, false);
    assert_eq!(outcomes, [(true, 0, true, false), rejected, rejected]);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn brain_load_during_emergence_exit_recovers_only_an_orphaned_pose() -> TestResult {
    use crate::{
        plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            api::events::entity::entity_pose_change::EntityPoseChangeEvent,
        },
        server::Server,
    };
    struct Reload(
        Arc<WardenEntity>,
        NbtCompound,
        std::sync::atomic::AtomicBool,
    );
    impl EventRwHandler<EntityPoseChangeEvent> for Reload {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityPoseChangeEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_id == self.0.get_entity().entity_id
                    && event.pose == (EntityPose::Standing as u8).to_string()
                    && !self.2.swap(true, Ordering::Relaxed)
                {
                    self.0.read_custom_nbt(&self.1);
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    for ttl in [None, Some(134), Some(2), Some(1), Some(0)] {
        let restoring = ttl.is_some_and(|ticks| ticks >= 2);
        let body = warden(&world);
        body.finalize_spawn(&world, EntitySpawnReason::Command, None);
        let mut saved = NbtCompound::new();
        if let Some(ttl) = ttl {
            body.mob_entity.with_brain(body.as_ref(), |brain| {
                brain.set_with_expiry(types::IS_EMERGING, (), ttl);
            });
        }
        body.write_custom_nbt(&mut saved);
        body.emerge();
        let hook = Arc::new(Reload(body.clone(), saved, false.into()));
        server
            .plugin_manager
            .register_blocking(hook.clone(), EventPriority::Normal, None);
        body.mob_entity
            .with_brain(body.as_ref(), |brain| ai::update_activity(brain));
        body.custom_server_ai_step(body.as_ref());
        world.level_time.lock().unwrap().world_age += 135;
        body.custom_server_ai_step(body.as_ref());
        assert!(hook.2.load(Ordering::Relaxed));
        for _ in 0..3 {
            world.level_time.lock().unwrap().world_age += 1;
            assert!(body.prepare_mob_tick());
            body.custom_server_ai_step(body.as_ref());
        }
        assert_eq!(
            body.get_entity().create_spawn_packet().data.0,
            i32::from(restoring)
        );
        assert_eq!(
            body.get_entity().height(),
            if restoring {
                1.0
            } else {
                EntityType::WARDEN.height()
            }
        );
        assert_eq!(
            body.is_invulnerable_to(&DamageType::MOB_ATTACK, None, None),
            restoring
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn brain_replaced_during_dig_metadata_releases_the_committed_pose() -> TestResult {
    use pumpkin_protocol::{Packet, bedrock::client::CSetActorData};
    use std::sync::atomic::AtomicBool;

    struct Reload(Arc<WardenEntity>, NbtCompound, AtomicBool);
    impl EventRwHandler<PacketSentEvent> for Reload {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetActorData::PACKET_ID
                    && self.0.get_entity().pose.load() == EntityPose::Digging
                    && !self.2.swap(true, Ordering::Relaxed)
                {
                    self.0.read_custom_nbt(&self.1);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let viewer = bedrock_viewer(&server, &world, 1).await?;
    let body = warden(&world);
    let entity = body.get_entity();
    assert!(world.add_entity_silent(body.clone()));
    world
        .entity_tracker
        .get_tracked_entity(entity.entity_id)
        .ok_or("missing Warden tracker")?
        .add_pairing(&viewer);
    body.finalize_spawn(&world, EntitySpawnReason::Command, None);
    let mut saved = NbtCompound::new();
    body.write_custom_nbt(&mut saved);
    let handler = Arc::new(Reload(body.clone(), saved, AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking(handler.clone(), EventPriority::Normal, None);
    entity.on_ground.store(true, Ordering::Relaxed);
    body.mob_entity.with_brain(body.as_ref(), |brain| {
        brain.erase(types::DIG_COOLDOWN.id());
        ai::update_activity(brain);
    });
    body.custom_server_ai_step(body.as_ref());
    assert!(handler.2.load(Ordering::Relaxed));
    assert_eq!(entity.pose.load(), EntityPose::Digging);
    assert!(body.prepare_mob_tick());
    assert_eq!(entity.pose.load(), EntityPose::Standing);
    assert!(!body.is_invulnerable_to(&DamageType::MOB_ATTACK, None, None));
    viewer.client.bedrock().unwrap().clear_player();
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn replacing_a_live_brain_releases_only_its_behavior_pose() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let restored = warden(&world);
    restored.finalize_spawn(&world, EntitySpawnReason::Command, None);
    let mut saved = NbtCompound::new();
    restored.write_custom_nbt(&mut saved);
    let target = cow(&world, 5.0);
    assert!(world.add_entity_silent(target.clone()));
    for (pose, bit) in [
        (EntityPose::Digging, flag::DIGGING),
        (EntityPose::Roaring, flag::ROARING),
        (EntityPose::Sniffing, flag::SNIFFING),
    ] {
        let body = warden(&world);
        let entity = body.get_entity();
        entity.on_ground.store(true, Ordering::Relaxed);
        if pose != EntityPose::Digging {
            body.finalize_spawn(&world, EntitySpawnReason::Command, None);
        }
        body.mob_entity.with_brain(body.as_ref(), |brain| {
            if pose == EntityPose::Roaring {
                brain.set(types::ROAR_TARGET, target.clone());
            } else if pose == EntityPose::Sniffing {
                brain.set(types::NEAREST_ATTACKABLE, target.clone());
            }
            ai::update_activity(brain);
        });
        world.level_time.lock().unwrap().world_age = 1;
        body.custom_server_ai_step(body.as_ref());
        let flag_set =
            || entity.bedrock_flags_two.load(Ordering::Relaxed) & (1i64 << (bit - 64)) != 0;
        assert_eq!(entity.pose.load(), pose);
        assert!(flag_set());
        if pose == EntityPose::Digging {
            assert!(body.is_invulnerable_to(&DamageType::MOB_ATTACK, None, None));
        }
        if pose == EntityPose::Sniffing {
            let mut sniff = NbtCompound::new();
            body.write_custom_nbt(&mut sniff);
            body.read_custom_nbt(&sniff);
            for _ in 0..2 {
                assert!(body.prepare_mob_tick());
                body.custom_server_ai_step(body.as_ref());
                assert_eq!(entity.pose.load(), pose);
                assert!(flag_set());
            }
        }
        body.read_custom_nbt(&saved);
        assert!(body.prepare_mob_tick());
        assert_eq!(
            entity.pose.load(),
            EntityPose::Standing,
            "interrupted {pose:?}"
        );
        assert!(!flag_set());
        assert_eq!(entity.height(), EntityType::WARDEN.height());
        assert!(!body.is_invulnerable_to(&DamageType::MOB_ATTACK, None, None));
        body.custom_server_ai_step(body.as_ref());
        assert!(!entity.is_removed());
        assert!(body.mob_entity.with_brain(body.as_ref(), |brain| {
            brain.has_memory_value(types::DIG_COOLDOWN.id())
        }));
    }
    Ok(())
}

#[tokio::test]
async fn ordinary_brain_load_does_not_inject_a_pose_transition() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let mut saved = NbtCompound::new();
    saved.put_compound("Brain", NbtCompound::new());
    for pose in [
        EntityPose::Roaring,
        EntityPose::Digging,
        EntityPose::Sniffing,
    ] {
        let body = warden(&world);
        body.get_entity().set_pose(pose);
        body.read_custom_nbt(&saved);
        assert!(body.prepare_mob_tick());
        assert_eq!(body.get_entity().pose.load(), pose);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn charge_changed_by_spawn_observer_queues_after_the_actor() -> TestResult {
    check_charge_pairing(SpawnDecision::Accept).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_spawn_allows_the_pending_charge_update() -> TestResult {
    check_charge_pairing(SpawnDecision::Replace).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn motion_after_cancelled_spawn_does_not_release_charge_metadata() -> TestResult {
    check_charge_pairing(SpawnDecision::Cancel).await?;
    check_charge_pairing(SpawnDecision::Unrelated).await
}

#[derive(Clone, Copy)]
enum SpawnDecision {
    Accept,
    Replace,
    Cancel,
    Unrelated,
}

fn warden_with_restored_travel(world: &Arc<World>) -> Arc<WardenEntity> {
    use crate::world::game_event::{GameEventContext, GameEventListener};
    use pumpkin_data::game_event::GameEvent;
    use pumpkin_world::chunk::ChunkData;
    let pos = BlockPos::new(8, 64, 8);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    let body = warden(world);
    let entity = body.get_entity();
    entity.set_pos(pos.to_centered_f64());
    assert!(world.add_entity_silent(body.clone()));
    world.emit_game_event_with_context(
        GameEvent::Step.name(),
        body.listener_position().add_raw(6.0, 0.0, 0.0),
        &GameEventContext::from_source(None, None),
    );
    advance_listener(&body, world);
    let mut saved = NbtCompound::new();
    body.write_custom_nbt(&mut saved);
    body.read_custom_nbt(&saved);
    body
}

fn is_vibration_signal(kind: i32, mut payload: &[u8]) -> bool {
    use pumpkin_protocol::{
        Packet, bedrock::client::level_event::CVibrationSignal, serial::PacketRead,
    };
    kind == CVibrationSignal::PACKET_ID
        && VarInt::read(&mut payload).is_ok_and(|event| event == CVibrationSignal::EVENT_ID)
}

struct ChargeOnSpawn(Arc<WardenEntity>, SpawnDecision);
impl EventRwHandler<PacketSentEvent> for ChargeOnSpawn {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{Packet, bedrock::client::CAddActor};
        Box::pin(async move {
            if event.packet_id == CAddActor::PACKET_ID {
                event.cancelled = !matches!(self.1, SpawnDecision::Accept);
                if matches!(self.1, SpawnDecision::Replace) {
                    event
                        .extra_packets
                        .push((event.packet_id, event.payload.clone()));
                }
                if matches!(self.1, SpawnDecision::Unrelated) {
                    event.extra_packets.push((
                        pumpkin_protocol::bedrock::client::CSetTime::PACKET_ID,
                        bytes::Bytes::from_static(&[0]),
                    ));
                }
                self.0.tick_listener();
                self.0.get_entity().set_bedrock_flag(flag::SONIC_BOOM, true);
            }
        })
    }
}

async fn check_charge_pairing(decision: SpawnDecision) -> TestResult {
    use crate::net::bedrock::nethernet::test_packets;
    use pumpkin_protocol::{
        Packet,
        bedrock::client::{
            CAddActor, CSetActorData, CSetActorMotion, level_event::CVibrationSignal,
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let first = bedrock_viewer(&server, &world, 1).await?;
    let late = bedrock_viewer(&server, &world, 2).await?;
    let body = warden_with_restored_travel(&world);
    first.get_entity().set_pos(Vector3::new(100.0, 64.0, 8.0));
    late.get_entity().set_pos(body.get_entity().pos.load());
    let id = body.get_entity().entity_id;
    let tracker = world
        .entity_tracker
        .get_tracked_entity(id)
        .ok_or("missing tracker")?;
    tracker.add_pairing(&first);
    server.plugin_manager.register_blocking(
        Arc::new(ChargeOnSpawn(body.clone(), decision)),
        EventPriority::Normal,
        None,
    );
    if matches!(decision, SpawnDecision::Unrelated) {
        late.client
            .bedrock()
            .unwrap()
            .protocol_version
            .store(2225, Ordering::Relaxed);
    }
    if matches!(decision, SpawnDecision::Cancel | SpawnDecision::Unrelated) {
        body.get_entity()
            .velocity
            .store(Vector3::new(0.25, 0.0, 0.0));
    }
    tracker.add_pairing(&late);
    world.send_entity_status(
        body.get_entity(),
        pumpkin_data::entity::EntityStatus::StartAttacking,
        pumpkin_protocol::bedrock::server::ActorEventID::StartAttacking,
    );
    assert!(body.prepare_mob_tick());
    assert!(body.prepare_mob_tick());
    for viewer in [&first, &late] {
        let client = viewer.client.bedrock().unwrap();
        let mut order = Vec::new();
        for packet in test_packets(client).await {
            let mut payload = packet.as_ref();
            let kind = VarUInt::read(&mut payload)?.0 as i32;
            if kind == pumpkin_protocol::bedrock::server::actor_event::SActorEvent::PACKET_ID {
                assert!(
                    !Arc::ptr_eq(viewer, &late)
                        || matches!(decision, SpawnDecision::Accept | SpawnDecision::Replace)
                );
            }
            if kind == CAddActor::PACKET_ID
                || is_vibration_signal(kind, payload)
                || kind == CSetActorMotion::PACKET_ID
                || (kind == CSetActorData::PACKET_ID && sonic_flag(payload, id) == Some(true))
            {
                order.push(kind);
            }
        }
        if Arc::ptr_eq(viewer, &late)
            && matches!(decision, SpawnDecision::Cancel | SpawnDecision::Unrelated)
        {
            assert_eq!(order, [CSetActorMotion::PACKET_ID]);
        } else if Arc::ptr_eq(viewer, &late) {
            assert_eq!(
                order,
                [
                    CAddActor::PACKET_ID,
                    CSetActorData::PACKET_ID,
                    CVibrationSignal::PACKET_ID
                ]
            );
        } else {
            assert_eq!(order, [CAddActor::PACKET_ID, CSetActorData::PACKET_ID]);
        }
        client.clear_player();
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_replacements_acknowledge_charge_and_restored_travel() -> TestResult {
    check_retry_delivery(Delivery::Replace).await?;
    check_retry_delivery(Delivery::Edited).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_translator_can_omit_charge_and_restored_travel_without_retries() -> TestResult {
    check_retry_delivery(Delivery::Omit).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_rejection_retries_charge_and_restored_travel_once() -> TestResult {
    check_retry_delivery(Delivery::RejectOnce).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_vibration_extra_is_dropped_only_for_the_unpaired_actor() -> TestResult {
    use crate::{net::bedrock::nethernet::test_packets, plugin::server::packet::PacketSentEvent};
    use pumpkin_protocol::{
        Packet,
        bedrock::client::level_event::{CVibrationSignal, VibrationTarget},
        codec::var_uint::VarUInt,
        serial::{PacketRead, PacketWrite},
    };
    struct Unpair(i32);
    impl EventRwHandler<PacketSentEvent> for Unpair {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if !is_vibration_signal(event.packet_id, &event.payload) {
                    return;
                }
                event.cancelled = true;
                event
                    .player
                    .world()
                    .entity_tracker
                    .get_tracked_entity(self.0)
                    .unwrap()
                    .forget_player(&event.player);
                for target in [
                    VibrationTarget::Actor {
                        unique_id: i64::from(self.0),
                        attachment: 3,
                    },
                    VibrationTarget::Position(Vector3::default()),
                ] {
                    let mut payload = Vec::new();
                    CVibrationSignal {
                        origin: Vector3::default(),
                        target,
                        travel_ticks: 2,
                    }
                    .write(&mut payload)
                    .unwrap();
                    event
                        .extra_packets
                        .push((CVibrationSignal::PACKET_ID, payload.into()));
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let body = warden_with_restored_travel(&world);
    let viewer = bedrock_viewer(&server, &world, 1).await?;
    let client = viewer.client.bedrock().unwrap();
    viewer.get_entity().set_pos(body.get_entity().pos.load());
    let id = body.get_entity().entity_id;
    let tracker = world.entity_tracker.get_tracked_entity(id).unwrap();
    tracker.add_pairing(&viewer);
    server
        .plugin_manager
        .register_blocking(Arc::new(Unpair(id)), EventPriority::Normal, None);
    body.tick_listener();
    let mut signals = 0;
    for packet in test_packets(client).await {
        let mut payload = packet.as_ref();
        if is_vibration_signal(VarUInt::read(&mut payload)?.0 as i32, payload) {
            signals += 1;
            assert_eq!(CVibrationSignal::actor_target(payload), None);
        }
    }
    assert_eq!(signals, 1);
    client.clear_player();
    server.shutdown().await;
    Ok(())
}

#[derive(Clone, Copy)]
enum Delivery {
    Replace,
    Edited,
    Omit,
    RejectOnce,
}

async fn check_retry_delivery(delivery: Delivery) -> TestResult {
    use crate::{
        net::bedrock::nethernet::test_packets,
        plugin::{BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent},
        server::Server,
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::{
        Packet, bedrock::client::CSetActorData, codec::var_uint::VarUInt, serial::PacketRead,
    };
    struct DeliveryObserver {
        delivery: Delivery,
        charges: AtomicI32,
        signals: AtomicI32,
    }
    impl EventRwHandler<PacketSentEvent> for DeliveryObserver {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let count = match event.packet_id {
                    CSetActorData::PACKET_ID => &self.charges,
                    id if is_vibration_signal(id, &event.payload) => &self.signals,
                    _ => return,
                };
                let first = count.fetch_add(1, Ordering::Relaxed) == 0;
                event.cancelled = first || !matches!(self.delivery, Delivery::RejectOnce);
                if matches!(self.delivery, Delivery::Edited)
                    && event.packet_id == CSetActorData::PACKET_ID
                {
                    let mut payload = event.payload.to_vec();
                    *payload.last_mut().unwrap() = 1; // Change the tick, retaining the actor.
                    event.extra_packets.push((event.packet_id, payload.into()));
                } else if matches!(self.delivery, Delivery::Replace | Delivery::Edited) {
                    event
                        .extra_packets
                        .push((event.packet_id, event.payload.clone()));
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let body = warden_with_restored_travel(&world);
    let entity = body.get_entity();
    let viewer = bedrock_viewer(&server, &world, 1).await?;
    let client = viewer.client.bedrock().unwrap();
    let legacy = matches!(delivery, Delivery::Omit);
    if legacy {
        client.protocol_version.store(2225, Ordering::Relaxed);
    }
    viewer.get_entity().set_pos(entity.pos.load());
    world
        .entity_tracker
        .get_tracked_entity(entity.entity_id)
        .ok_or("missing tracker")?
        .add_pairing(&viewer);
    let observer = Arc::new(DeliveryObserver {
        delivery,
        charges: AtomicI32::new(0),
        signals: AtomicI32::new(0),
    });
    server
        .plugin_manager
        .register_blocking(observer.clone(), EventPriority::Normal, None);
    entity.set_bedrock_flag(flag::SONIC_BOOM, true);
    for _ in 0..3 {
        assert!(body.prepare_mob_tick());
    }
    let mut charges = 0;
    let mut signals = 0;
    for packet in test_packets(client).await {
        let mut payload = packet.as_ref();
        let kind = VarUInt::read(&mut payload)?.0 as i32;
        if kind == CSetActorData::PACKET_ID && sonic_flag(payload, entity.entity_id) == Some(true) {
            charges += 1;
        } else if is_vibration_signal(kind, payload) {
            signals += 1;
        }
    }
    client.clear_player();
    server.shutdown().await;
    assert_eq!((charges, signals), if legacy { (0, 0) } else { (1, 1) });
    assert_eq!(
        (
            observer.charges.load(Ordering::Relaxed),
            observer.signals.load(Ordering::Relaxed)
        ),
        if matches!(delivery, Delivery::RejectOnce) {
            (2, 2)
        } else {
            (1, 1)
        }
    );
    Ok(())
}

#[tokio::test]
async fn warden_ride_hook_rejects_normal_mount_but_allows_forced_mount() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let rider = warden(&world);
    let mount = cow(&world, 1.0);
    let vehicle = mount.get_entity();
    let passenger = rider.get_entity();
    assert!(mount.can_add_passenger(rider.as_ref()));
    assert!(!vehicle.add_passenger(mount.clone(), rider.clone()));
    assert!(passenger.get_vehicle().is_none());
    assert!(!vehicle.has_passenger(passenger.entity_id));
    assert!(vehicle.add_passenger_forced(mount.clone(), rider.clone()));
    assert!(vehicle.has_passenger(passenger.entity_id));
    assert_eq!(
        passenger.get_vehicle().unwrap().get_entity().entity_id,
        vehicle.entity_id
    );
    passenger.on_ground.store(true, Ordering::Relaxed);
    rider
        .mob_entity
        .with_brain(rider.as_ref(), |brain| ai::update_activity(brain));
    rider.custom_server_ai_step(rider.as_ref());
    assert!(passenger.get_vehicle().is_none());
    assert!(!vehicle.has_passenger(passenger.entity_id));
    assert_eq!(passenger.pose.load(), EntityPose::Digging);
    Ok(())
}

#[tokio::test]
async fn landing_is_heard_once_across_sections_unless_the_support_dampens_it() -> TestResult {
    use pumpkin_data::Block;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    for x in 0..=1 {
        world.level.loaded_chunks.insert(
            BlockPos::new(x * 16, 64, 0).chunk_position(),
            ChunkData::empty_sync(x, 0),
        );
    }
    let source = cow(&world, 15.5);
    let pos = BlockPos::new(15, 63, 5);
    source.get_entity().set_pos(Vector3::new(15.5, 64.0, 5.5));
    assert!(world.add_entity_silent(source.clone()));
    let first = warden(&world);
    let second = warden(&world);
    for (body, x) in [(&first, 17.5), (&second, 13.5)] {
        assert!(world.add_entity_silent(body.clone()));
        body.get_entity().set_pos(Vector3::new(x, 64.0, 5.5));
    }
    for (block, anger) in [(&Block::WHITE_WOOL, 0), (&Block::STONE, 35)] {
        world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
        source.check_fall_damage(source.as_ref(), -1.0, true);
        for _ in 0..5 {
            advance_listener(&first, &world);
            second.tick_listener();
        }
        for body in [&first, &second] {
            assert_eq!(body.anger().active_anger(Some(source.as_ref())), anger);
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn warden_hears_only_a_committed_placement() -> TestResult {
    use crate::{
        plugin::{
            BoxFuture, EventRwHandler,
            api::events::{EventPriority, block::block_place::BlockPlaceEvent},
        },
        server::Server,
    };
    use pumpkin_data::{
        Block, BlockDirection, dimension::Dimension, item::Item, item_stack::ItemStack,
    };
    use pumpkin_protocol::java::server::play::SUseItemOn;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    use std::sync::atomic::AtomicBool;

    struct ReplaceOnce(AtomicBool);
    impl EventRwHandler<BlockPlaceEvent> for ReplaceOnce {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPlaceEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.swap(false, Ordering::Relaxed) {
                    event.player.world().set_block_state(
                        &event.block_position,
                        Block::DIRT.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Builder")?;
    player
        .permission_lvl
        .store(pumpkin_util::permission::PermissionLvl::Four);
    let support = BlockPos::new(8, 63, 8);
    world
        .level
        .loaded_chunks
        .insert(support.chunk_position(), ChunkData::empty_sync(0, 0));
    player.get_entity().set_pos(Vector3::new(10.5, 64.0, 8.5));
    let body = warden(&world);
    body.get_entity().set_pos(Vector3::new(5.5, 64.0, 8.5));
    assert!(world.add_entity_silent(body.clone()));
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceOnce(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );
    world.set_block_state(
        &support,
        Block::STONE.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let packet = SUseItemOn {
        hand: VarInt(0),
        position: support,
        face: VarInt(1),
        cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        inside_block: false,
        is_against_world_border: false,
        sequence: VarInt(0),
    };
    for (placed, expected) in [(false, &Block::DIRT), (true, &Block::STONE)] {
        let result = server
            .block_registry
            .place_block(
                &player,
                &Block::STONE,
                &server,
                &packet,
                support,
                BlockDirection::Up,
                &ItemStack::new(1, &Item::STONE),
            )
            .map_err(|_| "placement failed")?;
        assert_eq!(result.is_some(), placed);
        assert_eq!(world.get_block(&support.up()), expected);
        for _ in 0..5 {
            advance_listener(&body, &world);
        }
        assert_eq!(
            body.anger().active_anger(Some(player.as_ref())),
            if placed { 35 } else { 0 }
        );
        world.set_block_state(
            &support.up(),
            Block::AIR.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn projectile_removed_by_game_event_handler_keeps_its_shooter() -> TestResult {
    use crate::{
        entity::projectile::snowball::SnowballEntity,
        plugin::api::events::world::generic_game::GenericGameEvent,
        world::game_event::{GameEventContext, GameEventListener},
    };
    use pumpkin_data::{dimension::Dimension, game_event::GameEvent};
    use pumpkin_world::chunk::ChunkData;
    struct RemoveOnImpact(Arc<dyn EntityBase>);
    impl EventRwHandler<GenericGameEvent> for RemoveOnImpact {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::ProjectileLand.name() {
                    self.0
                        .get_entity()
                        .world
                        .load_full()
                        .remove_entity(self.0.as_ref());
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    let body = warden(&world);
    body.get_entity().set_pos(pos.to_centered_f64());
    let owner = cow(&world, 9.0);
    let origin = body.listener_position().add_raw(1.0, 0.0, 0.0);
    let ball: Arc<dyn EntityBase> = Arc::new(SnowballEntity::new_shot(
        Entity::new(world.clone(), origin, &EntityType::SNOWBALL),
        owner.get_entity(),
    ));
    assert!(world.add_entity_silent(body.clone()));
    assert!(world.add_entity_silent(ball.clone()));
    server.plugin_manager.register_blocking(
        Arc::new(RemoveOnImpact(ball.clone())),
        EventPriority::Normal,
        None,
    );
    world.emit_game_event_with_context(
        GameEvent::ProjectileLand.name(),
        origin,
        &GameEventContext::new(Some(ball.as_ref()), None),
    );
    assert!(
        world
            .get_entity_by_uuid(ball.get_entity().entity_uuid)
            .is_none()
    );
    // Only the captured projectile can resolve a shooter who loads during travel.
    assert!(world.add_entity_silent(owner.clone()));
    advance_listener(&body, &world);
    assert_eq!(body.anger().active_anger(Some(owner.as_ref())), 10);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn replacing_a_running_emergence_brain_releases_the_pose() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let body = warden(&world);
    body.emerge();
    body.mob_entity
        .with_brain(body.as_ref(), |brain| ai::update_activity(brain));
    body.custom_server_ai_step(body.as_ref());
    let entity = body.get_entity();
    assert_eq!(entity.create_spawn_packet().data.0, 1);
    let mut saved = NbtCompound::new();
    saved.put_compound("Brain", NbtCompound::new());
    body.read_custom_nbt(&saved);
    assert!(body.prepare_mob_tick());
    assert_eq!(entity.pose.load(), EntityPose::Standing);
    assert_eq!(entity.create_spawn_packet().data.0, 0);
    assert!(entity.height() > 1.0);
    assert!(!body.is_invulnerable_to(&DamageType::MOB_ATTACK, None, None));
    Ok(())
}

#[tokio::test]
async fn legacy_persistent_warden_gets_its_missing_dig_cooldown() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    for (persistent, legacy) in [(false, true), (true, false), (true, true)] {
        let body = warden(&world);
        let mut saved = NbtCompound::new();
        if legacy {
            saved.put_compound("Brain", NbtCompound::new());
        } else {
            body.write_custom_nbt(&mut saved);
        }
        saved.put_bool("PersistenceRequired", persistent);
        body.read_custom_nbt(&saved);
        body.get_entity().on_ground.store(true, Ordering::Relaxed);
        assert!(body.prepare_mob_tick());
        body.mob_entity.with_brain(body.as_ref(), |brain| {
            assert_eq!(
                brain.has_memory_value(types::DIG_COOLDOWN.id()),
                persistent && legacy
            );
            ai::update_activity(brain);
        });
        body.custom_server_ai_step(body.as_ref());
        assert_eq!(
            body.get_entity().pose.load() == EntityPose::Digging,
            !(persistent && legacy)
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vetoed_ground_dig_does_not_discard_the_warden() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let veto = Arc::new(PoseVeto {
        pose: EntityPose::Digging,
        attempts: AtomicI32::new(0),
        limit: AtomicI32::new(i32::MAX),
    });
    server
        .plugin_manager
        .register_blocking(veto.clone(), EventPriority::Normal, None);
    let body = warden(&world);
    let entity = body.get_entity();
    entity.on_ground.store(true, Ordering::Relaxed);
    body.mob_entity
        .with_brain(body.as_ref(), |brain| ai::update_activity(brain));
    for _ in 0..102 {
        world.level_time.lock().unwrap().world_age += 1;
        body.custom_server_ai_step(body.as_ref());
        assert_eq!(entity.pose.load(), EntityPose::Standing);
        assert!(!entity.is_removed());
    }
    assert!((1..=2).contains(&veto.attempts.load(Ordering::Relaxed)));
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anger_rejects_removal_during_the_callback_but_keeps_an_already_detached_source()
-> TestResult {
    struct Remove(Arc<dyn EntityBase>);
    impl EventRwHandler<WardenAngerChangeEvent> for Remove {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut WardenAngerChangeEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.get_entity().remove();
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let body = warden(&world);
    let target = cow(&world, 3.0);
    world.add_entity_silent(target.clone());
    server.plugin_manager.register_blocking(
        Arc::new(Remove(target.clone())),
        EventPriority::Normal,
        None,
    );
    body.increase_anger(&target, 35, true);
    assert!(target.get_entity().is_removed());
    assert_eq!(body.active_anger(), 0);
    body.increase_anger(&target, 35, true);
    assert_eq!(body.active_anger(), 35);
    server.shutdown().await;
    Ok(())
}
