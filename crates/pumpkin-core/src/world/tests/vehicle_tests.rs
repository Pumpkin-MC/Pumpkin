use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use pumpkin_data::entity::{EntityPose, EntityType};
use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag;
use pumpkin_util::math::vector3::Vector3;

use crate::{
    entity::{
        Entity, EntityBase,
        ai::test_support::{self, java_sound_recipient as java_rider},
        passive::pig::PigEntity,
        vehicle::{
            boat::BoatEntity,
            minecart::{AbstractMinecart, MinecartType},
        },
    },
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        api::events::entity::{
            entity_dismount::EntityDismountEvent, entity_mount::EntityMountEvent,
            entity_teleport::EntityTeleportEvent,
        },
        server::packet::PacketSentEvent,
    },
    server::Server,
};

use crate::plugin::api::events::entity::entity_pose_change::EntityPoseChangeEvent;
use crate::plugin::api::events::vehicle::{
    vehicle_damage::VehicleDamageEvent, vehicle_exit::VehicleExitEvent,
};
use crate::plugin::api::events::world::generic_game::GenericGameEvent;
use crate::world::World;
use pumpkin_data::damage::DamageType;
use pumpkin_data::{Block, game_event::GameEvent};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::chunk::ChunkData;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const CENTER: Vector3<f64> = Vector3::new(8.5, 64.0, 8.5);

async fn vehicle_world(
    folder: &tempfile::TempDir,
) -> Result<(Arc<Server>, Arc<World>), Box<dyn std::error::Error>> {
    let server = test_support::server(folder).await?;
    let world = server.worlds.load().first().cloned().ok_or("No world")?;
    Ok((server, world))
}

async fn shutdown_vehicle_world(world: &World) {
    for player in world.players.load_full().iter() {
        player.client.clear_player();
        world.remove_player(player, false).await;
    }
    // Unlink silently so teardown cannot trigger a test's dismount listener.
    for entity in world.entities.load_full().iter() {
        let carrier = entity.get_entity();
        while let Some(rider) = carrier.get_first_passenger() {
            carrier.remove_passenger_sync(rider.get_entity().entity_id);
        }
        world.remove_entity(entity.as_ref());
    }
    world.level.shutdown().await;
    // Match Server::unload_world and release the level's reference back to the world.
    world.level.world_portal.store(Arc::new(None));
}

fn mount_pig(world: &Arc<World>, vehicle: &Arc<dyn EntityBase>) -> Arc<PigEntity> {
    let rider = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(rider.clone());
    vehicle
        .get_entity()
        .add_passenger(vehicle.clone(), rider.clone());
    assert_mounted(vehicle.get_entity(), rider.get_entity());
    rider
}

fn assert_mounted(vehicle: &Entity, rider: &Entity) {
    assert!(vehicle.has_passenger(rider.entity_id));
    assert_ne!(
        rider.bedrock_flags.load(Ordering::Relaxed) & (1i64 << entity_data_flag::RIDING),
        0
    );
    assert_eq!(
        rider
            .get_vehicle()
            .map(|mount| mount.get_entity().entity_id),
        Some(vehicle.entity_id)
    );
}

struct RemountDuringExit {
    vehicle: Arc<dyn EntityBase>,
    rider: Arc<PigEntity>,
    ran: AtomicBool,
}

impl EventRwHandler<EntityDismountEvent> for RemountDuringExit {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityDismountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let vehicle = self.vehicle.get_entity();
            let rider = self.rider.get_entity();
            if event.entity_id == rider.entity_id && event.dismounted_id == vehicle.entity_id {
                self.ran.store(true, Ordering::Relaxed);
                vehicle.remove_passenger_sync(rider.entity_id);
                assert!(vehicle.add_passenger_forced(self.vehicle.clone(), self.rider.clone()));
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_exit_preserves_an_attachment_recreated_by_a_listener() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let vehicle: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(vehicle.clone());
    let rider = mount_pig(&world, &vehicle);
    let listener = Arc::new(RemountDuringExit {
        vehicle: vehicle.clone(),
        rider: rider.clone(),
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<EntityDismountEvent, _>(listener.clone(), EventPriority::Normal, None);

    vehicle
        .get_entity()
        .remove_passenger(rider.get_entity().entity_id);
    assert!(listener.ran.load(Ordering::Relaxed));
    assert_mounted(vehicle.get_entity(), rider.get_entity());

    world.level.shutdown().await;
    Ok(())
}

pub(in crate::world) async fn bedrock_rider(
    server: &Arc<Server>,
    world: &Arc<World>,
    name: &str,
) -> Result<Arc<crate::entity::player::Player>, Box<dyn std::error::Error>> {
    use crate::entity::player::Player;
    use crate::net::{ClientPlatform, GameProfile, PlayerConfig, bedrock::nethernet::test_client};
    use arc_swap::ArcSwap;
    use pumpkin_util::GameMode;

    let client = test_client(server).await?;
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::Bedrock(client)),
        GameProfile {
            id: uuid::Uuid::new_v4(),
            name: name.into(),
            properties: ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        },
        PlayerConfig::default(),
        world,
        GameMode::Survival,
    ));
    player.get_entity().set_pos(CENTER);
    player.set_client_loaded(true);
    world.add_player(&player)?;
    Ok(player)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_vehicle_interaction_switches_mounts_after_an_allowed_exit() -> TestResult {
    use pumpkin_data::item_stack::ItemStack;

    struct VetoExit(AtomicBool);
    impl EventRwHandler<EntityDismountEvent> for VetoExit {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityDismountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.cancelled = self.0.load(Ordering::Relaxed);
            })
        }
    }

    for cart_target in [false, true] {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        let (rider, _peer) = java_rider(&server, &world, "VehicleRider")?;
        let player = rider.get_entity();
        player.set_pos(CENTER);
        let start = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        let destination = CENTER.add_raw(2.0, 0.0, 0.0);
        let target: Arc<dyn EntityBase> = if cart_target {
            Arc::new(AbstractMinecart::new(
                world.clone(),
                destination,
                MinecartType::Rideable,
            ))
        } else {
            Arc::new(BoatEntity::new(Entity::new(
                world.clone(),
                destination,
                &EntityType::BAMBOO_CHEST_RAFT,
            )))
        };
        world.spawn_entity(start.clone());
        world.spawn_entity(target.clone());
        let old = start.get_entity();
        old.add_passenger(start.clone(), rider.clone());
        assert_mounted(old, player);
        let veto = Arc::new(VetoExit(AtomicBool::new(true)));
        server
            .plugin_manager
            .register_blocking::<EntityDismountEvent, _>(veto.clone(), EventPriority::Normal, None);
        let mut hand = ItemStack::EMPTY.clone();
        let old_id = rider.teleport_id_count.load(Ordering::Relaxed);

        assert_eq!(target.interact(&rider, &mut hand), cart_target);
        assert_mounted(old, player);
        assert!(!target.get_entity().has_passengers());
        assert_eq!(rider.teleport_id_count.load(Ordering::Relaxed), old_id);

        veto.0.store(false, Ordering::Relaxed);
        let veto_mount = Arc::new(VetoMount(AtomicBool::new(true)));
        server
            .plugin_manager
            .register_blocking::<EntityMountEvent, _>(
                veto_mount.clone(),
                EventPriority::Normal,
                None,
            );
        let old_cooldown = player.riding_cooldown.load(Ordering::Relaxed);
        assert_eq!(target.interact(&rider, &mut hand), cart_target);
        assert_mounted(old, player);
        assert!(!target.get_entity().has_passengers());
        assert_eq!(player.riding_cooldown.load(Ordering::Relaxed), old_cooldown);
        assert_eq!(rider.teleport_id_count.load(Ordering::Relaxed), old_id);

        veto_mount.0.store(false, Ordering::Relaxed);
        assert!(target.interact(&rider, &mut hand));
        assert!(!old.has_passengers());
        assert_mounted(target.get_entity(), player);
        world.level.shutdown().await;
    }
    Ok(())
}

async fn bedrock_links(bedrock: &crate::entity::player::Player) -> TestResult<Vec<(i64, i64, u8)>> {
    use pumpkin_protocol::{
        Packet, bedrock::client::CSetActorLink, codec::var_uint::VarUInt, serial::PacketRead,
    };
    let mut links = Vec::new();
    for packet in
        crate::net::bedrock::nethernet::test_packets(bedrock.client.bedrock().ok_or("Bedrock")?)
            .await
    {
        let mut data = packet.as_ref();
        if VarUInt::read(&mut data)?.0 as i32 == CSetActorLink::PACKET_ID {
            use pumpkin_protocol::codec::var_long::VarLong;
            links.push((
                VarLong::read(&mut data)?.0,
                VarLong::read(&mut data)?.0,
                u8::read(&mut data)?,
            ));
        }
    }
    Ok(links)
}

fn riding_flags_of(mut data: &[u8], id: i32) -> Option<i64> {
    use pumpkin_protocol::{
        bedrock::client::set_actor_data::{MetadataValue, entity_data_key},
        codec::{var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
        serial::PacketRead,
    };
    let kind = MetadataValue::Int64(0).type_id();
    if VarULong::read(&mut data).ok()?.0 != id as u64
        || VarUInt::read(&mut data).ok()?.0 != 1
        || VarUInt::read(&mut data).ok()?.0 != entity_data_key::FLAGS
        || VarUInt::read(&mut data).ok()?.0 != kind
        || u8::read(&mut data).ok()? != kind as u8
    {
        return None;
    }
    Some(VarLong::read(&mut data).ok()?.0)
}

async fn queued_riding_flags(client: &crate::net::bedrock::BedrockClient, id: i32) -> Vec<i64> {
    use crate::net::bedrock::nethernet::test_packets;
    use pumpkin_protocol::{
        Packet, bedrock::client::CSetActorData, codec::var_uint::VarUInt, serial::PacketRead,
    };
    test_packets(client)
        .await
        .iter()
        .filter_map(|packet| {
            let mut data = packet.as_ref();
            if VarUInt::read(&mut data).ok()?.0 as i32 != CSetActorData::PACKET_ID {
                return None;
            }
            riding_flags_of(data, id)
        })
        .collect::<Vec<_>>()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_dismount_retries_interrupted_flags_on_a_clean_player_tracker_tick() -> TestResult {
    use crate::{entity::player::Player, net::bedrock::nethernet::test_packets};
    use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key;
    use pumpkin_protocol::{Packet, bedrock::client::CSetActorData};

    use pumpkin_protocol::bedrock::client::set_actor_data::{MetadataValue, SyncedActorDataList};

    struct Interrupt(Arc<Player>, AtomicUsize);
    impl EventRwHandler<PacketSentEvent> for Interrupt {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id != CSetActorData::PACKET_ID
                    || riding_flags_of(&event.payload, self.0.entity_id()).is_none()
                {
                    return;
                }
                let attempt = self.1.fetch_add(1, Ordering::Relaxed);
                if attempt < 2 {
                    let rider = self.0.get_entity();
                    rider
                        .bedrock_flags
                        .fetch_xor(1i64 << entity_data_flag::SNEAKING, Ordering::Relaxed);
                    if attempt == 1 {
                        // Queue the newer flags on another thread before the older retry lands.
                        std::thread::scope(|scope| {
                            scope.spawn(|| {
                                let mut data = SyncedActorDataList::new();
                                data.set(
                                    entity_data_key::FLAGS,
                                    MetadataValue::Int64(
                                        rider.bedrock_flags.load(Ordering::Relaxed),
                                    ),
                                );
                                rider.send_bedrock_actor_data(&data);
                            });
                        });
                    }
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let player = bedrock_rider(&server, &world, "Rider").await?;
    let client = player.client.bedrock().ok_or("Bedrock")?;
    client.set_player(player.clone());
    world
        .entity_tracker
        .add_entity(&(player.clone() as Arc<dyn EntityBase>), &world);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    boat.get_entity()
        .add_passenger_silently(boat.clone(), player.clone());
    // Drain setup packets before observing the dismount.
    let _ = test_packets(client).await;
    server.plugin_manager.register_blocking(
        Arc::new(Interrupt(player.clone(), AtomicUsize::new(0))),
        EventPriority::Normal,
        None,
    );
    assert!(
        boat.get_entity()
            .remove_passenger_before_teleport(player.entity_id())
    );
    let flags = player.get_entity().bedrock_flags.load(Ordering::Relaxed);
    let interrupted = flags ^ (1i64 << entity_data_flag::SNEAKING);
    let before = queued_riding_flags(client, player.entity_id()).await;
    player.get_entity().synched_data.clear_dirty();
    world.entity_tracker.update_all(&world);
    let repair = queued_riding_flags(client, player.entity_id()).await;
    world.entity_tracker.update_all(&world);
    let subsequent = queued_riding_flags(client, player.entity_id()).await;
    client.clear_player();
    assert_eq!(before, [flags, flags, interrupted]);
    assert_eq!(repair, [flags]);
    assert!(subsequent.is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_switch_does_not_wait_for_a_java_seat_teleport() -> TestResult {
    use pumpkin_data::item_stack::ItemStack;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let player = bedrock_rider(&server, &world, "Rider").await?;
    player
        .watched_section
        .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
            Vector2::new(0, 0),
            std::num::NonZeroU8::new(4).ok_or("view")?,
        ));
    let pending = || {
        *player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    assert!(pending().is_none());
    let initial = player.teleport_id_count.load(Ordering::Acquire);
    let mut hand = ItemStack::EMPTY.clone();
    let mut boats = Vec::new();
    for offset in [0.0, 2.0] {
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER.add_raw(offset, 0.0, 0.0),
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        assert!(boat.interact(&player, &mut hand));
        assert_mounted(boat.get_entity(), player.get_entity());
        assert!(pending().is_none());
        assert_eq!(player.teleport_id_count.load(Ordering::Acquire), initial);
        boats.push(boat);
    }
    let rider = i64::from(player.entity_id());
    let first = i64::from(boats[0].get_entity().entity_id);
    let second = i64::from(boats[1].get_entity().entity_id);
    assert_eq!(
        bedrock_links(&player).await?,
        [(first, rider, 1), (first, rider, 0), (second, rider, 1)]
    );
    assert!(!boats[0].get_entity().has_passengers());
    assert!(boats[1].get_entity().remove_passenger(player.entity_id()));
    assert!(pending().is_some_and(|(_, pos)| pos == player.get_entity().pos.load()));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_switch_keeps_source_when_destination_fills_during_mount_event() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (rider, _peer) = java_rider(&server, &world, "VehicleRider")?;
    let source = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let position = CENTER.add_raw(2.0, 0.0, 0.0);
    let target = Arc::new(AbstractMinecart::new(
        world.clone(),
        position,
        MinecartType::Rideable,
    ));
    assert!(world.spawn_entity(source.clone()));
    assert!(world.spawn_entity(target.clone()));
    rider.get_entity().set_pos(CENTER);
    source
        .get_entity()
        .add_passenger(source.clone(), rider.clone());

    assert_mounted(source.get_entity(), rider.get_entity());
    let occupant = PigEntity::new(Entity::new(world.clone(), position, &EntityType::PIG));
    assert!(world.spawn_entity(occupant.clone()));
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(
            Arc::new(FillLastSeat {
                original: rider.entity_id(),
                vehicle: target.clone(),
                competitor: occupant.clone(),
            }),
            EventPriority::Normal,
            None,
        );

    assert!(target.interact(
        &rider,
        &mut pumpkin_data::item_stack::ItemStack::EMPTY.clone()
    ));
    assert_mounted(source.get_entity(), rider.get_entity());
    assert_mounted(target.get_entity(), occupant.get_entity());
    world.level.shutdown().await;
    Ok(())
}

struct FillLastSeat {
    vehicle: Arc<dyn EntityBase>,
    competitor: Arc<PigEntity>,
    original: i32,
}

impl EventRwHandler<EntityMountEvent> for FillLastSeat {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.original
                && event.mount_id == self.vehicle.get_entity().entity_id
            {
                self.vehicle
                    .get_entity()
                    .add_passenger(self.vehicle.clone(), self.competitor.clone());
            }
        })
    }
}

struct InvertMountFromListener {
    rider: Arc<dyn EntityBase>,
    mount: Arc<dyn EntityBase>,
}

impl EventRwHandler<EntityMountEvent> for InvertMountFromListener {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.rider.get_entity().entity_id
                && event.mount_id == self.mount.get_entity().entity_id
            {
                self.rider
                    .get_entity()
                    .add_passenger(self.rider.clone(), self.mount.clone());
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_mount_rechecks_ancestry_after_callbacks() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let rider = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let mount = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(rider.clone());
    world.spawn_entity(mount.clone());
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(
            Arc::new(InvertMountFromListener {
                rider: rider.clone(),
                mount: mount.clone(),
            }),
            EventPriority::Normal,
            None,
        );

    mount
        .get_entity()
        .add_passenger(mount.clone(), rider.clone());
    assert!(!rider.get_entity().has_vehicle());
    assert!(!mount.get_entity().has_passengers());
    assert_mounted(rider.get_entity(), mount.get_entity());
    world.level.shutdown().await;
    Ok(())
}

fn reject_changed_animal_mount<M: EntityBase + ?Sized + 'static>(
    server: &Arc<Server>,
    player: &Arc<crate::entity::player::Player>,
    animal: &Arc<M>,
    change: impl FnOnce(&Arc<M>, &Arc<crate::entity::player::Player>) + Send + 'static,
) {
    use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;

    struct ChangeOnMount {
        target: i32,
        change: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl EventRwHandler<EntityMountEvent> for ChangeOnMount {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityMountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.mount_id == self.target {
                    let change = self
                        .change
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take();
                    if let Some(change) = change {
                        change();
                    }
                }
            })
        }
    }

    let target = animal.clone();
    let rider = player.clone();
    let listener = Arc::new(ChangeOnMount {
        target: animal.get_entity().entity_id,
        change: Mutex::new(Some(Box::new(move || change(&target, &rider)))),
    });
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(listener.clone(), EventPriority::Normal, None);
    // Vanilla consumes the interaction even when startRiding fails.
    assert!(animal.interact(
        player,
        &mut pumpkin_data::item_stack::ItemStack::EMPTY.clone()
    ));
    assert!(
        listener
            .change
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    assert!(!player.get_entity().has_vehicle());
    assert!(!animal.get_entity().has_passenger(player.entity_id()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn animal_mount_revalidates_both_sides_of_the_interaction() -> TestResult {
    use pumpkin_data::{data_component_impl::EquipmentSlot, item_stack::ItemStack};

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (java, _peer) = java_rider(&server, &world, "JavaRider")?;
    let bedrock = bedrock_rider(&server, &world, "BedrockRider").await?;
    for player in [&java, &bedrock] {
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        assert!(world.spawn_entity(pig.clone()));
        pig.mob_entity.read_legacy_saddle(true);
        let rider = player.get_entity();
        rider.set_pos(CENTER);

        reject_changed_animal_mount(&server, player, &pig, |_, player| {
            player.get_entity().set_pos(CENTER.add_raw(0.5, 0.0, 0.0));
        });
        assert_eq!(rider.pos.load(), CENTER.add_raw(0.5, 0.0, 0.0));
        rider.set_pos(CENTER);
        reject_changed_animal_mount(&server, player, &pig, |pig, _| {
            pig.get_entity().set_pos(CENTER.add_raw(12.0, 0.0, 0.0));
        });
        pig.get_entity().set_pos(CENTER);
        reject_changed_animal_mount(&server, player, &pig, |_, player| {
            player.get_entity().set_pose(EntityPose::Crouching);
        });
        assert_eq!(rider.pose.load(), EntityPose::Crouching);
        rider.set_pose(EntityPose::Standing);
        reject_changed_animal_mount(&server, player, &pig, |_, player| {
            player.request_teleport(CENTER, 0.0, 0.0);
        });
        reject_changed_animal_mount(&server, player, &pig, |pig, _| {
            pig.mob_entity
                .set_item_slot(&EquipmentSlot::SADDLE, ItemStack::EMPTY.clone());
        });
        pig.mob_entity.read_legacy_saddle(true);
        assert!(pig.interact(player, &mut ItemStack::EMPTY.clone()));
        assert_mounted(pig.get_entity(), rider);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn animal_mount_rechecks_equipment_and_taming_after_callbacks() -> TestResult {
    use crate::entity::passive::{
        happy_ghast::HappyGhastEntity, nautilus::NautilusEntity, strider::StriderEntity,
        tamable::TamableAnimal,
    };
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let player = bedrock_rider(&server, &world, "Rider").await?;
    let strider = StriderEntity::new(Entity::new(world.clone(), CENTER, &EntityType::STRIDER));
    assert!(world.spawn_entity(strider.clone()));
    strider.mob_entity.read_legacy_saddle(true);
    reject_changed_animal_mount(&server, &player, &strider, |strider, _| {
        strider
            .mob_entity
            .set_item_slot(&EquipmentSlot::SADDLE, ItemStack::EMPTY.clone());
    });

    let ghast = HappyGhastEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HAPPY_GHAST));
    assert!(world.spawn_entity(ghast.clone()));
    ghast.mob_entity.set_item_slot(
        &EquipmentSlot::BODY,
        ItemStack::new(1, &Item::WHITE_HARNESS),
    );
    reject_changed_animal_mount(&server, &player, &ghast, |ghast, _| {
        ghast
            .mob_entity
            .set_item_slot(&EquipmentSlot::BODY, ItemStack::EMPTY.clone());
    });

    let nautilus = NautilusEntity::new(Entity::new(world.clone(), CENTER, &EntityType::NAUTILUS));
    assert!(world.spawn_entity(nautilus.clone()));
    nautilus.set_tame(true);
    reject_changed_animal_mount(&server, &player, &nautilus, |nautilus, _| {
        nautilus.set_tame(false);
    });
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_boarding_an_occupied_boat_takes_the_controls() -> TestResult {
    use pumpkin_data::item_stack::ItemStack;
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::BAMBOO_RAFT,
    )));
    world.spawn_entity(boat.clone());
    let hull = boat.get_entity();
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(pig.clone());
    hull.add_passenger(boat.clone(), pig);
    assert!(boat.get_controlling_passenger().is_none());
    let (driver, _peer) = java_rider(&server, &world, "Notch")?;
    driver.get_entity().set_pos(CENTER);
    assert!(boat.interact(&driver, &mut ItemStack::EMPTY.clone()));
    assert_eq!(
        boat.get_controlling_passenger()
            .map(|rider| rider.get_entity().entity_id),
        Some(driver.entity_id())
    );
    world.level.shutdown().await;
    Ok(())
}

struct VetoMount(AtomicBool);
impl EventRwHandler<EntityMountEvent> for VetoMount {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.cancelled = self.0.load(Ordering::Relaxed);
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ride_mount_reports_failure_if_mount_listener_vetoes_attachment() -> TestResult {
    use crate::command::CommandSender;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let observer = Arc::new(VetoMount(AtomicBool::new(true)));
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(observer.clone(), EventPriority::Normal, None);
    let source = CommandSender::Console.into_source(&server).with_silent();
    let mount = || {
        server.command_dispatcher.load().execute_input(
            "ride Notch mount @e[type=minecraft:oak_boat,limit=1]",
            &source,
        )
    };

    assert!(mount().is_err());
    assert!(!rider.get_entity().has_vehicle());
    assert!(!boat.get_entity().has_passengers());

    observer.0.store(false, Ordering::Relaxed);
    assert_eq!(mount().map_err(|error| error.message.get_text())?, 1);
    assert_mounted(boat.get_entity(), rider.get_entity());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn player_can_board_again_right_after_leaving() -> TestResult {
    use crate::entity::decoration::cushion::CushionEntity;
    use pumpkin_data::item_stack::ItemStack;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let cushion = Arc::new(CushionEntity::new(
        Entity::new(world.clone(), CENTER, &EntityType::CUSHION),
        0,
    ));
    world.spawn_entity(cushion.clone());
    player.get_entity().set_pos(CENTER);
    let mut hand = ItemStack::EMPTY.clone();
    assert!(cushion.interact(&player, &mut hand));
    assert!(cushion.has_passenger(player.as_ref()));
    assert!(!cushion.interact(&player, &mut hand));
    assert!(player.get_entity().stop_riding());
    assert!(cushion.interact(&player, &mut hand));
    assert!(cushion.has_passenger(player.as_ref()));
    world.level.shutdown().await;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PortalRemount {
    Sleeping,
    Allowed,
    Teleport,
    Exit,
    Never,
}

struct PassengerTeleportListener {
    vehicle: Arc<dyn EntityBase>,
    rider: Arc<crate::entity::player::Player>,
    remount: PortalRemount,
    cancelled: AtomicBool,
    exit: AtomicBool,
}

impl PassengerTeleportListener {
    fn replace_attachment(&self) {
        let vehicle = self.vehicle.get_entity();
        if self.rider.get_entity().has_vehicle() {
            vehicle.remove_passenger_sync(self.rider.entity_id());
        }
        assert!(vehicle.add_passenger_forced(self.vehicle.clone(), self.rider.clone()));
    }
}

impl EventRwHandler<crate::plugin::api::events::player::player_teleport::PlayerTeleportEvent>
    for PassengerTeleportListener
{
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::player::player_teleport::PlayerTeleportEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if Arc::ptr_eq(&event.player, &self.rider) {
                self.cancelled.store(true, Ordering::Relaxed);
                event.cancelled = !matches!(
                    self.remount,
                    PortalRemount::Allowed | PortalRemount::Sleeping
                );
                if self.remount == PortalRemount::Sleeping {
                    // Portal admission precedes the listener. Sleep begins during the event.
                    self.rider.sleep(self.rider.get_entity().block_pos.load());
                    self.replace_attachment();
                    assert!(self.rider.is_sleeping());
                }
                if matches!(
                    self.remount,
                    PortalRemount::Teleport | PortalRemount::Allowed
                ) {
                    self.replace_attachment();
                    if self.remount == PortalRemount::Allowed {
                        self.rider.get_entity().set_pos(CENTER);
                    }
                }
            }
        })
    }
}

impl EventRwHandler<EntityDismountEvent> for PassengerTeleportListener {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityDismountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.rider.entity_id() {
                self.exit.store(true, Ordering::Relaxed);
                event.cancelled = true;
                if self.remount == PortalRemount::Exit {
                    self.replace_attachment();
                }
            }
        })
    }
}

async fn check_passenger_teleport(remount: PortalRemount) -> TestResult {
    use crate::{
        plugin::api::events::player::player_teleport::{PlayerTeleportEvent, TeleportCause},
        world::portal::TeleportTransition,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, _peer) = java_rider(&server, &world, "PortalRider")?;
    rider.get_entity().set_pos(CENTER);
    let viewer = bedrock_rider(&server, &world, "Viewer").await?;
    viewer
        .watched_section
        .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
            Vector2::new(0, 0),
            std::num::NonZeroU8::new(4).ok_or("view")?,
        ));
    let client = viewer.client.bedrock().ok_or("Bedrock")?;
    world
        .entity_tracker
        .add_entity(&(rider.clone() as Arc<dyn EntityBase>), &world);
    world
        .entity_tracker
        .get_tracked_entity(rider.entity_id())
        .ok_or("rider tracker")?
        .add_pairing(&viewer);
    let vehicle: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(vehicle.clone());
    let carrier = vehicle.get_entity();
    assert!(carrier.add_passenger(vehicle.clone(), rider.clone()));
    assert_mounted(carrier, rider.get_entity());
    let riding = 1i64 << entity_data_flag::RIDING;
    let mounted = queued_riding_flags(client, rider.entity_id()).await;
    assert!(mounted.last().is_some_and(|flags| flags & riding != 0));
    let listener = Arc::new(PassengerTeleportListener {
        vehicle: vehicle.clone(),
        rider: rider.clone(),
        remount,
        cancelled: AtomicBool::new(false),
        exit: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PlayerTeleportEvent, _>(listener.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<EntityDismountEvent, _>(listener.clone(), EventPriority::Normal, None);

    let destination = CENTER.add_raw(4.0, 0.0, 0.0);
    Entity::complete_portal_teleport(
        &world,
        &vehicle,
        TeleportCause::NetherPortal,
        TeleportTransition {
            new_world: world.clone(),
            position: destination,
            yaw: None,
            pitch: None,
            relative_rotation: false,
            missing_respawn_block: false,
            portal_ticket: None,
        },
    );

    assert_eq!(carrier.pos.load(), destination);
    assert!(listener.cancelled.load(Ordering::Relaxed));
    assert_eq!(
        listener.exit.load(Ordering::Relaxed),
        matches!(remount, PortalRemount::Exit | PortalRemount::Never)
    );
    if remount == PortalRemount::Never {
        assert!(!carrier.has_passengers());
        assert!(!rider.get_entity().has_vehicle());
    } else {
        assert_mounted(carrier, rider.get_entity());
    }
    if remount == PortalRemount::Allowed {
        assert_eq!(rider.get_entity().pos.load(), CENTER);
    }
    // After a clean tracker tick, the last flags must reflect any callback remount.
    rider.get_entity().synched_data.clear_dirty();
    world.entity_tracker.update_all(&world);
    let flags = queued_riding_flags(client, rider.entity_id()).await;
    let latest = *flags.last().ok_or("missing Bedrock riding flags")?;
    assert_eq!(latest & riding != 0, remount != PortalRemount::Never);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_passenger_teleport_preserves_remount_in_teleport_event() -> TestResult {
    check_passenger_teleport(PortalRemount::Teleport).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_passenger_teleport_preserves_remount_in_exit_event() -> TestResult {
    check_passenger_teleport(PortalRemount::Exit).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_passenger_teleport_unlinks_original_ride_despite_exit_veto() -> TestResult {
    check_passenger_teleport(PortalRemount::Never).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_players_reset_fall_distance_on_both_editions() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (driver, _peer) = java_rider(&server, &world, "Driver")?;
    let rider = bedrock_rider(&server, &world, "Rider").await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    boat.get_entity()
        .add_passenger_silently(boat.clone(), driver.clone());
    boat.get_entity()
        .add_passenger_silently(boat.clone(), rider.clone());
    assert!(
        driver
            .get_entity()
            .get_controlled_vehicle()
            .is_some_and(|vehicle| std::ptr::eq(vehicle.get_entity(), boat.get_entity()))
    );
    assert!(rider.get_entity().get_controlled_vehicle().is_none());
    for active in [false, true] {
        for player in [&driver, &rider] {
            assert_mounted(boat.get_entity(), player.get_entity());
            player.get_entity().fall_distance.store(9.0);
        }
        if active {
            crate::world::tick_passengers(
                boat.as_ref(),
                &rustc_hash::FxHashSet::default(),
                &server,
            );
        } else {
            crate::entity::ride_tick_riders(boat.as_ref());
        }
        let distances = [&driver, &rider].map(|player| {
            assert_mounted(boat.get_entity(), player.get_entity());
            player.get_entity().fall_distance.load()
        });
        assert_eq!(distances, [0.0, 0.0]);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nested_riders_follow_seat_order_and_cannot_carry_their_root() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&directory).await?;
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let front = mount_pig(&world, &boat);
    let back = mount_pig(&world, &boat);
    let nested = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(nested.clone());
    assert!(Entity::start_riding(nested.clone(), front.clone(), true));
    assert!(!Entity::start_riding(boat.clone(), nested.clone(), true));
    assert_eq!(
        nested.get_entity().root_vehicle_id(),
        boat.get_entity().entity_id
    );
    assert_eq!(
        boat.get_entity()
            .get_indirect_passengers()
            .map(|rider| rider.get_entity().entity_id)
            .collect::<Vec<_>>(),
        [
            front.get_entity().entity_id,
            nested.get_entity().entity_id,
            back.get_entity().entity_id
        ]
    );
    crate::entity::ride_tick_riders(boat.as_ref());
    let before = nested.get_entity().pos.load();
    boat.get_entity().set_pos(CENTER.add_raw(2.0, 0.0, 0.0));
    crate::entity::ride_tick_riders(boat.as_ref());
    assert_eq!(
        nested.get_entity().pos.load(),
        before.add_raw(2.0, 0.0, 0.0)
    );
    assert!(boat.get_entity().eject_passengers());
    assert!(!boat.get_entity().has_passengers());
    assert!(!front.get_entity().has_vehicle());
    assert!(!back.get_entity().has_vehicle());
    assert_mounted(front.get_entity(), nested.get_entity());
    world.level.shutdown().await;
    Ok(())
}

fn activate_origin_chunk(world: &World) {
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    *world
        .active_chunks
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Arc::new(std::iter::once(chunk).collect());
}

fn vehicle_drops(world: &World) -> Vec<(&'static pumpkin_data::item::Item, u8)> {
    use crate::entity::item::ItemEntity;
    world
        .entities
        .load()
        .iter()
        .filter_map(|entity| {
            let item = entity.cast_any().downcast_ref::<ItemEntity>()?;
            let stack = item
                .get_item_stack()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            Some((stack.get_item(), stack.item_count))
        })
        .collect()
}

struct RemoveOnDamage(Arc<dyn EntityBase>);
impl EventRwHandler<VehicleDamageEvent> for RemoveOnDamage {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut VehicleDamageEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.vehicle_id == self.0.get_entity().entity_id {
                self.0.get_entity().remove();
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_hit_is_consumed_when_a_damage_listener_removes_the_boat() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    server
        .plugin_manager
        .register_blocking::<VehicleDamageEvent, _>(
            Arc::new(RemoveOnDamage(boat.clone())),
            EventPriority::Normal,
            None,
        );
    assert!(boat.damage(boat.as_ref(), 5.0, DamageType::GENERIC));
    assert!(boat.get_entity().is_removed());
    assert_eq!(boat.vehicle.get_hurt_time(), 0);
    world.level.shutdown().await;
    Ok(())
}

use crate::plugin::api::events::vehicle::vehicle_destroy::VehicleDestroyEvent;

struct DestroyOnce(Arc<dyn EntityBase>, AtomicBool);
impl EventRwHandler<VehicleDestroyEvent> for DestroyOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut VehicleDestroyEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.vehicle_id == self.0.get_entity().entity_id
                && !self.1.swap(true, Ordering::Relaxed)
            {
                self.0.damage(self.0.as_ref(), 5.0, DamageType::GENERIC);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_hit_is_consumed_when_destroy_listener_already_dropped_the_hull() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    let listener = Arc::new(DestroyOnce(boat.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<VehicleDestroyEvent, _>(listener.clone(), EventPriority::Normal, None);
    assert!(boat.damage(boat.as_ref(), 5.0, DamageType::GENERIC));
    assert!(listener.1.load(Ordering::Relaxed));
    assert!(boat.get_entity().is_removed());
    assert_eq!(
        vehicle_drops(&world),
        [(&pumpkin_data::item::Item::OAK_BOAT, 1)]
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_hit_is_consumed_after_damage_game_event_removes_vehicle() -> TestResult {
    struct RemoveOnWobble(Arc<dyn EntityBase>);
    impl EventRwHandler<GenericGameEvent> for RemoveOnWobble {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::EntityDamage.name()
                    && !self.0.get_entity().is_removed()
                {
                    self.0.get_entity().remove();
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let vehicles: [Arc<dyn EntityBase>; 2] = [
        Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        ))),
        Arc::new(AbstractMinecart::new(
            world.clone(),
            CENTER,
            MinecartType::Rideable,
        )),
    ];
    for vehicle in vehicles {
        assert!(world.spawn_entity(vehicle.clone()));
        server
            .plugin_manager
            .register_blocking::<GenericGameEvent, _>(
                Arc::new(RemoveOnWobble(vehicle.clone())),
                EventPriority::Normal,
                None,
            );
        let absorbed = vehicle.damage(vehicle.as_ref(), 5.0, DamageType::GENERIC);
        assert!(vehicle.get_entity().is_removed());
        assert!(absorbed);
    }
    assert!(vehicle_drops(&world).is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_switch_resets_shulker_body_yaw_only_on_success() -> TestResult {
    use crate::entity::mob::shulker::ShulkerEntity;
    struct SwitchAgain(Arc<ShulkerEntity>, Arc<AbstractMinecart>, AtomicBool);
    impl EventRwHandler<GenericGameEvent> for SwitchAgain {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::EntityDismount.name()
                    && !self.2.swap(true, Ordering::Relaxed)
                {
                    assert_eq!(self.0.get_entity().body_yaw.load(), 0.0);
                    assert!(Entity::start_riding(self.0.clone(), self.1.clone(), true));
                    self.0.get_entity().body_yaw.store(83.0);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let rider = ShulkerEntity::new(Entity::new(world.clone(), CENTER, &EntityType::SHULKER));
    let cart = || {
        Arc::new(AbstractMinecart::new(
            world.clone(),
            CENTER,
            MinecartType::Rideable,
        ))
    };
    let source = cart();
    let target = cart();
    for vehicle in [&source, &target] {
        assert!(world.spawn_entity(vehicle.clone()));
    }
    assert!(world.spawn_entity(rider.clone()));
    assert!(Entity::start_riding(rider.clone(), source.clone(), true));
    rider.get_entity().body_yaw.store(42.0);
    let veto = Arc::new(VetoMount(AtomicBool::new(true)));
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(veto.clone(), EventPriority::Normal, None);
    assert!(!Entity::start_riding(rider.clone(), target.clone(), true));
    assert_mounted(source.get_entity(), rider.get_entity());
    veto.0.store(false, Ordering::Relaxed);
    assert_eq!(rider.get_entity().body_yaw.load(), 42.0);
    assert!(Entity::start_riding(rider.clone(), target.clone(), true));
    assert_eq!(rider.get_entity().body_yaw.load(), 0.0);
    let replacement = cart();
    assert!(world.spawn_entity(replacement.clone()));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(
            Arc::new(SwitchAgain(
                rider.clone(),
                replacement.clone(),
                AtomicBool::new(false),
            )),
            EventPriority::Normal,
            None,
        );
    rider.get_entity().body_yaw.store(42.0);
    assert!(!Entity::start_riding(rider.clone(), source.clone(), true));
    assert_mounted(replacement.get_entity(), rider.get_entity());
    assert_eq!(rider.get_entity().body_yaw.load(), 83.0);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minecart_vehicle_hit_stops_after_removal_during_damage_or_destruction() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let spawn = || {
        let cart = Arc::new(AbstractMinecart::new(
            world.clone(),
            CENTER,
            MinecartType::Rideable,
        ));
        world.spawn_entity(cart.clone());
        cart
    };
    let drops = || {
        world
            .entities
            .load()
            .iter()
            .filter(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
            .count()
    };
    let removed = spawn();
    server
        .plugin_manager
        .register_blocking::<VehicleDamageEvent, _>(
            Arc::new(RemoveOnDamage(removed.clone())),
            EventPriority::Normal,
            None,
        );
    assert!(removed.damage(removed.as_ref(), 5.0, DamageType::GENERIC));
    assert!(removed.get_entity().is_removed());
    assert_eq!(removed.vehicle.get_hurt_time(), 0);
    assert_eq!(drops(), 0);

    let destroyed = spawn();
    let listener = Arc::new(DestroyOnce(destroyed.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<VehicleDestroyEvent, _>(listener.clone(), EventPriority::Normal, None);
    destroyed.damage(destroyed.as_ref(), 5.0, DamageType::GENERIC);
    assert!(listener.1.load(Ordering::Relaxed));
    assert!(destroyed.get_entity().is_removed());
    assert_eq!(drops(), 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minecart_vehicle_and_boat_ignore_mob_blast_damage_and_impulse_without_griefing()
-> TestResult {
    use crate::world::{BlockInteraction, Explosion};

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let cart = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER.add_raw(-1.6, 0.0, 0.0),
        MinecartType::Rideable,
    ));
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(1.6, 0.0, 0.0),
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(cart.clone());
    world.spawn_entity(boat.clone());
    let owner = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    let blast =
        Explosion::new(1.0, CENTER, BlockInteraction::Keep).with_indirect_source(Some(owner));
    let (player, _peer) = java_rider(&server, &world, "Shooter")?;
    player.get_entity().set_pos(CENTER.add_raw(6.0, 0.0, 0.0));
    let player_blast =
        Explosion::new(1.0, CENTER, BlockInteraction::Keep).with_source(player.as_ref());
    for enabled in [false, true] {
        world.level_info.rcu(|current| {
            let mut info = (**current).clone();
            info.game_rules.mob_griefing = enabled;
            info
        });
        assert!(!boat.ignore_explosion(&player_blast, &world));
        assert!(!cart.ignore_explosion(&player_blast, &world));
        blast.explode(&world);
        for vehicle in [&cart.vehicle, &boat.vehicle] {
            assert_eq!(vehicle.get_damage() > 0.0, enabled);
            assert_eq!(
                vehicle.entity.velocity.load() != Vector3::default(),
                enabled
            );
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn damaged_vehicles_drop_named_items_at_the_exact_vehicle_position() -> TestResult {
    use crate::entity::{RemovalReason, item::ItemEntity};
    use pumpkin_data::{damage::DamageType, data_component_impl::CustomNameImpl, item::Item};
    use pumpkin_util::text::TextComponent;

    let folder = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let pos = Vector3::new(8.99, 64.125, 8.01);
    let vehicles: [(Arc<dyn EntityBase>, &Item); 2] = [
        (
            Arc::new(BoatEntity::new(Entity::new(
                world.clone(),
                pos,
                &EntityType::OAK_BOAT,
            ))),
            &Item::OAK_BOAT,
        ),
        (
            Arc::new(AbstractMinecart::new(
                world.clone(),
                pos,
                MinecartType::Rideable,
            )),
            &Item::MINECART,
        ),
    ];
    for (vehicle, expected) in vehicles {
        assert!(world.spawn_entity(vehicle.clone()));
        vehicle
            .get_entity()
            .set_custom_name(TextComponent::text("Ferry"));
        vehicle.damage(vehicle.as_ref(), 5.0, DamageType::GENERIC);
        let entities = world.entities.load();
        let mut drops = entities
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
            .filter(|item| {
                item.get_item_stack()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_item()
                    == expected
            });
        let drop = drops.next().ok_or("missing vehicle drop")?;
        assert!(drops.next().is_none());
        assert_eq!(drop.get_entity().pos.load(), pos);
        let stack = drop
            .get_item_stack()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let name = stack
            .get_data_component::<CustomNameImpl>()
            .ok_or("missing vehicle name")?;
        assert_eq!(name.name.clone().get_text(), "Ferry");
        assert!(vehicle.get_entity().removal_reason.load() == Some(RemovalReason::Killed));
    }
    world.level.shutdown().await;
    Ok(())
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Hook {
    Dismount,
    Exit,
}

type HookCall = (Hook, i32, i32, bool);

struct ExitListener {
    veto: Mutex<Hook>,
    calls: Mutex<Vec<HookCall>>,
}

impl ExitListener {
    fn record(&self, hook: Hook, rider: i32, vehicle: i32) -> bool {
        let cancelled = *self.veto.lock().unwrap_or_else(PoisonError::into_inner) == hook;
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((hook, rider, vehicle, cancelled));
        cancelled
    }

    fn take_calls(&self) -> Vec<HookCall> {
        std::mem::take(&mut *self.calls.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl EventRwHandler<EntityDismountEvent> for ExitListener {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityDismountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.cancelled = self.record(Hook::Dismount, event.entity_id, event.dismounted_id);
        })
    }
}

impl EventRwHandler<VehicleExitEvent> for ExitListener {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut VehicleExitEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.cancelled = self.record(Hook::Exit, event.exited_id, event.vehicle_id);
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn destroying_occupied_vehicles_detaches_passengers_despite_vetoes() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let listener = Arc::new(ExitListener {
        veto: Mutex::new(Hook::Dismount),
        calls: Mutex::default(),
    });
    server
        .plugin_manager
        .register_blocking::<EntityDismountEvent, _>(listener.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<VehicleExitEvent, _>(listener.clone(), EventPriority::Normal, None);

    let mut stale_links = Vec::new();
    for (kind, veto, rider_count) in [
        (&EntityType::OAK_BOAT, Hook::Dismount, 2),
        (&EntityType::MINECART, Hook::Exit, 1),
    ] {
        *listener.veto.lock().unwrap_or_else(PoisonError::into_inner) = veto;
        let vehicle: Arc<dyn EntityBase> = if kind == &EntityType::OAK_BOAT {
            Arc::new(BoatEntity::new(Entity::new(world.clone(), CENTER, kind)))
        } else {
            Arc::new(AbstractMinecart::new(
                world.clone(),
                CENTER,
                MinecartType::Rideable,
            ))
        };
        let base = vehicle.get_entity();
        world.spawn_entity(vehicle.clone());
        let riders: Vec<_> = (0..rider_count)
            .map(|_| mount_pig(&world, &vehicle))
            .collect();
        let expected_calls: Vec<_> = riders
            .iter()
            .flat_map(|rider| {
                let rider_id = rider.get_entity().entity_id;
                [Hook::Dismount, Hook::Exit]
                    .map(|hook| (hook, rider_id, base.entity_id, veto == hook))
            })
            .collect();

        for rider in &riders {
            let entity = rider.get_entity();
            base.remove_passenger(entity.entity_id);
            assert_mounted(base, entity);
        }
        assert_eq!(listener.take_calls(), expected_calls);

        assert!(vehicle.damage(vehicle.as_ref(), 5.0, DamageType::GENERIC));
        assert!(base.is_removed());
        assert!(world.get_entity_by_id(base.entity_id).is_none());
        assert_eq!(listener.take_calls(), expected_calls);
        for rider in riders {
            let rider = rider.get_entity();
            assert!(!rider.is_removed());
            assert!(world.get_entity_by_id(rider.entity_id).is_some());
            let listed = base.has_passenger(rider.entity_id);
            let riding = rider.get_vehicle().is_some();
            assert_eq!(
                rider.bedrock_flags.load(Ordering::Relaxed) & (1i64 << entity_data_flag::RIDING),
                0
            );
            if listed || riding {
                stale_links.push((kind.resource_name, veto, listed, riding));
            }
        }
    }

    world.level.shutdown().await;
    assert!(stale_links.is_empty(), "stale mount links: {stale_links:?}");
    Ok(())
}

#[tokio::test]
async fn minecart_dismount_uses_the_next_open_exit() -> TestResult {
    use crate::entity::{ai::test_support::world, passive::snow_golem::SnowGolemEntity};

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let chunk = pumpkin_world::chunk::ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    for x in 6..=10 {
        for z in 6..=10 {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
        }
    }

    let center = Vector3::new(8.5, 64.0, 8.5);
    let cart = Arc::new(AbstractMinecart::new(
        world.clone(),
        center,
        MinecartType::Rideable,
    ));
    cart.get_entity().set_rotation(180.0, 0.0);
    let rider = SnowGolemEntity::new(Entity::new(world.clone(), center, &EntityType::SNOW_GOLEM));
    chunk.set_block_absolute_y(8, 64, 9, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 65, 9, Block::STONE.default_state.id);
    cart.get_entity().add_passenger(cart.clone(), rider.clone());
    assert!(rider.get_entity().has_vehicle());
    cart.get_entity()
        .remove_passenger(rider.get_entity().entity_id);
    assert!(!rider.get_entity().has_vehicle());
    assert_eq!(rider.get_entity().pos.load(), Vector3::new(8.5, 64.0, 7.5));

    world.level.shutdown().await;
    Ok(())
}

struct PreventVehicleDamage;

impl EventRwHandler<crate::plugin::api::events::vehicle::vehicle_damage::VehicleDamageEvent>
    for PreventVehicleDamage
{
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::vehicle::vehicle_damage::VehicleDamageEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.cancelled = true;
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_vehicle_damage_preserves_seats_and_wobble() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    server
        .plugin_manager
        .register_blocking::<VehicleDamageEvent, _>(
            Arc::new(PreventVehicleDamage),
            EventPriority::Normal,
            None,
        );
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let cart = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    let vehicles: [Arc<dyn EntityBase>; 2] = [boat.clone(), cart.clone()];
    for vehicle in vehicles {
        assert!(world.spawn_entity(vehicle.clone()));
        let rider = mount_pig(&world, &vehicle);
        assert!(!vehicle.damage(vehicle.as_ref(), 5.0, DamageType::GENERIC));
        assert!(vehicle.get_entity().is_alive());
        assert_mounted(vehicle.get_entity(), rider.get_entity());
    }
    for vehicle in [&boat.vehicle, &cart.vehicle] {
        assert_eq!(vehicle.get_hurt_time(), 0);
        assert_eq!(vehicle.get_damage(), 0.0);
    }
    assert!(
        world
            .entities
            .load()
            .iter()
            .all(|e| e.get_entity().entity_type != &EntityType::ITEM)
    );
    world.level.shutdown().await;
    Ok(())
}

struct RelocateRider {
    rider: Arc<PigEntity>,
    destination: Vector3<f64>,
    ran: AtomicBool,
}

impl RelocateRider {
    fn relocate(&self, entity_id: i32) {
        let rider = self.rider.get_entity();
        if entity_id == rider.entity_id {
            self.ran.store(true, Ordering::Relaxed);
            rider.set_pos(self.destination);
        }
    }
}

impl EventRwHandler<EntityPoseChangeEvent> for RelocateRider {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityPoseChangeEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.relocate(event.entity_id) })
    }
}

impl EventRwHandler<EntityDismountEvent> for RelocateRider {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityDismountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.relocate(event.entity_id) })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_exit_preserves_a_relocation_from_the_pose_listener() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 9, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let cart: Arc<dyn EntityBase> = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    cart.get_entity().set_rotation(-90.0, 0.0);
    world.spawn_entity(cart.clone());
    let rider = mount_pig(&world, &cart);
    rider.get_entity().set_pose(EntityPose::Crouching);
    let listener = Arc::new(RelocateRider {
        rider: rider.clone(),
        destination: Vector3::new(14.5, 65.0, 14.5),
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<EntityPoseChangeEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );

    cart.get_entity()
        .remove_passenger(rider.get_entity().entity_id);
    assert!(listener.ran.load(Ordering::Relaxed));
    assert_eq!(rider.get_entity().pose.load(), EntityPose::Crouching);
    assert_eq!(rider.get_entity().pos.load(), listener.destination);
    assert!(!rider.get_entity().has_vehicle());
    assert!(
        !cart
            .get_entity()
            .has_passenger(rider.get_entity().entity_id)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_exit_preserves_a_relocation_from_the_exit_listener() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let rider = mount_pig(&world, &boat);
    let listener = Arc::new(RelocateRider {
        rider: rider.clone(),
        destination: Vector3::new(14.5, 65.0, 14.5),
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<EntityDismountEvent, _>(listener.clone(), EventPriority::Normal, None);

    boat.get_entity()
        .remove_passenger(rider.get_entity().entity_id);
    assert!(listener.ran.load(Ordering::Relaxed));
    assert_eq!(rider.get_entity().pos.load(), listener.destination);
    assert!(!rider.get_entity().has_vehicle());
    assert!(
        !boat
            .get_entity()
            .has_passenger(rider.get_entity().entity_id)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_switch_preserves_movement_from_the_source_dismount_event() -> TestResult {
    struct MoveOnDismount {
        rider: Arc<crate::entity::player::Player>,
        position: Vector3<f64>,
    }

    impl EventRwHandler<GenericGameEvent> for MoveOnDismount {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if event.event_key == GameEvent::EntityDismount.name() {
                    self.rider.get_entity().set_pos(self.position);
                }
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    rider.get_entity().set_pos(CENTER);
    let source = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let target = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER.add_raw(2.0, 0.0, 0.0),
        MinecartType::Rideable,
    ));
    assert!(world.spawn_entity(source.clone()));
    assert!(world.spawn_entity(target.clone()));
    source
        .get_entity()
        .add_passenger(source.clone(), rider.clone());
    let old_id = rider.teleport_id_count.load(Ordering::Relaxed);
    let position = CENTER.add_raw(0.0, 3.0, 0.0);
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(
            Arc::new(MoveOnDismount {
                rider: rider.clone(),
                position,
            }),
            EventPriority::Normal,
            None,
        );

    assert!(target.interact(
        &rider,
        &mut pumpkin_data::item_stack::ItemStack::EMPTY.clone()
    ));
    assert!(!source.get_entity().has_passengers());
    assert_mounted(target.get_entity(), rider.get_entity());
    assert_eq!(rider.get_entity().pos.load(), position);
    assert_eq!(rider.teleport_id_count.load(Ordering::Relaxed), old_id);
    world.level.shutdown().await;
    Ok(())
}

fn crouch_on_exit(server: &Server, rider: &Arc<crate::entity::player::Player>) {
    struct CrouchOnExit(Arc<crate::entity::player::Player>);
    impl EventRwHandler<EntityDismountEvent> for CrouchOnExit {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntityDismountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                self.0.get_entity().set_pose(EntityPose::Crouching);
            })
        }
    }
    server
        .plugin_manager
        .register_blocking::<EntityDismountEvent, _>(
            Arc::new(CrouchOnExit(rider.clone())),
            EventPriority::Normal,
            None,
        );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ride_command_uses_the_vehicle_exit_and_respects_vetoes() -> TestResult {
    use crate::command::CommandSender;

    #[derive(Default)]
    struct DismountEvents(Mutex<Vec<Vector3<f64>>>);
    impl EventRwHandler<GenericGameEvent> for DismountEvents {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if event.event_key == GameEvent::EntityDismount.name() {
                    self.0
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(event.position);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for z in 8..=10 {
        chunk.set_block_absolute_y(8, 63, z, Block::STONE.default_state.id);
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let cart = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    cart.get_entity().set_rotation(-90.0, 0.0);
    world.spawn_entity(cart.clone());
    cart.get_entity().add_passenger(cart.clone(), rider.clone());
    let player = rider.get_entity();
    crate::entity::position_rider(cart.as_ref(), rider.as_ref());
    let seated_position = player.pos.load();
    assert_eq!(seated_position.x, CENTER.x);
    assert_eq!(seated_position.z, CENTER.z);
    let listener = Arc::new(ExitListener {
        veto: Mutex::new(Hook::Exit),
        calls: Mutex::default(),
    });
    server
        .plugin_manager
        .register_blocking::<VehicleExitEvent, _>(listener.clone(), EventPriority::Normal, None);
    let events = Arc::new(DismountEvents::default());
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(events.clone(), EventPriority::Normal, None);
    let source = CommandSender::Console.into_source(&server).with_silent();
    let dismount = || {
        server
            .command_dispatcher
            .load()
            .execute_input("ride Notch dismount", &source)
    };
    assert_eq!(dismount().map_err(|error| error.message.get_text())?, 0);
    assert_mounted(cart.get_entity(), player);
    assert_eq!(player.pos.load(), seated_position);
    assert!(
        events
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );
    *listener.veto.lock().unwrap_or_else(PoisonError::into_inner) = Hook::Dismount;
    crouch_on_exit(&server, &rider);
    let result = dismount().map_err(|error| error.message.get_text())?;

    assert_eq!(result, 1);
    assert_eq!(
        events
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_slice(),
        [CENTER],
    );
    assert!(!player.has_vehicle());
    assert!(!cart.get_entity().has_passenger(rider.entity_id()));
    assert_eq!(player.pos.load().y, CENTER.y);
    assert_eq!(player.pos.load().x, CENTER.x);
    assert!(player.pos.load().z > CENTER.z);
    assert!(
        rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|(_, position)| position == player.pos.load())
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_dismount_uses_the_rider_heading() -> TestResult {
    use crate::entity::{ai::test_support::world, passive::snow_golem::SnowGolemEntity};

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let chunk = pumpkin_world::chunk::ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    for x in 6..=10 {
        for z in 6..=10 {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
        }
    }

    let center = Vector3::new(8.5, 64.0, 8.5);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        center,
        &EntityType::OAK_BOAT,
    )));
    let rider = SnowGolemEntity::new(Entity::new(world.clone(), center, &EntityType::SNOW_GOLEM));
    boat.get_entity().add_passenger(boat.clone(), rider.clone());
    assert!(rider.get_entity().has_vehicle());
    boat.get_entity()
        .remove_passenger(rider.get_entity().entity_id);
    let boat_exit = rider.get_entity().pos.load();
    assert!(!rider.get_entity().has_vehicle());
    assert_eq!(boat_exit.x, center.x);
    assert_eq!(boat_exit.y, center.y);
    assert!(boat_exit.z > 9.5, "boat exit was {boat_exit:?}");

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_sneak_exit_waits_for_a_new_key_press() -> TestResult {
    use pumpkin_protocol::java::server::play::SPlayerInput;

    struct CountExits(AtomicBool, AtomicUsize);
    impl EventRwHandler<EntityDismountEvent> for CountExits {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityDismountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.1.fetch_add(1, Ordering::Relaxed);
                event.cancelled = self.0.load(Ordering::Relaxed);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (java, _peer) = java_rider(&server, &world, "JavaRider")?;
    let bedrock = bedrock_rider(&server, &world, "BedrockRider").await?;
    let exits = Arc::new(CountExits(AtomicBool::new(true), AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<EntityDismountEvent, _>(exits.clone(), EventPriority::Normal, None);
    for player in [&java, &bedrock] {
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        world.spawn_entity(boat.clone());
        boat.get_entity()
            .add_passenger_silently(boat.clone(), player.clone());
        let hold = |input| {
            for _ in 0..3 {
                player.apply_client_input(&server, input);
                crate::entity::ride_tick_riders(boat.as_ref());
            }
            exits.1.swap(0, Ordering::Relaxed)
        };
        exits.0.store(true, Ordering::Relaxed);
        assert_eq!(hold(SPlayerInput::SNEAK), 1);
        assert_eq!(hold(SPlayerInput::SNEAK | SPlayerInput::FORWARD), 0);
        assert_eq!(hold(0), 0);
        assert_eq!(hold(SPlayerInput::SNEAK), 1);
        assert_mounted(boat.get_entity(), player.get_entity());

        exits.0.store(false, Ordering::Relaxed);
        assert_eq!(hold(0), 0);
        assert_eq!(hold(SPlayerInput::SNEAK), 1);
        assert!(!player.get_entity().has_vehicle());
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voluntary_exit_uses_the_last_java_input_and_immediate_bedrock_input() -> TestResult {
    use pumpkin_protocol::bedrock::server::{InteractAction, SInteract};
    use pumpkin_protocol::codec::var_ulong::VarULong;
    use pumpkin_protocol::java::server::play::SPlayerInput;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (java, _peer) = java_rider(&server, &world, "JavaRider")?;
    let bedrock = bedrock_rider(&server, &world, "BedrockRider").await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    for player in [&java, &bedrock] {
        boat.get_entity()
            .add_passenger_silently(boat.clone(), player.clone());
        assert_mounted(boat.get_entity(), player.get_entity());
        player.apply_client_input(&server, SPlayerInput::SNEAK);
    }
    assert_mounted(boat.get_entity(), java.get_entity());
    assert!(!bedrock.get_entity().has_vehicle());
    java.apply_client_input(&server, 0);
    crate::entity::ride_tick_riders(boat.as_ref());
    assert_mounted(boat.get_entity(), java.get_entity());
    java.apply_client_input(&server, SPlayerInput::SNEAK);
    crate::entity::ride_tick_riders(boat.as_ref());
    assert!(!java.get_entity().has_vehicle());
    boat.get_entity()
        .add_passenger_silently(boat.clone(), bedrock.clone());
    assert_mounted(boat.get_entity(), bedrock.get_entity());
    let client = bedrock.client.bedrock().ok_or("missing Bedrock client")?;
    let stop_riding = |vehicle: i32| {
        client.handle_interaction(
            &bedrock,
            &SInteract {
                action: InteractAction::StopRiding,
                target_runtime_id: VarULong(vehicle as u64),
                position: None,
            },
        );
    };
    // A late request for another vehicle must not end the current ride.
    stop_riding(java.entity_id());
    assert_mounted(boat.get_entity(), bedrock.get_entity());
    stop_riding(boat.get_entity().entity_id);
    assert!(!bedrock.get_entity().has_vehicle());
    assert!(!boat.get_entity().has_passengers());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn chunk_activation_keeps_rejected_marker_passengers_as_separate_roots() -> TestResult {
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_world::chunk::ChunkEntityData;
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let mut chicken = NbtCompound::new();
    chicken.put_string("id", "minecraft:chicken".into());
    let mut pig = NbtCompound::new();
    pig.put_string("id", "minecraft:pig".into());
    pig.put_list("Passengers", vec![NbtTag::Compound(chicken)]);
    let mut marker = NbtCompound::new();
    marker.put_string("id", "minecraft:marker".into());
    marker.put_list("Passengers", vec![NbtTag::Compound(pig)]);
    let fresh = crate::entity::r#type::load_entity_from_nbt(&marker, CENTER, &world)
        .ok_or("fresh marker")?;
    assert!(!fresh.get_entity().has_passengers());
    assert!(!fresh.get_entity().add_passenger_forced(
        fresh.clone(),
        PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG))
    ));
    let activate = |world: &Arc<World>, records| {
        world
            .activate_entity_chunk(&Arc::new(ChunkEntityData {
                x: 0,
                z: 0,
                data: Mutex::new(records),
                live: AtomicBool::new(false),
                dirty: AtomicBool::new(false),
            }))
            .ok_or("already active")
    };
    let check = |entities: &[Arc<dyn EntityBase>]| -> TestResult {
        assert_eq!(entities.len(), 3);
        let find = |kind| {
            entities
                .iter()
                .find(|e| e.get_entity().entity_type == kind)
                .ok_or("lost entity")
        };
        let carrier = find(&EntityType::MARKER)?;
        let pig = find(&EntityType::PIG)?;
        let chicken = find(&EntityType::CHICKEN)?;
        assert!(!carrier.get_entity().has_passengers());
        assert!(!pig.get_entity().has_vehicle());
        assert_eq!(
            pig.get_entity().bedrock_flags.load(Ordering::Relaxed)
                & (1i64 << entity_data_flag::RIDING),
            0
        );
        assert_mounted(pig.get_entity(), chicken.get_entity());
        Ok(())
    };
    let entities = activate(&world, vec![marker])?;
    check(&entities)?;
    let pos = Vector2::new(0, 0);
    world.save_entities_by_chunk(&entities, [pos], true).await;
    let chunk = world.level.get_entity_chunk(pos).await;
    let saved = chunk
        .data
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(saved.len(), 2);
    world.level.shutdown().await;
    let second = tempfile::tempdir()?;
    let reopened = test_support::world(&second);
    check(&activate(&reopened, saved)?)?;
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_unleash_prevents_boarding_without_spending_the_lead() -> TestResult {
    use crate::plugin::api::events::entity::entity_unleash::EntityUnleashEvent;
    struct CancelOnce(AtomicBool, Arc<PigEntity>);
    impl EventRwHandler<EntityUnleashEvent> for CancelOnce {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityUnleashEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                event.cancelled = self.0.swap(false, Ordering::Relaxed);
                if !event.cancelled {
                    self.1.get_entity().set_pose(EntityPose::Swimming);
                }
            })
        }
    }
    struct RemoveCart(Arc<AbstractMinecart>);
    impl EventRwHandler<EntityMountEvent> for RemoveCart {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntityMountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                self.0.get_entity().remove();
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let cart = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    let holder = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(cart.clone());
    world.spawn_entity(pig.clone());
    world.spawn_entity(holder.clone());
    assert!(pig.get_entity().leash_to(holder.clone()));
    let removed = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    world.spawn_entity(removed.clone());
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(
            Arc::new(RemoveCart(removed.clone())),
            EventPriority::Normal,
            None,
        );
    let cancel = Arc::new(CancelOnce(AtomicBool::new(true), pig.clone()));
    server
        .plugin_manager
        .register_blocking::<EntityUnleashEvent, _>(cancel.clone(), EventPriority::Normal, None);
    assert!(
        !removed
            .get_entity()
            .add_passenger_forced(removed.clone(), pig.clone())
    );
    assert!(
        cancel.0.load(Ordering::Relaxed),
        "rejected ride attempted to unleash"
    );
    let mount = || {
        cart.get_entity()
            .add_passenger_forced(cart.clone(), pig.clone())
    };
    assert!(!mount());
    assert!(!pig.get_entity().has_vehicle());
    assert!(!cart.get_entity().has_passengers());
    assert_eq!(
        pig.get_entity()
            .get_leash_holder()
            .ok_or("lost leash")?
            .get_entity()
            .entity_id,
        holder.get_entity().entity_id
    );
    assert!(vehicle_drops(&world).is_empty());
    pig.get_entity().set_pose(EntityPose::Crouching);
    assert!(mount());
    assert_eq!(pig.get_entity().pose.load(), EntityPose::Swimming);
    assert_mounted(cart.get_entity(), pig.get_entity());
    assert!(!pig.get_entity().has_leash_data());
    assert_eq!(
        vehicle_drops(&world),
        [(&pumpkin_data::item::Item::LEAD, 1)]
    );
    world.level.shutdown().await;
    Ok(())
}

struct ChangeRide {
    boat: Arc<BoatEntity>,
    rider: Arc<dyn EntityBase>,
    remount: bool,
}
impl EventRwHandler<GenericGameEvent> for ChangeRide {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {
            if self.remount && event.event_key == GameEvent::EntityDismount.name() {
                assert!(
                    self.boat
                        .get_entity()
                        .add_passenger_forced(self.boat.clone(), self.rider.clone())
                );
            } else if !self.remount && event.event_key == GameEvent::EntityMount.name() {
                assert!(self.rider.get_entity().stop_riding());
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn immediate_dismount_invalidates_mount_result() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let rider = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(boat.clone());
    world.spawn_entity(rider.clone());
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(
            Arc::new(ChangeRide {
                boat: boat.clone(),
                rider: rider.clone(),
                remount: false,
            }),
            EventPriority::Normal,
            None,
        );
    assert!(
        !boat
            .get_entity()
            .add_passenger_forced(boat.clone(), rider.clone())
    );
    assert!(!rider.get_entity().has_vehicle());
    assert!(!boat.get_entity().has_passengers());
    world.level.shutdown().await;
    Ok(())
}

struct CancelRemount(i32, i32, AtomicBool);
impl EventRwHandler<PacketSentEvent> for CancelRemount {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() == self.0
                && link_role(event, self.1).is_some_and(|role| role != 0)
                && self.2.swap(false, Ordering::Relaxed)
            {
                event.cancelled = true;
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callback_remount_keeps_both_editions_linked() -> TestResult {
    use pumpkin_data::packet::CURRENT_MC_VERSION;

    use pumpkin_protocol::{
        java::{
            client::play::{CKeepAlive, CSetPassengers},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
        ser::NetworkReadExt,
    };
    use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (java, peer) = java_rider(&server, &world, "Notch")?;
    let bedrock = bedrock_rider(&server, &world, "Steve").await?;
    for player in [&java, &bedrock] {
        player.watched_section.store(Cylindrical::new(
            Vector2::new(0, 0),
            std::num::NonZeroU8::new(4).ok_or("view")?,
        ));
    }
    let other = link_watcher(&server, &world).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let rider = mount_pig(&world, &(boat.clone() as Arc<dyn EntityBase>));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(
            Arc::new(CancelRemount(
                other.entity_id(),
                rider.get_entity().entity_id,
                AtomicBool::new(true),
            )),
            EventPriority::Normal,
            None,
        );
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(
            Arc::new(ChangeRide {
                boat: boat.clone(),
                rider: rider.clone(),
                remount: true,
            }),
            EventPriority::Normal,
            None,
        );
    boat.get_entity()
        .remove_passenger(rider.get_entity().entity_id);
    assert_mounted(boat.get_entity(), rider.get_entity());
    assert!(
        java.client
            .java()
            .ok_or("Java")?
            .try_send_packet(&CKeepAlive::new(73))
    );
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let rider_id = rider.get_entity().entity_id;
    let boat_id = boat.get_entity().entity_id;
    let mut passengers = Vec::new();
    for raw in
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 73).await?
    {
        let mut data = raw.payload.as_ref();
        if raw.id == CSetPassengers::to_id(CURRENT_MC_VERSION) && data.get_var_int()?.0 == boat_id {
            assert_eq!(data.get_var_int()?.0, 1);
            passengers.push(data.get_var_int()?.0);
            assert!(data.is_empty());
        }
    }
    let links = bedrock_links(&bedrock).await?;
    assert_eq!(passengers, [rider_id, rider_id]);
    let link = (i64::from(boat_id), i64::from(rider_id), 1);
    assert_eq!(links, [link, link]);
    assert_eq!(bedrock_links(&other).await?, [link, (link.0, link.1, 0)]);
    world.entity_tracker.update_all(&world);
    assert!(bedrock_links(&bedrock).await?.is_empty());
    assert!(bedrock_links(&other).await?.is_empty());
    other.client.bedrock().ok_or("bedrock")?.clear_player();
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_recomputes_support_after_a_pose_callback() -> TestResult {
    struct LowerFloor(Arc<World>);
    impl EventRwHandler<EntityPoseChangeEvent> for LowerFloor {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntityPoseChangeEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if let Some(chunk) = self.0.level.loaded_chunks.get(&Vector2::new(0, 0)) {
                    chunk.set_block_absolute_y(8, 64, 9, Block::AIR.default_state.id);
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 9, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 64, 9, Block::STONE_SLAB.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let cart: Arc<dyn EntityBase> = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    cart.get_entity().set_rotation(-90.0, 0.0);
    world.spawn_entity(cart.clone());
    let rider = mount_pig(&world, &cart);
    rider.get_entity().set_pose(EntityPose::Crouching);
    server
        .plugin_manager
        .register_blocking::<EntityPoseChangeEvent, _>(
            Arc::new(LowerFloor(world.clone())),
            EventPriority::Normal,
            None,
        );
    assert!(rider.get_entity().stop_riding());
    assert_eq!(rider.get_entity().pos.load(), CENTER.add_raw(0.0, 0.0, 1.0));
    world.level.shutdown().await;
    Ok(())
}

async fn portal_server(folder: &tempfile::TempDir, allow_end: bool) -> TestResult<Arc<Server>> {
    use crate::data::VanillaData;
    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};

    let basic = BasicConfiguration {
        default_level_name: folder.path().to_string_lossy().into_owned(),
        allow_end,
        allow_nether: !allow_end,
        ..Default::default()
    };
    let mut advanced = AdvancedConfiguration::default();
    advanced.update_checker.enabled = false;
    advanced.networking.bedrock.online_mode = false;
    let server = Server::new(
        basic,
        advanced,
        TelemetryConfig::default(),
        VanillaData::default(),
        Vec::new(),
    )
    .await?;
    Ok(server)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn world_change_excludes_remount_until_the_player_arrives() -> TestResult {
    use crate::entity::player::Player;
    struct Remount(Arc<Player>, Arc<BoatEntity>, AtomicBool);
    impl EventRwHandler<GenericGameEvent> for Remount {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::EntityDismount.name()
                    && !self.2.swap(true, Ordering::Relaxed)
                {
                    Entity::start_riding(self.0.clone(), self.1.clone(), true);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = portal_server(&folder, false).await?;
    let worlds = server.worlds.load_full();
    let [world, nether] = &worlds[..] else {
        return Err("missing nether".into());
    };
    activate_origin_chunk(nether);
    let (player, _peer) = java_rider(&server, world, "Traveller")?;
    let boat = |level: &Arc<World>| {
        Arc::new(BoatEntity::new(Entity::new(
            level.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )))
    };
    let first = boat(world);
    let second = boat(world);
    assert!(world.spawn_entity(first.clone()));
    assert!(world.spawn_entity(second.clone()));
    assert!(Entity::start_riding(player.clone(), first.clone(), true));
    let listener = Arc::new(Remount(
        player.clone(),
        second.clone(),
        AtomicBool::new(false),
    ));
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    player
        .teleport_world(nether.clone(), CENTER, None, None)
        .await;
    assert!(listener.2.load(Ordering::Relaxed));
    assert!(Arc::ptr_eq(&player.world(), nether));
    assert!(!player.get_entity().has_vehicle());
    assert!(!first.get_entity().has_passengers() && !second.get_entity().has_passengers());
    let arrival = boat(nether);
    assert!(nether.spawn_entity(arrival.clone()));
    assert!(Entity::start_riding(player, arrival, true));
    for level in worlds.iter() {
        level.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_platform_creation_keeps_a_new_seat_in_the_source_world() -> TestResult {
    use crate::plugin::api::events::{
        block::block_break::BlockBreakEvent, player::player_teleport::TeleportCause,
    };
    use crate::world::{BlockFlags, portal::PortalType};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;

    struct BoardOnBreak(Arc<dyn EntityBase>, Arc<dyn EntityBase>, AtomicBool);
    impl EventRwHandler<BlockBreakEvent> for BoardOnBreak {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut BlockBreakEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert!(Entity::start_riding(self.0.clone(), self.1.clone(), true));
                self.2.store(true, Ordering::Relaxed);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = portal_server(&folder, true).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let end = server.get_world_from_dimension(&Dimension::THE_END);
    let pig: Arc<dyn EntityBase> =
        PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(pig.clone()));
    assert!(world.spawn_entity(boat.clone()));
    let spawn = BlockPos::new(100, 50, 0);
    for pos in [spawn, spawn.add(0, 0, -2)] {
        let chunk = pos.chunk_position();
        end.level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    }
    end.set_block_state(&spawn, Block::STONE.default_state.id, BlockFlags::empty());
    let transition = PortalType::end_destination(&world, end.clone(), pig.as_ref())
        .await
        .ok_or("missing End destination")?;
    let listener = Arc::new(BoardOnBreak(
        pig.clone(),
        boat.clone(),
        AtomicBool::new(false),
    ));
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    Entity::complete_portal_teleport(&world, &pig, TeleportCause::EndPortal, transition);
    assert!(listener.2.load(Ordering::Relaxed));
    assert!(world.get_entity_by_id(pig.get_entity().entity_id).is_some());
    assert!(
        end.get_entity_by_uuid(pig.get_entity().entity_uuid)
            .is_none()
    );
    assert_mounted(boat.get_entity(), pig.get_entity());
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passenger_teleport_keeps_the_seat_chosen_by_the_event() -> TestResult {
    check_portal_seat(PortalRider::Passenger).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn portal_entry_on_foot_keeps_the_new_seat() -> TestResult {
    check_portal_seat(PortalRider::OnFoot).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passenger_remounted_in_source_world_is_not_transferred() -> TestResult {
    check_portal_seat(PortalRider::ChangingWorld).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passenger_remounted_by_a_sibling_stays_in_the_source_world() -> TestResult {
    check_portal_seat(PortalRider::Sibling).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_teleport_keeps_a_replacement_seat() -> TestResult {
    check_portal_seat(PortalRider::Command).await
}

enum PortalRider {
    Command,
    Passenger,
    OnFoot,
    ChangingWorld,
    Sibling,
}

struct SwitchPigOnTeleport {
    rider: Arc<PigEntity>,
    boat: Arc<BoatEntity>,
    seat: Mutex<Option<Vector3<f64>>>,
    trigger: i32,
}
impl EventRwHandler<EntityTeleportEvent> for SwitchPigOnTeleport {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityTeleportEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.trigger {
                assert!(Entity::start_riding(
                    self.rider.clone(),
                    self.boat.clone(),
                    true
                ));
                *self.seat.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(self.rider.get_entity().pos.load());
            }
        })
    }
}

async fn check_portal_seat(case: PortalRider) -> TestResult {
    use crate::plugin::api::events::player::player_teleport::TeleportCause;
    use crate::world::portal::TeleportTransition;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let first: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let second = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(-3.0, 0.0, 0.0),
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(first.clone()));
    assert!(world.spawn_entity(second.clone()));
    let sibling = matches!(case, PortalRider::Sibling).then(|| mount_pig(&world, &first));
    let pig = if matches!(case, PortalRider::OnFoot) {
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        assert!(world.spawn_entity(pig.clone()));
        pig
    } else {
        mount_pig(&world, &first)
    };
    let other = tempfile::tempdir()?;
    let destination = if matches!(case, PortalRider::ChangingWorld | PortalRider::Sibling) {
        test_support::world_in_dimension(
            &other,
            pumpkin_data::dimension::Dimension::THE_END.clone(),
        )
    } else {
        world.clone()
    };
    let entrant: Arc<dyn EntityBase> = if matches!(case, PortalRider::OnFoot) {
        pig.clone()
    } else {
        first.clone()
    };
    let listener = Arc::new(SwitchPigOnTeleport {
        rider: pig.clone(),
        boat: second.clone(),
        seat: Mutex::new(None),
        trigger: sibling.as_ref().unwrap_or(&pig).get_entity().entity_id,
    });
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    let target = CENTER.add_raw(4.0, 0.0, 0.0);
    if matches!(case, PortalRider::Command) {
        let result =
            pig.teleport_with_cause(target, None, None, world.clone(), TeleportCause::Command);
        assert!(result.is_none());
    } else {
        Entity::complete_portal_teleport(
            &world,
            &entrant,
            TeleportCause::NetherPortal,
            TeleportTransition {
                new_world: destination.clone(),
                position: target,
                yaw: None,
                pitch: None,
                relative_rotation: false,
                missing_respawn_block: false,
                portal_ticket: None,
            },
        );
    }
    if matches!(case, PortalRider::ChangingWorld | PortalRider::Sibling) {
        assert!(
            destination
                .get_entity_by_uuid(first.get_entity().entity_uuid)
                .is_some()
        );
        assert!(
            destination
                .get_entity_by_uuid(pig.get_entity().entity_uuid)
                .is_none()
        );
        assert!(world.get_entity_by_id(pig.get_entity().entity_id).is_some());
        if let Some(sibling) = sibling {
            assert!(
                destination
                    .get_entity_by_uuid(sibling.get_entity().entity_uuid)
                    .is_some()
            );
        }
        shutdown_vehicle_world(&destination).await;
    }
    assert_mounted(second.get_entity(), pig.get_entity());
    assert_eq!(
        *listener.seat.lock().unwrap_or_else(PoisonError::into_inner),
        Some(pig.get_entity().pos.load())
    );
    shutdown_vehicle_world(&world).await;
    Ok(())
}

struct Reverse(Arc<PigEntity>, Arc<BoatEntity>, AtomicBool, AtomicBool);
impl EventRwHandler<PacketSentEvent> for Reverse {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{Packet, bedrock::client::CSetActorLink};
        Box::pin(async move {
            if event.packet_id != CSetActorLink::PACKET_ID {
                return;
            }
            if self.2.swap(false, Ordering::Relaxed) {
                if self.0.get_entity().has_vehicle() {
                    self.1
                        .get_entity()
                        .remove_passenger_sync(self.0.get_entity().entity_id);
                } else {
                    assert!(Entity::start_riding(self.0.clone(), self.1.clone(), true));
                }
            } else if self.3.load(Ordering::Relaxed)
                && link_role(event, self.0.get_entity().entity_id).is_some_and(|role| role != 0)
            {
                event.cancelled = true;
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_link_observer_cannot_publish_a_superseded_mount_or_exit() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let viewer = bedrock_rider(&server, &world, "Viewer").await?;
    viewer
        .watched_section
        .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
            Vector2::new(0, 0),
            std::num::NonZeroU8::new(4).ok_or("view")?,
        ));
    viewer
        .client
        .bedrock()
        .ok_or("bedrock")?
        .set_player(viewer.clone());
    let other = link_watcher(&server, &world).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(boat.clone()));
    assert!(world.spawn_entity(pig.clone()));
    let listener = Arc::new(Reverse(
        pig.clone(),
        boat.clone(),
        AtomicBool::new(true),
        AtomicBool::new(false),
    ));
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    let carrier = i64::from(boat.get_entity().entity_id);
    let id = pig.get_entity().entity_id;
    assert!(!Entity::start_riding(pig.clone(), boat.clone(), true));
    assert_eq!(bedrock_links(&viewer).await?, [(carrier, i64::from(id), 0)]);
    assert!(Entity::start_riding(pig.clone(), boat.clone(), true));
    assert_eq!(bedrock_links(&viewer).await?, [(carrier, i64::from(id), 1)]);
    listener.2.store(true, Ordering::Relaxed);
    boat.get_entity().remove_passenger_sync(id);
    assert_mounted(boat.get_entity(), pig.get_entity());
    assert_eq!(bedrock_links(&viewer).await?, [(carrier, i64::from(id), 1)]);
    assert_eq!(
        bedrock_links(&other).await?,
        [
            (carrier, i64::from(id), 0),
            (carrier, i64::from(id), 1),
            (carrier, i64::from(id), 1),
        ]
    );
    // The first viewer's callback must not suppress the second viewer's unlink.
    listener.2.store(true, Ordering::Relaxed);
    listener.3.store(true, Ordering::Relaxed);
    boat.get_entity().remove_passenger_sync(id);
    assert_mounted(boat.get_entity(), pig.get_entity());
    assert_eq!(bedrock_links(&viewer).await?, [(carrier, i64::from(id), 0)]);
    assert_eq!(bedrock_links(&other).await?, [(carrier, i64::from(id), 0)]);
    listener.3.store(false, Ordering::Relaxed);
    world.entity_tracker.update_all(&world);
    assert!(bedrock_links(&viewer).await?.is_empty());
    assert!(bedrock_links(&other).await?.is_empty());
    // Promoting a second rider during its link callback must replace role 2 with 1.
    let rear = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(rear.clone()));
    listener.2.store(true, Ordering::Relaxed);
    assert!(Entity::start_riding(rear.clone(), boat.clone(), true));
    assert_eq!(
        bedrock_links(&viewer).await?,
        [
            (carrier, i64::from(id), 0),
            (carrier, i64::from(rear.get_entity().entity_id), 1),
        ]
    );
    viewer.client.bedrock().ok_or("bedrock")?.clear_player();
    other.client.bedrock().ok_or("bedrock")?.clear_player();
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allowed_passenger_teleport_preserves_the_remount_position() -> TestResult {
    check_passenger_teleport(PortalRemount::Allowed).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn player_portal_entry_on_foot_keeps_the_new_seat() -> TestResult {
    check_player_portal_seat(false, PortalRemount::Allowed).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_dimension_player_portal_keeps_the_new_source_seat() -> TestResult {
    check_player_portal_seat(true, PortalRemount::Allowed).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn portal_remount_precedes_wake() -> TestResult {
    check_player_portal_seat(false, PortalRemount::Sleeping).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dimension_portal_remount_precedes_wake() -> TestResult {
    check_player_portal_seat(true, PortalRemount::Sleeping).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn player_command_teleport_keeps_a_new_seat() -> TestResult {
    check_player_teleport_seat(false, PortalRemount::Allowed, true).await
}

async fn check_player_portal_seat(change_world: bool, remount: PortalRemount) -> TestResult {
    check_player_teleport_seat(change_world, remount, false).await
}

async fn check_player_teleport_seat(
    change_world: bool,
    remount: PortalRemount,
    command: bool,
) -> TestResult {
    use crate::{
        plugin::api::events::player::player_teleport::{PlayerTeleportEvent, TeleportCause},
        world::portal::TeleportTransition,
    };
    let folder = tempfile::tempdir()?;
    let server = portal_server(&folder, false).await?;
    let worlds = server.worlds.load_full();
    let [world, nether] = &worlds[..] else {
        return Err("missing nether".into());
    };
    activate_origin_chunk(nether);
    let (rider, _peer) = java_rider(&server, world, "Entrant")?;
    rider.get_entity().set_pos(CENTER);
    let vehicle: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(vehicle.clone()));
    let listener = Arc::new(PassengerTeleportListener {
        vehicle: vehicle.clone(),
        rider: rider.clone(),
        remount,
        cancelled: AtomicBool::new(false),
        exit: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PlayerTeleportEvent, _>(listener.clone(), EventPriority::Normal, None);
    if command {
        assert!(
            rider
                .teleport_with_cause(
                    CENTER.add_raw(4.0, 0.0, 0.0),
                    None,
                    None,
                    world.clone(),
                    TeleportCause::Command
                )
                .is_none()
        );
    } else {
        Entity::complete_portal_teleport(
            world,
            &(rider.clone() as Arc<dyn EntityBase>),
            TeleportCause::NetherPortal,
            TeleportTransition {
                new_world: if change_world {
                    nether.clone()
                } else {
                    world.clone()
                },
                position: CENTER.add_raw(4.0, 0.0, 0.0),
                yaw: None,
                pitch: None,
                relative_rotation: false,
                missing_respawn_block: false,
                portal_ticket: None,
            },
        );
    }
    if change_world {
        // Stop the persistent socket writer and wait for the already scheduled transfer.
        let client = rider.client.java().ok_or("java client")?;
        client.close();
        client.await_tasks().await;
    }
    assert!(listener.cancelled.load(Ordering::Relaxed));
    assert!(Arc::ptr_eq(&rider.world(), world));
    assert_mounted(vehicle.get_entity(), rider.get_entity());
    if remount == PortalRemount::Sleeping {
        assert!(rider.is_sleeping());
    } else {
        assert_eq!(rider.get_entity().pos.load(), CENTER);
    }
    for level in worlds.iter() {
        shutdown_vehicle_world(level).await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn portal_keeps_a_child_on_its_remounted_parent() -> TestResult {
    check_nested_portal(None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_child_portal_preserves_a_parent_remounted_during_exit() -> TestResult {
    check_nested_portal(Some(false)).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vetoed_child_exit_preserves_a_remounted_parent() -> TestResult {
    check_nested_portal(Some(true)).await
}

struct RemountOnExit {
    switch: SwitchPigOnTeleport,
    veto: bool,
}

impl EventRwHandler<EntityTeleportEvent> for RemountOnExit {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityTeleportEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.switch.trigger {
                event.cancelled = true;
            }
        })
    }
}

impl EventRwHandler<EntityDismountEvent> for RemountOnExit {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityDismountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.switch.trigger {
                assert!(Entity::start_riding(
                    self.switch.rider.clone(),
                    self.switch.boat.clone(),
                    true
                ));
                event.cancelled = self.veto;
            }
        })
    }
}

async fn check_nested_portal(exit_veto: Option<bool>) -> TestResult {
    use crate::{
        plugin::api::events::player::player_teleport::TeleportCause,
        world::portal::TeleportTransition,
    };
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let first: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let second = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(-4.0, 0.0, 0.0),
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(first.clone()));
    assert!(world.spawn_entity(second.clone()));
    let parent = mount_pig(&world, &first);
    let child = Arc::new(Entity::new(world.clone(), CENTER, &EntityType::CHICKEN));
    assert!(world.spawn_entity(child.clone()));
    assert!(Entity::start_riding(child.clone(), parent.clone(), true));
    let before = child.pos.load();
    let switch = SwitchPigOnTeleport {
        rider: parent.clone(),
        boat: second.clone(),
        seat: Mutex::new(None),
        trigger: child.entity_id,
    };
    if let Some(veto) = exit_veto {
        let listener = Arc::new(RemountOnExit { switch, veto });
        server
            .plugin_manager
            .register_blocking::<EntityTeleportEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .plugin_manager
            .register_blocking::<EntityDismountEvent, _>(listener, EventPriority::Normal, None);
    } else {
        server
            .plugin_manager
            .register_blocking(Arc::new(switch), EventPriority::Normal, None);
    }
    Entity::complete_portal_teleport(
        &world,
        &first,
        TeleportCause::NetherPortal,
        TeleportTransition::absolute(world.clone(), CENTER.add_raw(8.0, 0.0, 0.0), None, None),
    );
    assert_mounted(second.get_entity(), parent.get_entity());
    assert_mounted(parent.get_entity(), &child);
    assert_eq!(child.pos.load(), before);
    shutdown_vehicle_world(&world).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_teleport_survives_an_approved_dismount() -> TestResult {
    use crate::plugin::api::events::player::player_teleport::TeleportCause;
    struct Dismount(Arc<dyn EntityBase>);
    impl EventRwHandler<EntityTeleportEvent> for Dismount {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.get_entity().remove_passenger_sync(event.entity_id);
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    let pig = mount_pig(&world, &boat);
    server.plugin_manager.register_blocking(
        Arc::new(Dismount(boat.clone())),
        EventPriority::Normal,
        None,
    );
    let target = CENTER.add_raw(4.0, 0.0, 0.0);
    let result = pig.teleport_with_cause(target, None, None, world.clone(), TeleportCause::Command);
    assert!(!pig.get_entity().has_vehicle());
    assert_eq!(result, Some(target));
    assert_eq!(pig.get_entity().pos.load(), target);
    shutdown_vehicle_world(&world).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_repairs_a_twice_superseded_live_link() -> TestResult {
    check_link_retry(LinkRetry::Repair).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_respects_cancellation_of_a_stale_link_retry() -> TestResult {
    check_link_retry(LinkRetry::Cancel).await?;
    check_link_retry(LinkRetry::Remount).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_link_repair_skips_a_viewer_leaving_range_during_send() -> TestResult {
    check_link_retry(LinkRetry::LeaveImmediately).await?;
    check_link_retry(LinkRetry::LeaveRange).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_link_repair_keeps_a_replacement_unlink() -> TestResult {
    check_link_retry(LinkRetry::ReplaceUnlink).await?;
    check_link_retry(LinkRetry::CancelReplacement).await?;
    check_link_retry(LinkRetry::AcceptReplacement).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_mount_link_does_not_publish_a_newer_cancelled_ride() -> TestResult {
    use pumpkin_protocol::{Packet, bedrock::client::CSetActorLink};

    struct Remount(Arc<BoatEntity>, i32, Arc<PigEntity>, AtomicUsize);
    impl EventRwHandler<PacketSentEvent> for Remount {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id != CSetActorLink::PACKET_ID {
                    return;
                }
                match self.3.fetch_add(1, Ordering::Relaxed) {
                    // The new ride takes the front seat, so its role differs from the old link.
                    0 => {
                        let boat = self.0.get_entity();
                        boat.remove_passenger_sync(self.1);
                        boat.remove_passenger_sync(self.2.get_entity().entity_id);
                        assert!(Entity::start_riding(self.2.clone(), self.0.clone(), true));
                    }
                    // Both unlinks pass, the new ride's own link does not.
                    3 => event.cancelled = true,
                    _ => {}
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let viewer = link_watcher(&server, &world).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    let carrier: Arc<dyn EntityBase> = boat.clone();
    let front = mount_pig(&world, &carrier).get_entity().entity_id;
    let rear = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(rear.clone()));
    let listener = Arc::new(Remount(
        boat.clone(),
        front,
        rear.clone(),
        AtomicUsize::new(0),
    ));
    bedrock_links(&viewer).await?;
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    assert!(!Entity::start_riding(rear.clone(), boat.clone(), true));
    assert_mounted(boat.get_entity(), rear.get_entity());
    assert_eq!(listener.3.load(Ordering::Relaxed), 4);
    let vehicle = i64::from(boat.get_entity().entity_id);
    let unlink = |rider: i32| (vehicle, i64::from(rider), 0);
    assert_eq!(
        bedrock_links(&viewer).await?,
        [unlink(front), unlink(rear.get_entity().entity_id)]
    );
    world.entity_tracker.update_all(&world);
    assert!(bedrock_links(&viewer).await?.is_empty());
    assert_eq!(listener.3.load(Ordering::Relaxed), 4);
    shutdown_vehicle_world(&world).await;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkRetry {
    Repair,
    Cancel,
    Remount,
    LeaveImmediately,
    LeaveRange,
    ReplaceUnlink,
    CancelReplacement,
    AcceptReplacement,
}

async fn link_watcher(
    server: &Arc<Server>,
    world: &Arc<World>,
) -> TestResult<Arc<crate::entity::player::Player>> {
    let viewer = bedrock_rider(server, world, "Watcher").await?;
    viewer
        .watched_section
        .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
            Vector2::new(0, 0),
            std::num::NonZeroU8::new(4).ok_or("view")?,
        ));
    let client = viewer.client.bedrock().ok_or("bedrock")?;
    client.set_player(viewer.clone());
    Ok(viewer)
}

fn leave_range_with_extra_links(
    event: &mut crate::plugin::server::packet::PacketSentEvent,
    boat: &Entity,
) {
    use pumpkin_protocol::{codec::var_long::VarLong, serial::PacketWrite};

    let mut watched = event.player.watched_section.load();
    watched.center = Vector2::new(100, 100);
    event.player.watched_section.store(watched);

    // One extra belongs to the front rider. The other belongs to an unrelated vehicle.
    let mut packet = boat.bedrock_passenger_link(event.player.entity_id(), 1, false);
    for vehicle in [i64::from(boat.entity_id), -42] {
        packet.link.ridden_unique_id = VarLong(vehicle);
        let mut payload = Vec::new();
        packet.write(&mut payload).unwrap();
        event.extra_packets.push((event.packet_id, payload.into()));
    }
}

fn push_extra_unlink(
    event: &mut crate::plugin::server::packet::PacketSentEvent,
    boat: &Entity,
    rider: i32,
) {
    use pumpkin_protocol::serial::PacketWrite;

    let mut payload = Vec::new();
    boat.bedrock_passenger_link(rider, 0, false)
        .write(&mut payload)
        .unwrap();
    event.extra_packets.push((event.packet_id, payload.into()));
}

fn link_role(event: &crate::plugin::server::packet::PacketSentEvent, rider: i32) -> Option<u8> {
    use pumpkin_protocol::{
        Packet, bedrock::client::CSetActorLink, codec::var_long::VarLong, serial::PacketRead,
    };

    let mut data = event.payload.as_ref();
    if event.packet_id != CSetActorLink::PACKET_ID {
        return None;
    }
    let _vehicle = VarLong::read(&mut data).ok()?;
    (VarLong::read(&mut data).ok()?.0 == i64::from(rider)).then(|| u8::read(&mut data).ok())?
}

struct Shuffle {
    boat: Arc<dyn EntityBase>,
    front: i32,
    rear: Arc<PigEntity>,
    attempts: AtomicUsize,
    action: LinkRetry,
}
impl EventRwHandler<PacketSentEvent> for Shuffle {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let rear = self.rear.get_entity().entity_id;
            if link_role(event, rear).is_none() {
                return;
            }
            let board = |rider: Arc<dyn EntityBase>| {
                assert!(Entity::start_riding(rider, self.boat.clone(), true));
            };
            match self.attempts.fetch_add(1, Ordering::Relaxed) {
                2 if matches!(
                    self.action,
                    LinkRetry::ReplaceUnlink
                        | LinkRetry::CancelReplacement
                        | LinkRetry::AcceptReplacement
                ) =>
                {
                    self.boat.get_entity().remove_passenger_sync(rear);
                    if self.action != LinkRetry::ReplaceUnlink {
                        board(self.rear.clone());
                    }
                    push_extra_unlink(event, self.boat.get_entity(), rear);
                }
                3 if matches!(
                    self.action,
                    LinkRetry::ReplaceUnlink
                        | LinkRetry::CancelReplacement
                        | LinkRetry::AcceptReplacement
                ) =>
                {
                    event.cancelled = true;
                }
                0 => {
                    self.boat.get_entity().remove_passenger_sync(self.front);
                    if self.action == LinkRetry::LeaveImmediately {
                        leave_range_with_extra_links(event, self.boat.get_entity());
                    }
                }
                1 => {
                    event.cancelled = self.action == LinkRetry::Cancel;
                    board(event.player.clone());
                }
                2 if self.action == LinkRetry::Remount => {
                    self.boat.get_entity().remove_passenger_sync(rear);
                    board(self.rear.clone());
                }
                // Suppress the new ride's own link so a stale repair is observable.
                4 if matches!(
                    self.action,
                    LinkRetry::Remount | LinkRetry::CancelReplacement
                ) =>
                {
                    event.cancelled = true;
                }
                2 if self.action == LinkRetry::LeaveRange => {
                    leave_range_with_extra_links(event, self.boat.get_entity());
                }
                _ => {}
            }
        })
    }
}

async fn check_link_retry(action: LinkRetry) -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let viewer = link_watcher(&server, &world).await?;
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    let front = mount_pig(&world, &boat);
    let rear = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(rear.clone()));
    let id = i64::from(rear.get_entity().entity_id);
    let listener = Arc::new(Shuffle {
        boat: boat.clone(),
        front: front.get_entity().entity_id,
        rear: rear.clone(),
        attempts: AtomicUsize::new(0),
        action,
    });
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    assert!(Entity::start_riding(rear, boat.clone(), true));
    let immediate = bedrock_links(&viewer).await?;
    if action == LinkRetry::LeaveImmediately {
        assert_eq!(
            immediate.last(),
            Some(&(-42, i64::from(viewer.entity_id()), 1))
        );
    } else {
        assert_eq!(listener.attempts.load(Ordering::Relaxed), 2);
    }
    let rear_link = |link: &(i64, i64, u8)| link.1 == id;
    assert!(!immediate.iter().any(rear_link));
    world.entity_tracker.update_all(&world);
    let links = bedrock_links(&viewer).await?;
    if action == LinkRetry::LeaveRange {
        assert_eq!(links, [(-42, i64::from(viewer.entity_id()), 1)]);
    }
    let links = links.into_iter().filter(rear_link).collect::<Vec<_>>();
    let (attempts, role) = match action {
        LinkRetry::Repair => (3, Some(2)),
        LinkRetry::Cancel => (2, None),
        LinkRetry::AcceptReplacement => (5, Some(2)),
        LinkRetry::Remount | LinkRetry::CancelReplacement => (5, Some(0)), // Only the dismount may reach the viewer.
        LinkRetry::LeaveImmediately => (1, None),
        LinkRetry::LeaveRange => (3, None),
        LinkRetry::ReplaceUnlink => (4, Some(0)),
    };
    assert_eq!(listener.attempts.load(Ordering::Relaxed), attempts);
    let expected = role.map(|role| (i64::from(boat.get_entity().entity_id), id, role));
    assert_eq!(links, expected.as_slice());
    world.entity_tracker.update_all(&world);
    assert!(!bedrock_links(&viewer).await?.iter().any(rear_link));
    shutdown_vehicle_world(&world).await;
    Ok(())
}
