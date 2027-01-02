use super::tests::active_raid;
use crate::{
    entity::{EntityBase, ai::test_support, player::Player, r#type::from_type},
    net::{ClientPlatform, GameProfile, PlayerConfig, bedrock::nethernet::test_client},
    plugin::{BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent},
    server::Server,
    world::World,
};
use pumpkin_data::{dimension::Dimension, entity::EntityType};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::{
    Packet,
    bedrock::client::{CAddActor, boss_event::CBossEvent},
    codec::var_long::VarLong,
    serial::PacketRead,
};
use pumpkin_util::{
    GameMode,
    math::{vector2::Vector2, vector3::Vector3},
};
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use std::{
    num::NonZeroU8,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
};
use uuid::Uuid;

type Error = Box<dyn std::error::Error>;

#[derive(Default)]
struct SaveOnPacket {
    spawns: Mutex<Vec<i32>>,
    bars: AtomicUsize,
    saves: AtomicUsize,
    unpublished: AtomicBool,
    cancel_first: AtomicBool,
}

impl EventRwHandler<PacketSentEvent> for SaveOnPacket {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !matches!(
                event.packet_id,
                CAddActor::PACKET_ID | CBossEvent::PACKET_ID
            ) {
                return;
            }
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            // Saving would deadlock if the packet sender still held either raid lock.
            if world.raids_tick_lock.try_lock().is_err() || world.raids.try_lock().is_err() {
                self.unpublished.store(true, Relaxed);
                return;
            }
            let first = if event.packet_id == CAddActor::PACKET_ID {
                let id = VarLong::read(&mut &event.payload[..]).unwrap().0 as i32;
                let registered = world.get_entity_by_id(id).is_some_and(|actor| {
                    let uuid = actor.get_entity().entity_uuid;
                    world
                        .get_entity_by_uuid(uuid)
                        .is_some_and(|entry| Arc::ptr_eq(&entry, &actor))
                        && (if actor.get_entity().entity_type == &EntityType::COW {
                            world
                                .level
                                .get_entity_chunk_sync(&actor.get_entity().chunk_pos.load())
                                .is_some_and(|chunk| {
                                    chunk.live.load(Relaxed)
                                        && chunk.activation_lock.try_lock().is_ok()
                                })
                        } else {
                            world.raids.lock().unwrap().get(1).is_some_and(|raid| {
                                raid.group_raider_map
                                    .get(&raid.groups_spawned)
                                    .is_some_and(|group| group.contains(&uuid))
                            })
                        })
                });
                if !registered {
                    self.unpublished.store(true, Relaxed);
                    return;
                }
                event.cancelled = self.cancel_first.swap(false, Relaxed);
                let mut spawns = self.spawns.lock().unwrap();
                spawns.push(id);
                spawns.len() == 1
            } else {
                self.bars.fetch_add(1, Relaxed) == 0
            };
            if first && world.save().await.is_ok() {
                self.saves.fetch_add(1, Relaxed);
            }
        })
    }
}

async fn observe(server: &Arc<Server>, world: &Arc<World>) -> Result<Arc<SaveOnPacket>, Error> {
    let client = test_client(server).await?;
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::Bedrock(client.clone())),
        GameProfile {
            id: Uuid::new_v4(),
            name: "Observer".to_owned(),
            properties: arc_swap::ArcSwap::default(),
            profile_actions: None,
        },
        PlayerConfig::default(),
        world,
        GameMode::Survival,
    ));
    client.set_player(player.clone());
    let chunk = Vector2::new(0, 0);
    player.get_entity().set_pos(Vector3::new(8., 64., 8.));
    player
        .watched_section
        .store(Cylindrical::new(chunk, NonZeroU8::new(3).unwrap()));
    player
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(chunk);
    world.add_player(&player)?;
    let observer = Arc::new(SaveOnPacket::default());
    server
        .plugin_manager
        .register_blocking(observer.clone(), EventPriority::Normal, None);
    Ok(observer)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_and_bossbar_observers_can_save_the_published_wave() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut raid = active_raid(&world).await;
    raid.groups_spawned = 4;
    raid.raid_cooldown_ticks = 1;
    raid.wave_spawn_pos = Some(raid.center);
    raid.ticks_active = 19;
    world.raids.lock().unwrap().raid_map.insert(1, raid);
    let observer = observe(&server, &world).await?;
    world.tick_raids();
    let wave = world.entities.load_full();
    let ids: Vec<_> = wave.iter().map(|mob| mob.get_entity().entity_id).collect();
    assert!(!ids.is_empty());
    assert!(!observer.unpublished.load(Relaxed));
    assert_eq!(*observer.spawns.lock().unwrap(), ids);
    assert_eq!(observer.saves.load(Relaxed), 2);
    assert!(wave.iter().any(|mob| {
        mob.get_entity()
            .get_vehicle()
            .is_some_and(|vehicle| vehicle.get_entity().entity_type == &EntityType::RAVAGER)
    }));

    observer.bars.store(0, Relaxed);
    let raider = wave
        .iter()
        .find_map(|actor| actor.get_mob()?.as_raider())
        .unwrap();
    crate::entity::mob::raider::on_raider_damaged(raider, None);
    assert!(!observer.unpublished.load(Relaxed));
    assert_eq!(observer.saves.load(Relaxed), 3);

    observer.bars.store(0, Relaxed);
    world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.game_rules.raids = false;
        info
    });
    world.tick_raids();
    assert!(world.raids.lock().unwrap().get(1).is_none());
    assert!(!observer.unpublished.load(Relaxed));
    assert_eq!(observer.saves.load(Relaxed), 4);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restored_raiders_pair_in_order_after_the_chunk_can_be_saved() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut raid = active_raid(&world).await;
    raid.groups_spawned = 1;
    let chunk = world
        .level
        .get_entity_chunk(raid.center.chunk_position())
        .await;
    chunk.live.store(false, Relaxed);
    world.raids.lock().unwrap().raid_map.insert(1, raid);
    let member = |kind: &'static EntityType| {
        let actor = from_type(kind, Vector3::new(8., 64., 8.), &world, Uuid::new_v4());
        let raider = actor.get_mob().unwrap().as_raider().unwrap();
        raider.get_raider_data().raid_id.store(Some(1));
        raider.set_wave(1);
        actor
    };
    let mut first = NbtCompound::new();
    member(&EntityType::PILLAGER).write_nbt(&mut first);
    let mount = member(&EntityType::RAVAGER);
    mount
        .get_entity()
        .add_passenger_silently(mount.clone(), member(&EntityType::PILLAGER));
    let mut mounted = NbtCompound::new();
    mount.write_nbt(&mut mounted);
    chunk
        .data
        .lock()
        .unwrap()
        .extend([first.clone(), first, mounted]);
    let observer = observe(&server, &world).await?;
    observer.cancel_first.store(true, Relaxed);

    let restored = world.activate_entity_chunk(&chunk).unwrap();
    assert_eq!(restored.len(), 3);
    assert!(
        restored[2]
            .get_entity()
            .get_vehicle()
            .is_some_and(|vehicle| Arc::ptr_eq(&vehicle, &restored[1]))
    );
    assert!(!observer.unpublished.load(Relaxed));
    assert_eq!(observer.saves.load(Relaxed), 1);
    let ids: Vec<_> = restored
        .iter()
        .map(|actor| actor.get_entity().entity_id)
        .collect();
    assert_eq!(*observer.spawns.lock().unwrap(), ids);
    assert_eq!(
        world
            .raids
            .lock()
            .unwrap()
            .get(1)
            .unwrap()
            .get_total_raiders_alive(),
        3
    );
    assert!(world.activate_entity_chunk(&chunk).is_none());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn chunk_delivery_cannot_pair_a_pending_or_replaced_tracker() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (viewer, _peer) = test_support::java_sound_recipient(&server, &world, "Viewer")?;
    let pos = Vector3::new(8., 64., 8.);
    viewer.get_entity().set_pos(pos);
    let chunk = Vector2::new(0, 0);
    viewer
        .watched_section
        .store(Cylindrical::new(chunk, NonZeroU8::new(3).unwrap()));
    viewer
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(chunk);
    let actor = from_type(&EntityType::PILLAGER, pos, &world, Uuid::new_v4());
    let tracker = &world.entity_tracker;
    let previous = tracker.register_entity(&actor).unwrap();
    tracker.update_player_chunks(&viewer, &world, &[chunk]);
    assert!(!previous.has_viewers());
    let current = tracker.register_entity(&actor).unwrap();
    assert!(!tracker.pair_registered(&previous, &world));
    assert!(!previous.has_viewers());
    assert!(tracker.pair_registered(&current, &world));
    assert!(current.is_seen_by(&viewer.gameprofile.id));
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chunk_with_only_passive_mobs_can_be_saved_from_its_first_pairing() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = Vector2::new(0, 0);
    world
        .level
        .insert_loaded_chunk(pos, pumpkin_world::chunk::ChunkData::empty_sync(0, 0));
    let chunk = world.level.get_entity_chunk(pos).await;
    chunk.live.store(false, Relaxed);
    let mut data = NbtCompound::new();
    let cow = from_type(
        &EntityType::COW,
        Vector3::new(8., 64., 8.),
        &world,
        Uuid::new_v4(),
    );
    cow.write_nbt(&mut data);
    chunk.data.lock().unwrap().push(data);
    let observer = observe(&server, &world).await?;
    let restored = world.activate_entity_chunk(&chunk).unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(
        *observer.spawns.lock().unwrap(),
        [restored[0].get_entity().entity_id]
    );
    assert!(!observer.unpublished.load(Relaxed));
    assert_eq!(observer.saves.load(Relaxed), 1);
    server.shutdown().await;
    Ok(())
}
