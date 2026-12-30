use std::sync::{Arc, Mutex, PoisonError, atomic::AtomicBool, atomic::Ordering};

use crossbeam::atomic::AtomicCell;
use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_data::{
    Block,
    damage::DamageType,
    entity::{EntityPose, EntityType},
    game_event::GameEvent,
    packet::CURRENT_MC_VERSION,
    sound::Sound,
};
use pumpkin_protocol::{
    bedrock::client::set_actor_data::entity_data_flag, java::client::play::CSoundEffect,
    packet::MultiVersionJavaPacket, ser::NetworkReadExt,
};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk::ChunkData;

use crate::{
    data::VanillaData,
    entity::{
        Entity, EntityBase,
        ai::test_support,
        passive::pig::PigEntity,
        vehicle::{
            boat::BoatEntity,
            minecart::{AbstractMinecart, MinecartType},
        },
    },
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        api::events::{
            Payload,
            block::{
                block_break::BlockBreakEvent, block_drop_item::BlockDropItemEvent,
                block_physics::BlockPhysicsEvent, block_redstone::BlockRedstoneEvent,
                cauldron_level_change::CauldronLevelChangeEvent,
            },
            entity::{
                entity_dismount::EntityDismountEvent, entity_mount::EntityMountEvent,
                entity_pose_change::EntityPoseChangeEvent, entity_teleport::EntityTeleportEvent,
            },
            vehicle::{vehicle_damage::VehicleDamageEvent, vehicle_exit::VehicleExitEvent},
            world::generic_game::GenericGameEvent,
        },
        server::packet::PacketSentEvent,
    },
    server::Server,
};

use super::World;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub const CENTER: Vector3<f64> = Vector3::new(8.5, 64.0, 8.5);

/// Wait for prior Java packet callbacks without consuming the test peer's stream.
/// A callback can queue follow-up packets behind this marker.
pub(super) async fn java_writer_fence(client: &crate::net::java::JavaClient) -> TestResult {
    use pumpkin_protocol::java::client::play::CKeepAlive;

    let marker = client.serialize_packet(&CKeepAlive::new(i64::MIN))?;
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.wait_for_packet(marker)
        )
        .await?
    );
    Ok(())
}

pub fn activate_origin_chunk(world: &World) {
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

pub(super) fn activate_sensor_chunks(world: &World) {
    let chunks = (-1..=1).flat_map(|x| (-1..=1).map(move |z| Vector2::new(x, z)));
    for pos in chunks.clone() {
        world
            .level
            .loaded_chunks
            .entry(pos)
            .or_insert_with(|| ChunkData::empty_sync(pos.x, pos.y));
    }
    *world
        .active_chunks
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Arc::new(chunks.collect());
}

pub fn mark_origin_chunk_sent(player: &crate::entity::player::Player) {
    player
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(Vector2::new(0, 0));
}

pub fn watch_vehicle_chunk(player: &crate::entity::player::Player) -> TestResult {
    use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;

    player.watched_section.store(Cylindrical::new(
        Vector2::new(0, 0),
        std::num::NonZeroU8::new(4).ok_or("Zero view distance")?,
    ));
    mark_origin_chunk_sent(player);
    Ok(())
}

pub(super) struct TestContactVehicle(pub(super) Entity);

impl EntityBase for TestContactVehicle {
    fn get_entity(&self) -> &Entity {
        &self.0
    }

    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn vehicle_contact_tick_reach(&self) -> Option<f64> {
        Some(2.0)
    }

    fn get_controlling_passenger(&self) -> Option<Arc<dyn EntityBase>> {
        self.0
            .passengers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .first()
            .cloned()
    }
}

pub async fn vehicle_world(
    folder: &tempfile::TempDir,
) -> Result<(Arc<Server>, Arc<World>), Box<dyn std::error::Error>> {
    vehicle_world_with_spawn_protection(folder, 0).await
}

pub(super) async fn vehicle_world_with_spawn_protection(
    folder: &tempfile::TempDir,
    spawn_protection: u32,
) -> Result<(Arc<Server>, Arc<World>), Box<dyn std::error::Error>> {
    vehicle_world_with_storage(
        folder,
        spawn_protection,
        pumpkin_config::chunk::ChunkConfig::default(),
    )
    .await
}

pub async fn vehicle_world_with_storage(
    folder: &tempfile::TempDir,
    spawn_protection: u32,
    storage: pumpkin_config::chunk::ChunkConfig,
) -> Result<(Arc<Server>, Arc<World>), Box<dyn std::error::Error>> {
    let basic = BasicConfiguration {
        default_level_name: folder.path().join("world").to_string_lossy().into_owned(),
        spawn_protection,
        allow_nether: false,
        allow_end: false,
        allow_chat_reports: false,
        ..Default::default()
    };
    let mut advanced = AdvancedConfiguration::default();
    advanced.world.chunk = storage;
    advanced.networking.bedrock.online_mode = false;
    let server = Server::new(
        basic,
        advanced,
        TelemetryConfig::default(),
        VanillaData::default(),
        vec![],
    )
    .await?;
    let world = server.worlds.load().first().cloned().ok_or("No world")?;
    Ok((server, world))
}

pub fn mount_pig(world: &Arc<World>, vehicle: &Arc<dyn EntityBase>) -> Arc<PigEntity> {
    let rider = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(rider.clone());
    vehicle
        .get_entity()
        .add_passenger(vehicle.clone(), rider.clone());
    assert_mounted(vehicle.get_entity(), rider.get_entity());
    rider
}

pub(super) fn assert_mounted(vehicle: &Entity, rider: &Entity) {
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
        let entity = Entity::new(world.clone(), CENTER, kind);
        let vehicle: Arc<dyn EntityBase> = if kind == &EntityType::OAK_BOAT {
            Arc::new(BoatEntity::new(entity))
        } else {
            Arc::new(AbstractMinecart::from_entity(entity))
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restored_vehicle_rider_clears_the_bedrock_flag_on_quiet_detach() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (viewer, mut packets) = bedrock_rider(&server, &world, "Viewer").await?;
    mark_origin_chunk_sent(&viewer);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    let rider = pig.get_entity();
    let vehicle = boat.get_entity();
    vehicle.add_passenger_silently(boat.clone(), pig.clone());
    assert_mounted(vehicle, rider);

    // Pair while the passenger is live, before the carrier is registered.
    assert!(world.add_entity_silent(pig.clone()));
    let tracker = world
        .entity_tracker
        .get_tracked_entity(rider.entity_id)
        .ok_or("Missing passenger tracker")?;
    tracker.add_pairing(&viewer);
    assert!(tracker.is_seen_by(&viewer.gameprofile.id));
    while packets.try_recv().is_ok() {}
    vehicle.remove_passenger_sync(rider.entity_id);
    assert!(!vehicle.has_passenger(rider.entity_id));
    assert!(rider.get_vehicle().is_none());
    assert_eq!(
        rider.bedrock_flags.load(Ordering::Relaxed) & (1i64 << entity_data_flag::RIDING),
        0
    );
    rider.flush_bedrock_flags(pig.as_ref());
    let mut last_flag = None;
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && let Some(flag) = bedrock_riding_flag(i32::from(id), &data, rider.entity_id as u64)
        {
            last_flag = Some(flag);
        }
    }
    assert_eq!(last_flag, Some(false));
    let client = viewer.client.bedrock().ok_or("Missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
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
    assert_eq!(rider.get_entity().pos.load(), CENTER);
    world.level.shutdown().await;
    Ok(())
}

struct RelocateRider {
    rider: Arc<dyn EntityBase>,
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
    let cart: Arc<dyn EntityBase> = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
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
async fn relocated_java_dismount_retires_the_unconfirmed_seat() -> TestResult {
    use pumpkin_protocol::java::server::play::SConfirmTeleport;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    for timeout in [false, true] {
        let (rider, _peer) = java_rider(&server, &world, "jeb_")?;
        let client = rider.client.java().ok_or("Missing Java client")?;
        client.player.store(Arc::new(Some(rider.clone())));
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        assert!(pig.get_entity().add_passenger(pig.clone(), rider.clone()));
        java_writer_fence(client).await?;
        let pending = || {
            *rider
                .awaiting_teleport
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        let (teleport_id, position) = pending().ok_or("missing seat")?;
        let destination = CENTER.add_raw(3.0, 0.0, 0.0);
        assert_ne!(position, destination);
        server
            .plugin_manager
            .register_blocking::<EntityDismountEvent, _>(
                Arc::new(RelocateRider {
                    rider: rider.clone(),
                    destination,
                    ran: AtomicBool::new(false),
                }),
                EventPriority::Normal,
                None,
            );
        pig.get_entity().remove_passenger(rider.entity_id());
        assert!(!rider.is_passenger());
        assert_eq!(rider.get_entity().pos.load(), destination);
        if timeout {
            rider.tick_counter.fetch_add(21, Ordering::Relaxed);
            assert!(!rider.is_awaiting_teleport());
        }
        client.handle_confirm_teleport(
            &rider,
            &SConfirmTeleport {
                teleport_id,
                position,
                yaw: 0.0,
                pitch: 0.0,
            },
        );
        assert_eq!(rider.get_entity().pos.load(), destination);
        assert!(pending().is_none());
        assert!(!client.is_closed());
        client.close();
        client.player.store(Arc::new(None));
    }
    world.level.shutdown().await;
    Ok(())
}

pub fn java_rider(
    server: &Arc<Server>,
    world: &Arc<World>,
    name: &str,
) -> Result<(Arc<crate::entity::player::Player>, tokio::io::DuplexStream), Box<dyn std::error::Error>>
{
    java_rider_with_uuid(server, world, name, uuid::Uuid::new_v4())
}

pub fn java_rider_with_uuid(
    server: &Arc<Server>,
    world: &Arc<World>,
    name: &str,
    uuid: uuid::Uuid,
) -> Result<(Arc<crate::entity::player::Player>, tokio::io::DuplexStream), Box<dyn std::error::Error>>
{
    use arc_swap::ArcSwap;
    use pumpkin_protocol::ConnectionState;
    use pumpkin_util::GameMode;

    use crate::entity::player::Player;
    use crate::net::{
        ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig,
        java::{JavaClient, pending::PendingConnection},
    };

    let (transport, peer) = tokio::io::duplex(8192);
    let (read, write) = tokio::io::split(transport);
    let pending = PendingConnection::from_transport(
        Box::new(read),
        Box::new(write),
        "127.0.0.1:25565".parse()?,
        0,
        PacketRateLimiter::new(false, 0.0, 0.0),
        Arc::downgrade(server),
    );
    let profile = GameProfile {
        id: uuid,
        name: name.into(),
        properties: ArcSwap::from_pointee(vec![]),
        profile_actions: None,
    };
    let mut client = JavaClient::from_pending(pending, profile.clone(), PlayerConfig::default());
    client.connection_state.store(ConnectionState::Play);
    client.start_outgoing_packet_task();
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::Java(client)),
        profile,
        PlayerConfig::default(),
        world,
        GameMode::Survival,
    ));
    player.set_client_loaded(true);
    world.add_player(&player)?;
    Ok((player, peer))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_vehicle_mount_preserves_teleport_from_mount_hook() -> TestResult {
    use crate::{
        entity::player::Player, plugin::api::events::entity::entity_mount::EntityMountEvent,
    };
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_protocol::java::client::play::{CKeepAlive, CPlayerPosition};

    struct TeleportOnMount {
        rider: Arc<Player>,
        destination: Vector3<f64>,
        ran: AtomicBool,
    }
    impl EventRwHandler<EntityMountEvent> for TeleportOnMount {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityMountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_id == self.rider.entity_id() {
                    assert!(!self.ran.swap(true, Ordering::Relaxed));
                    self.rider.request_teleport(self.destination, 0.0, 0.0);
                }
            })
        }
    }

    for destination in [CENTER, CENTER.add_raw(12.0, 0.0, 0.0)] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (rider, peer) = java_rider(&server, &world, "Notch")?;
        let player = rider.get_entity();
        player.set_pos(CENTER);
        let client = rider.client.java().ok_or("Missing Java rider")?;
        client.player.store(Arc::new(Some(rider.clone())));
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        world.spawn_entity(boat.clone());
        let listener = Arc::new(TeleportOnMount {
            rider: rider.clone(),
            destination,
            ran: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<EntityMountEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        let expected_id = rider
            .teleport_id_count
            .load(Ordering::Relaxed)
            .wrapping_add(1);

        assert!(!boat.interact(&rider, &mut ItemStack::EMPTY.clone()));
        assert!(listener.ran.load(Ordering::Relaxed));
        assert!(!player.has_vehicle());
        assert!(!boat.get_entity().has_passengers());
        assert_eq!(player.pos.load(), destination);
        assert_eq!(
            *rider
                .awaiting_teleport
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            Some((expected_id.into(), destination))
        );
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let mut decoder = pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder::new(
            tokio::io::BufReader::new(peer),
        );
        let packets = outbound_packets_before_marker(
            &mut decoder,
            CPlayerPosition::to_id(CURRENT_MC_VERSION),
        )
        .await?;
        assert_eq!(packets.len(), 1);
        client.player.store(Arc::new(None));
        client.close();
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_vehicle_interaction_switches_mounts_after_an_allowed_exit() -> TestResult {
    use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;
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
        let (rider, _peer) = java_rider(&server, &world, "Notch")?;
        let player = rider.get_entity();
        player.set_pos(CENTER);
        let start = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        let destination = CENTER.add_raw(2.0, 0.0, 0.0);
        let target: Arc<dyn EntityBase> = if cart_target {
            Arc::new(AbstractMinecart::from_entity(Entity::new(
                world.clone(),
                destination,
                &EntityType::MINECART,
            )))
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
        let old_revision = player.riding_revision();
        let old_cooldown = player.riding_cooldown.load(Ordering::Relaxed);
        assert_eq!(target.interact(&rider, &mut hand), cart_target);
        assert_mounted(old, player);
        assert!(!target.get_entity().has_passengers());
        assert_eq!(player.riding_revision(), old_revision);
        assert_eq!(player.riding_cooldown.load(Ordering::Relaxed), old_cooldown);
        assert_eq!(rider.teleport_id_count.load(Ordering::Relaxed), old_id);

        veto_mount.0.store(false, Ordering::Relaxed);
        assert!(target.interact(&rider, &mut hand));
        assert!(!old.has_passengers());
        assert_mounted(target.get_entity(), player);
        assert_switch_placement(&rider, target.get_entity(), destination, old_id);
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_switch_keeps_source_when_destination_fills_during_mount_event() -> TestResult {
    use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let source = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let position = CENTER.add_raw(2.0, 0.0, 0.0);
    let target = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        position,
        &EntityType::MINECART,
    )));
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

fn assert_switch_placement(
    rider: &crate::entity::player::Player,
    target: &Entity,
    destination: Vector3<f64>,
    old_teleport_id: i32,
) {
    let position = rider.get_entity().pos.load();
    let seat_offset = target
        .entity_type
        .boat
        .map_or(0.0, |seats| f64::from(seats.single_passenger_x_offset));
    assert_eq!(
        (position.x, position.z),
        (destination.x, destination.z + seat_offset)
    );
    assert_eq!(
        *rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        Some((old_teleport_id.wrapping_add(1).into(), position))
    );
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
    let target = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER.add_raw(2.0, 0.0, 0.0),
        &EntityType::MINECART,
    )));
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

pub(super) fn queue_vehicle_position(
    rider: &crate::entity::player::Player,
    target: Vector3<f64>,
    yaw: f32,
) -> TestResult {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ClientPacket, RawPacket, java::server::play::SMoveVehicle, packet::MultiVersionJavaPacket,
    };
    let proposal = SMoveVehicle {
        x: target.x,
        y: target.y,
        z: target.z,
        yaw,
        pitch: 0.0,
        on_ground: false,
    };
    let mut data = Vec::new();
    proposal.write_packet_data(&mut data, &CURRENT_MC_VERSION)?;
    rider.inbound_packets.push(RawPacket {
        id: SMoveVehicle::to_id(CURRENT_MC_VERSION),
        payload: data.into(),
    });
    Ok(())
}

pub fn mounted_java_boat(
    world: &Arc<World>,
    rider: &Arc<crate::entity::player::Player>,
    position: Vector3<f64>,
) -> Arc<BoatEntity> {
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        position,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    // Start after the initial seat correction has been acknowledged.
    boat.get_entity()
        .add_passenger_silently(boat.clone(), rider.clone());
    crate::entity::position_rider(boat.as_ref(), rider.as_ref());
    assert_mounted(boat.get_entity(), rider.get_entity());
    boat
}

pub(super) async fn outbound_packets_before_marker(
    decoder: &mut pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder<
        tokio::io::BufReader<tokio::io::DuplexStream>,
    >,
    packet_id: i32,
) -> Result<Vec<pumpkin_protocol::RawPacket>, Box<dyn std::error::Error>> {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{java::client::play::CKeepAlive, packet::MultiVersionJavaPacket};

    let observed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut packets = Vec::new();
        loop {
            let raw = decoder.get_raw_packet().await?;
            if raw.id == CKeepAlive::to_id(CURRENT_MC_VERSION)
                && raw.payload.as_ref().get_i64_be()? != i64::MIN
            {
                return Ok::<_, pumpkin_protocol::PacketDecodeError>(packets);
            }
            if raw.id == packet_id {
                packets.push(raw);
            }
        }
    })
    .await??;
    Ok(observed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_floating_samples_flight_permission_on_accepted_moves() -> TestResult {
    use crate::entity::passive::horse::HorseEntity;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let client = rider.client.java().ok_or("Missing Java client")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.mob_entity.read_legacy_saddle(true);
    assert!(world.spawn_entity(horse.clone()));
    let carrier = horse.get_entity();
    carrier.add_passenger_silently(horse.clone(), rider.clone());
    crate::entity::position_rider(horse.as_ref(), rider.as_ref());
    assert_mounted(carrier, rider.get_entity());
    assert!(world.no_blocks_around(horse.as_ref(), carrier.bounding_box.load()));
    let allow_flight = &server.management_hub.settings.allow_flight;
    allow_flight.store(false, Ordering::Relaxed);

    for (attempt, offset) in [0.25, 0.5].into_iter().enumerate() {
        let target = CENTER.add_raw(offset, 0.0, 0.0);
        queue_vehicle_position(&rider, target, 0.0)?;
        world
            .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
            .await?;
        assert_eq!(carrier.pos.load(), target);

        for _ in 0..80 {
            rider.tick(&server);
        }
        assert!(!client.is_closed());
        if attempt == 0 {
            allow_flight.store(true, Ordering::Relaxed);
            let permitted = target.add_raw(0.125, 0.0, 0.0);
            queue_vehicle_position(&rider, permitted, 0.0)?;
            world
                .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
                .await?;
            assert_eq!(carrier.pos.load(), permitted);
            rider.tick(&server);
            assert!(!client.is_closed());
            allow_flight.store(false, Ordering::Relaxed);
        }
    }
    // Without another movement packet, tick 81 still uses the previous decision.
    allow_flight.store(true, Ordering::Relaxed);
    rider.tick(&server);
    assert!(client.is_closed());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_movement_preserves_a_saddled_horses_cart_collision_rule() -> TestResult {
    use crate::entity::passive::horse::HorseEntity;
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        java::{
            client::play::{CKeepAlive, CMoveVehicle},
            packet_decoder::TCPNetworkDecoder,
            server::play::SConfirmTeleport,
        },
        packet::MultiVersionJavaPacket,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (rider, peer) = java_rider(&server, &world, "jeb_")?;
    let client = rider.client.java().ok_or("Missing Java client")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.mob_entity.read_legacy_saddle(true);
    world.spawn_entity(horse.clone());
    horse
        .get_entity()
        .add_passenger(horse.clone(), rider.clone());
    assert_mounted(horse.get_entity(), rider.get_entity());
    assert!(horse.get_controlling_passenger().is_some());
    let (teleport_id, position) = rider
        .awaiting_teleport
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .ok_or("Missing initial seat correction")?;
    client.handle_confirm_teleport(
        &rider,
        &SConfirmTeleport {
            teleport_id,
            position,
            yaw: 0.0,
            pitch: 0.0,
        },
    );

    let target = CENTER.add_raw(1.5, 0.0, 0.0);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        target,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    assert!(
        !horse
            .get_entity()
            .bounding_box
            .load()
            .intersects(&cart.get_entity().bounding_box.load())
    );
    queue_vehicle_position(&rider, target, 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;

    assert_eq!(horse.get_entity().pos.load(), target);
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    assert!(
        outbound_packets_before_marker(&mut decoder, CMoveVehicle::to_id(CURRENT_MC_VERSION))
            .await?
            .is_empty()
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_movement_passes_cushions_and_still_clips_pushable_mobs() -> TestResult {
    use crate::entity::decoration::cushion::CushionEntity;
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        java::{
            client::play::{CKeepAlive, CMoveVehicle},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (rider, peer) = java_rider(&server, &world, "jeb_")?;
    let client = rider.client.java().ok_or("Missing Java client")?;
    let boat = mounted_java_boat(&world, &rider, CENTER);
    let target = CENTER.add_raw(1.0, 0.0, 0.0);
    let obstacle = CENTER.add_raw(1.5, 0.0, 0.0);
    let cushion = Arc::new(CushionEntity::new(
        Entity::new(world.clone(), obstacle, &EntityType::CUSHION),
        0,
    ));
    world.spawn_entity(cushion.clone());
    let start = boat.get_entity().bounding_box.load();
    let cushion_bounds = cushion.get_entity().bounding_box.load();
    assert!(!start.intersects(&cushion_bounds));
    assert!(start.shift(target - CENTER).intersects(&cushion_bounds));
    queue_vehicle_position(&rider, target, 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(boat.get_entity().pos.load(), target);
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let correction = CMoveVehicle::to_id(CURRENT_MC_VERSION);
    assert!(
        outbound_packets_before_marker(&mut decoder, correction)
            .await?
            .is_empty()
    );

    boat.get_entity().set_pos(CENTER);
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    Arc::make_mut(
        &mut world
            .active_chunks
            .write()
            .unwrap_or_else(PoisonError::into_inner),
    )
    .insert(chunk);
    let pig = PigEntity::new(Entity::new(world.clone(), obstacle, &EntityType::PIG));
    world.spawn_entity(pig);
    queue_vehicle_position(&rider, target, 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(boat.get_entity().pos.load(), CENTER);
    assert!(client.try_send_packet(&CKeepAlive::new(74)));
    assert_eq!(
        outbound_packets_before_marker(&mut decoder, correction)
            .await?
            .len(),
        1
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_projection_only_clips_ordinary_mobs_in_ticking_chunks() -> TestResult {
    use crate::entity::passive::cow::CowEntity;

    let directory = tempfile::tempdir()?;
    let (_, world) = vehicle_world(&directory).await?;
    let cart = AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        Vector3::new(15.0, 64.0, 8.5),
        &EntityType::MINECART,
    ));
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(16.5, 64.0, 8.5),
        &EntityType::COW,
    ));
    let chunk = cow.get_entity().chunk_pos.load();
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    world.spawn_entity(cow.clone());
    let movement = Vector3::new(1.5, 0.0, 0.0);
    let project = || cart.get_entity().project_movement(movement, &cart).movement;
    assert!(cow.is_pushable());
    assert_eq!(
        project(),
        movement,
        "a loaded but idle cow does not block a cart"
    );
    Arc::make_mut(
        &mut world
            .active_chunks
            .write()
            .unwrap_or_else(PoisonError::into_inner),
    )
    .insert(chunk);
    assert!(
        project().x < movement.x,
        "the same cow blocks movement once it ticks"
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_inbound_phase_commits_conflicting_moves_in_player_order() -> TestResult {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ClientPacket, RawPacket, java::server::play::SPlayerPosition,
        packet::MultiVersionJavaPacket,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (first, _first_peer) = java_rider(&server, &world, "Notch")?;
    let (pedestrian, _pedestrian_peer) = java_rider(&server, &world, "deadmau5")?;
    let (second, _second_peer) = java_rider(&server, &world, "jeb_")?;
    let first_boat = mounted_java_boat(&world, &first, CENTER.add_raw(-5.0, 0.0, 0.0));
    let second_start = CENTER.add_raw(5.0, 0.0, 0.0);
    let second_boat = mounted_java_boat(&world, &second, second_start);
    let walker = pedestrian.get_entity();
    walker.set_pos(CENTER);
    let walks_to = CENTER.add_raw(0.0, 0.0, 3.0);
    let mut payload = Vec::new();
    SPlayerPosition {
        position: walks_to,
        collision: 0,
    }
    .write_packet_data(&mut payload, &CURRENT_MC_VERSION)?;
    pedestrian.inbound_packets.push(RawPacket {
        id: SPlayerPosition::to_id(CURRENT_MC_VERSION),
        payload: payload.into(),
    });

    queue_vehicle_position(&first, CENTER, 45.0)?;
    queue_vehicle_position(&second, CENTER, -45.0)?;
    world
        .process_packet_batch(
            &server,
            vec![first.clone(), pedestrian.clone(), second.clone()],
        )
        .await?;

    assert_eq!(walker.pos.load(), walks_to);
    assert_eq!(first_boat.get_entity().pos.load(), CENTER);
    assert_eq!(second_boat.get_entity().pos.load(), second_start);
    assert!(
        second_boat
            .get_entity()
            .horizontal_collision
            .load(Ordering::Relaxed)
    );
    assert!((second_boat.get_entity().yaw.load() + 45.0).abs() < f32::EPSILON);
    assert!(first.get_entity().movement.load().length_squared() > 0.0);
    assert_eq!(second.get_entity().movement.load(), Vector3::default());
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
    use crate::plugin::api::events::world::generic_game::GenericGameEvent;
    use pumpkin_data::game_event::GameEvent;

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
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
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
async fn java_vehicle_speed_correction_preserves_the_last_committed_look() -> TestResult {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ServerPacket,
        java::{client::play::CMoveVehicle, packet_decoder::TCPNetworkDecoder},
        packet::MultiVersionJavaPacket,
    };
    use std::time::Duration;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (rider, peer) = java_rider(&server, &world, "deadmau5")?;
    let boat = mounted_java_boat(&world, &rider, CENTER);
    boat.get_entity().set_rotation(30.0, 0.0);
    boat.get_entity()
        .horizontal_collision
        .store(true, Ordering::Relaxed);
    queue_vehicle_position(&rider, CENTER.add_raw(15.0, 0.0, 0.0), -30.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;

    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let moved = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let raw = decoder.get_raw_packet().await?;
            if raw.id == CMoveVehicle::to_id(CURRENT_MC_VERSION) {
                return Ok::<_, pumpkin_protocol::PacketDecodeError>(raw);
            }
        }
    })
    .await??;
    let correction = CMoveVehicle::read(&mut moved.payload.as_ref(), &CURRENT_MC_VERSION)?;
    assert_eq!(
        Vector3::new(correction.x, correction.y, correction.z),
        CENTER
    );
    assert!((correction.yaw - 30.0).abs() < f32::EPSILON);
    assert!(
        boat.get_entity()
            .horizontal_collision
            .load(Ordering::Relaxed)
    );
    assert_eq!(boat.get_entity().pos.load(), CENTER);
    world.level.shutdown().await;
    Ok(())
}

struct FillLastSeat {
    vehicle: Arc<dyn EntityBase>,
    competitor: Arc<PigEntity>,
    original: i32,
}

impl EventRwHandler<EntityPoseChangeEvent> for FillLastSeat {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityPoseChangeEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            assert_ne!(
                event.entity_id, self.original,
                "rejected rider changed pose"
            );
        })
    }
}

impl EventRwHandler<crate::plugin::api::events::entity::entity_mount::EntityMountEvent>
    for FillLastSeat
{
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::entity::entity_mount::EntityMountEvent,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_mount_capacity_is_rechecked_after_callbacks() -> TestResult {
    verify_mount_capacity_after_callbacks(|cart, rider| {
        assert!(
            !cart
                .get_entity()
                .add_passenger_with_capacity(cart.clone(), rider.clone(), 1)
        );
    })
    .await
}

pub(super) async fn verify_mount_capacity_after_callbacks(
    board: impl FnOnce(Arc<dyn EntityBase>, &Arc<crate::entity::player::Player>),
) -> TestResult {
    use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let competitor = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(competitor.clone());
    let cart: Arc<dyn EntityBase> = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    let (rider, _peer) = java_rider(&server, &world, "jeb_")?;
    rider.get_entity().set_pose(EntityPose::Crouching);
    let listener = Arc::new(FillLastSeat {
        vehicle: cart.clone(),
        competitor: competitor.clone(),
        original: rider.get_entity().entity_id,
    });
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(listener.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<EntityPoseChangeEvent, _>(listener, EventPriority::Normal, None);
    assert!(!cart.get_entity().has_passengers());

    board(cart.clone(), &rider);
    assert_mounted(cart.get_entity(), competitor.get_entity());
    assert!(
        !cart
            .get_entity()
            .has_passenger(rider.get_entity().entity_id)
    );
    assert!(!rider.get_entity().has_vehicle());
    assert!(!cart.interact(
        &rider,
        &mut pumpkin_data::item_stack::ItemStack::EMPTY.clone()
    ));
    world.level.shutdown().await;
    Ok(())
}

enum ExitPacketAction {
    Teleport(Vector3<f64>),
    Relocate(Vector3<f64>),
    Obstruct,
    Cancel,
    ProbeCancellation {
        relocate: bool,
        recorded: AtomicCell<Option<pumpkin_protocol::VarInt>>,
    },
    Replace,
    ReplaceJavaRelativeX,
}

struct TranslateLegacyVehicleExit {
    cancel: AtomicBool,
    version: pumpkin_util::version::JavaMinecraftVersion,
    rewrite_teleport_id: bool,
}

impl EventRwHandler<crate::plugin::server::packet::PacketSentEvent> for TranslateLegacyVehicleExit {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::server::packet::PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_data::packet::CURRENT_MC_VERSION;
        use pumpkin_protocol::{
            ClientPacket, ServerPacket, java::client::play::CPlayerPosition,
            packet::MultiVersionJavaPacket,
        };
        use pumpkin_util::version::JavaMinecraftVersion;

        Box::pin(async move {
            if event.packet_id
                == pumpkin_protocol::java::client::play::CKeepAlive::to_id(CURRENT_MC_VERSION)
            {
                return;
            }
            if self.cancel.load(Ordering::Acquire) {
                event.cancelled = true;
                return;
            }
            if event.packet_id != CPlayerPosition::to_id(CURRENT_MC_VERSION) {
                event.cancelled = true;
                return;
            }
            if let Ok(mut packet) =
                CPlayerPosition::read(&mut event.payload.as_ref(), &CURRENT_MC_VERSION)
            {
                let mut wire = Vec::new();
                let version = self.version;
                event.packet_id = if version == JavaMinecraftVersion::V_1_8 {
                    0x08
                } else {
                    0x3e
                };
                if self.rewrite_teleport_id && packet.write_packet_data(&mut wire, &version).is_ok()
                {
                    event
                        .extra_packets
                        .push((event.packet_id, std::mem::take(&mut wire).into()));
                    packet.teleport_id.0 += 1;
                }
                if packet.write_packet_data(&mut wire, &version).is_ok() {
                    event.payload = wire.into();
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn translated_java_vehicle_exit_retains_its_pending_confirmation() -> TestResult {
    translated_java_vehicle_exit(false, false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn translated_java_vehicle_exit_drops_an_unowned_id_before_its_replacement() -> TestResult {
    translated_java_vehicle_exit(true, false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_rotation_translated_legacy_position_preserves_the_seat() -> TestResult {
    translated_java_vehicle_exit(true, true).await
}

async fn translated_java_vehicle_exit(rewrite_teleport_id: bool, rotation: bool) -> TestResult {
    translated_vehicle_position(
        pumpkin_util::version::JavaMinecraftVersion::V_1_20_2,
        rewrite_teleport_id,
        rotation,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_rotation_and_exit_before_java_1_9_require_no_confirmation() -> TestResult {
    for rotation in [true, false] {
        translated_vehicle_position(
            pumpkin_util::version::JavaMinecraftVersion::V_1_8,
            false,
            rotation,
        )
        .await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_legacy_turn_survives_until_ordinary_delivery() -> TestResult {
    use pumpkin_protocol::{
        ServerPacket,
        java::{client::play::CPlayerPosition, packet_decoder::TCPNetworkDecoder},
    };
    use pumpkin_util::version::JavaMinecraftVersion;
    for mounted in [true, false] {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        let (rider, peer) = java_rider(&server, &world, "jeb_")?;
        let client = rider.client.java().ok_or("Missing Java client")?;
        let boat = mounted.then(|| mounted_java_boat(&world, &rider, CENTER));
        client.player.store(Arc::new(Some(rider.clone())));
        let version = JavaMinecraftVersion::V_1_8;
        client.version.store(version);
        let translator = Arc::new(TranslateLegacyVehicleExit {
            cancel: AtomicBool::new(true),
            version,
            rewrite_teleport_id: false,
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(
                translator.clone(),
                EventPriority::Normal,
                None,
            );
        rider.force_set_rotation(45.0, 10.0);
        java_writer_fence(client).await?;
        assert!(!rider.is_awaiting_teleport());
        if let Some(boat) = boat {
            boat.get_entity().remove_passenger(rider.entity_id());
            java_writer_fence(client).await?;
            assert!(!rider.get_entity().has_vehicle());
        }
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        translator.cancel.store(false, Ordering::Release);
        rider.get_entity().set_rotation(12.0, 3.0);
        rider.teleport(CENTER.add_raw(2.0, 0.0, 0.0), None, None, world.clone());
        let outbound = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let packet = decoder.get_raw_packet().await?;
                if packet.id == 0x08 {
                    return Ok::<_, Box<dyn std::error::Error>>(packet);
                }
            }
        })
        .await??;
        let packet = CPlayerPosition::read(&mut outbound.payload.as_ref(), &version)?;
        assert_eq!(
            (packet.yaw, packet.pitch),
            (45.0, 10.0),
            "mounted={mounted}"
        );
        rider.get_entity().set_rotation(21.0, 4.0);
        assert!(!rider.apply_legacy_look());
        world.level.shutdown().await;
    }
    Ok(())
}

async fn translated_vehicle_position(
    version: pumpkin_util::version::JavaMinecraftVersion,
    rewrite_teleport_id: bool,
    rotation: bool,
) -> TestResult {
    use pumpkin_protocol::{
        ClientPacket, ServerPacket,
        java::{packet_decoder::TCPNetworkDecoder, server::play::SConfirmTeleport},
        ser::NetworkReadExt,
    };
    use pumpkin_util::version::JavaMinecraftVersion;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (rider, peer) = java_rider(&server, &world, "jeb_")?;
    let client = rider.client.java().ok_or("Missing Java client")?;
    let boat = mounted_java_boat(&world, &rider, CENTER);
    client.player.store(Arc::new(Some(rider.clone())));
    client.version.store(version);
    server
        .plugin_manager
        .register_blocking::<crate::plugin::server::packet::PacketSentEvent, _>(
            Arc::new(TranslateLegacyVehicleExit {
                cancel: AtomicBool::new(false),
                version,
                rewrite_teleport_id,
            }),
            EventPriority::Normal,
            None,
        );

    let epoch = rider.chunk_send_epoch.load(Ordering::Relaxed);
    if rotation {
        rider.force_set_rotation(45.0, 10.0);
        assert_mounted(boat.get_entity(), rider.get_entity());
    } else {
        boat.get_entity().remove_passenger(rider.entity_id());
    }
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let outbound =
        tokio::time::timeout(std::time::Duration::from_secs(5), decoder.get_raw_packet()).await??;
    let confirms = version >= JavaMinecraftVersion::V_1_9;
    assert_eq!(outbound.id, if confirms { 0x3e } else { 0x08 });
    assert_eq!(outbound.payload.len(), if confirms { 34 } else { 33 });
    let destination = rider.get_entity().pos.load();
    if rotation {
        let packet = pumpkin_protocol::java::client::play::CPlayerPosition::read(
            &mut outbound.payload.as_ref(),
            &version,
        )?;
        assert_eq!(packet.position, destination);
        assert_eq!((packet.yaw, packet.pitch), (45.0, 10.0));
        assert!(packet.relatives.is_empty());
        assert_eq!(rider.chunk_send_epoch.load(Ordering::Relaxed), epoch);
    }
    let pending = *rider
        .awaiting_teleport
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if confirms {
        let teleport_id = (&outbound.payload[33..]).get_var_int()?;
        let mut acknowledgement = Vec::new();
        SConfirmTeleport {
            teleport_id,
            position: destination,
            yaw: 0.0,
            pitch: 0.0,
        }
        .write_packet_data(&mut acknowledgement, &version)?;
        let confirmation = SConfirmTeleport::read(&mut acknowledgement.as_slice(), &version)?;
        client.handle_confirm_teleport(&rider, &confirmation);
        assert!(
            !client.is_closed(),
            "the client's valid acknowledgement disconnected it"
        );
        assert_eq!(pending, Some((teleport_id, destination)));
    } else {
        assert!(pending.is_none(), "pre-1.9 has no confirmation packet");
    }
    assert_eq!(rider.get_entity().pos.load(), destination);
    assert!(
        rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    client.close();
    client.player.store(Arc::new(None));
    world.level.shutdown().await;
    Ok(())
}

struct ObserveExitPacket {
    player: uuid::Uuid,
    packet_id: i32,
    action: ExitPacketAction,
    ran: AtomicBool,
}

impl EventRwHandler<crate::plugin::server::packet::PacketSentEvent> for ObserveExitPacket {
    #[expect(
        clippy::too_many_lines,
        reason = "Keep the mutually exclusive packet listener actions in one match"
    )]
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::server::packet::PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if matches!(
                self.action,
                ExitPacketAction::Relocate(_) | ExitPacketAction::Obstruct
            ) && bedrock_riding_flag(
                event.packet_id,
                &event.payload,
                event.player.entity_id() as u64,
            )
            .is_some()
            {
                return;
            }
            if event.player.gameprofile.id == self.player
                && event.packet_id == self.packet_id
                && !self.ran.swap(true, Ordering::Relaxed)
            {
                match self.action {
                    ExitPacketAction::Teleport(position) => {
                        event.player.request_teleport(position, 20.0, 0.0);
                    }
                    ExitPacketAction::Relocate(position) => {
                        event.player.get_entity().set_pos(position);
                    }
                    ExitPacketAction::Obstruct => {
                        use pumpkin_util::math::position::BlockPos;
                        use pumpkin_world::world::BlockFlags;
                        assert_eq!(event.player.get_entity().pose.load(), EntityPose::Standing);
                        for y in 64..=67 {
                            event.player.world().set_block_state(
                                &BlockPos::new(8, y, 9),
                                Block::STONE.default_state.id,
                                BlockFlags::NOTIFY_ALL,
                            );
                        }
                    }
                    ExitPacketAction::Cancel => event.cancelled = true,
                    ExitPacketAction::ProbeCancellation {
                        relocate,
                        ref recorded,
                    } => {
                        use pumpkin_protocol::java::server::play::SConfirmTeleport;
                        event.cancelled = true;
                        let rider = &event.player;
                        let pending = || {
                            *rider
                                .awaiting_teleport
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                        };
                        let Some((teleport_id, position)) = pending() else {
                            return;
                        };
                        if event.payload.as_ref().get_var_int().ok() != Some(teleport_id) {
                            return;
                        }
                        // Let the retry deadline expire while the listener still owns the packet.
                        rider.tick_counter.fetch_add(21, Ordering::Relaxed);
                        if !rider.is_awaiting_teleport() {
                            return;
                        }
                        if let Some(client) = rider.client.java() {
                            client.handle_confirm_teleport(
                                rider,
                                &SConfirmTeleport {
                                    teleport_id,
                                    position,
                                    yaw: 0.0,
                                    pitch: 0.0,
                                },
                            );
                        }
                        if pending() == Some((teleport_id, position)) {
                            recorded.store(Some(teleport_id));
                        }
                        if relocate {
                            rider.get_entity().set_pos(CENTER.add_raw(2.0, 0.0, 0.0));
                        }
                    }
                    ExitPacketAction::Replace | ExitPacketAction::ReplaceJavaRelativeX => {
                        event.cancelled = true;
                        if let Some(client) = event.player.client.bedrock() {
                            use pumpkin_protocol::bedrock::client::move_player::CMovePlayer;

                            let mut packet = event.player.bedrock_move_packet(
                                CMovePlayer::MODE_TELEPORT,
                                false,
                                0,
                            );
                            packet.position.x += 0.5;
                            if let Ok(data) = client.serialize_packet(&packet)
                                && let Some((id, payload)) =
                                    crate::net::bedrock::split_raw_packet(&data)
                            {
                                event.extra_packets.push((i32::from(id), payload));
                            }
                        } else {
                            use pumpkin_data::packet::CURRENT_MC_VERSION;
                            use pumpkin_protocol::{
                                ClientPacket, PositionFlag, ServerPacket,
                                java::client::play::CPlayerPosition,
                            };

                            if let Ok(mut packet) = CPlayerPosition::read(
                                &mut event.payload.as_ref(),
                                &CURRENT_MC_VERSION,
                            ) {
                                if matches!(self.action, ExitPacketAction::ReplaceJavaRelativeX) {
                                    packet.position.x = 0.5;
                                    packet.relatives.push(PositionFlag::X);
                                } else {
                                    packet.position.x += 0.5;
                                }
                                let mut data = Vec::new();
                                if packet
                                    .write_packet_data(&mut data, &CURRENT_MC_VERSION)
                                    .is_ok()
                                {
                                    event.extra_packets.push((event.packet_id, data.into()));
                                }
                            }
                        }
                    }
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_java_pig_exit_allows_movement_without_a_teleport_ack() -> TestResult {
    check_cancelled_ride(CancelledRide::Exit).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_java_pig_exit_retries_dimension_arrival() -> TestResult {
    check_cancelled_ride(CancelledRide::DimensionExit).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_java_pig_seat_retries_dimension_arrival() -> TestResult {
    check_cancelled_ride(CancelledRide::DimensionSeat).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_java_pig_resend_releases_movement() -> TestResult {
    check_cancelled_ride(CancelledRide::Resend).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_java_pig_resend_retries_dimension_arrival() -> TestResult {
    check_cancelled_ride(CancelledRide::DimensionResend).await
}

#[derive(Clone, Copy, Debug)]
enum CancelledRide {
    Exit,
    Resend,
    DimensionResend,
    DimensionExit,
    DimensionSeat,
}

#[expect(
    clippy::too_many_lines,
    reason = "Follow a single rider and packet stream from reservation through the retry acknowledgement"
)]
async fn check_cancelled_ride(case: CancelledRide) -> TestResult {
    use pumpkin_protocol::{
        ServerPacket,
        java::{
            client::play::{CKeepAlive, CPlayerPosition},
            packet_decoder::TCPNetworkDecoder,
            server::play::{SConfirmTeleport, SPlayerPosition},
        },
    };
    let seat = matches!(case, CancelledRide::DimensionSeat);
    let changing = seat
        || matches!(
            case,
            CancelledRide::DimensionExit | CancelledRide::DimensionResend
        );
    let resend = matches!(case, CancelledRide::Resend | CancelledRide::DimensionResend);
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    let (rider, peer) = java_rider(&server, &world, "jeb_")?;
    let client = rider.client.java().ok_or("Missing Java client")?;
    client.player.store(Arc::new(Some(rider.clone())));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(pig.clone()));
    if !seat {
        pig.get_entity()
            .add_passenger_silently(pig.clone(), rider.clone());
        crate::entity::position_rider(pig.as_ref(), rider.as_ref());
        assert_mounted(pig.get_entity(), rider.get_entity());
    }
    rider
        .is_changing_dimension
        .store(changing, Ordering::Relaxed);
    if changing {
        rider.start_teleport(CENTER);
    }
    let listener = Arc::new(ObserveExitPacket {
        player: rider.gameprofile.id,
        packet_id: CPlayerPosition::to_id(CURRENT_MC_VERSION),
        action: ExitPacketAction::ProbeCancellation {
            relocate: matches!(case, CancelledRide::DimensionExit),
            recorded: AtomicCell::new(None),
        },
        ran: AtomicBool::new(resend),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);

    if seat {
        assert!(pig.get_entity().add_passenger(pig.clone(), rider.clone()));
    } else {
        let exited = pig.get_entity().remove_passenger(rider.entity_id());
        if !matches!(case, CancelledRide::DimensionExit) {
            assert!(exited);
        }
    }
    java_writer_fence(client).await?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    if resend {
        assert!(client.try_send_packet(&CKeepAlive::new(72)));
        let packets = outbound_packets_before_marker(&mut decoder, listener.packet_id).await?;
        assert_eq!(packets.len(), 1);
        listener.ran.store(false, Ordering::Relaxed);
        rider.tick_counter.fetch_add(21, Ordering::Relaxed);
        client.handle_position(
            &rider,
            &server,
            &SPlayerPosition {
                position: CENTER,
                collision: 0,
            },
        );
        java_writer_fence(client).await?;
    }
    assert_eq!(rider.is_passenger(), seat);
    let ExitPacketAction::ProbeCancellation { ref recorded, .. } = listener.action else {
        return Err("unexpected action".into());
    };
    let teleport_id = recorded
        .load()
        .ok_or("provisional reservation was missing, retried or confirmed")?;
    let pending = || {
        *rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    let current = rider.get_entity().pos.load();
    if matches!(case, CancelledRide::DimensionExit) {
        assert_eq!(current, CENTER.add_raw(2.0, 0.0, 0.0));
    }
    client.handle_confirm_teleport(
        &rider,
        &SConfirmTeleport {
            teleport_id,
            position: CENTER,
            yaw: 0.0,
            pitch: 0.0,
        },
    );
    assert!(!client.is_closed(), "late confirmation closed {case:?}");
    assert_eq!(rider.get_entity().pos.load(), current);
    assert_eq!(
        pending(),
        changing.then_some((teleport_id, current)),
        "{case:?}"
    );
    assert_eq!(
        rider.is_changing_dimension.load(Ordering::Relaxed),
        changing
    );
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    assert!(
        outbound_packets_before_marker(&mut decoder, listener.packet_id)
            .await?
            .is_empty()
    );

    let position = current.add_raw(0.25, 0.0, 0.0);
    let move_player = || {
        client.handle_position(
            &rider,
            &server,
            &SPlayerPosition {
                position,
                collision: 0,
            },
        );
    };
    if changing {
        let current = current.add_raw(0.5, 0.0, 0.0);
        rider.get_entity().set_pos(current);
        rider.tick_counter.fetch_add(20, Ordering::Relaxed);
        move_player();
        assert_eq!(pending().map(|(id, _)| id), Some(teleport_id));
        if seat {
            listener.ran.store(false, Ordering::Relaxed);
        }
        rider.tick_counter.fetch_add(1, Ordering::Relaxed);
        move_player();
        let mut current = current;
        if seat {
            java_writer_fence(client).await?;
            assert!(listener.ran.load(Ordering::Relaxed));
            current = current.add_raw(0.5, 0.0, 0.0);
            rider.get_entity().set_pos(current);
            // Move the seat while the writer is processing the successful retry.
            server.plugin_manager.register_blocking(
                Arc::new(ObserveExitPacket {
                    player: rider.gameprofile.id,
                    packet_id: listener.packet_id,
                    action: ExitPacketAction::Relocate(current.add_raw(0.25, 0.0, 0.0)),
                    ran: AtomicBool::new(false),
                }),
                EventPriority::Normal,
                None,
            );
            rider.tick_counter.fetch_add(21, Ordering::Relaxed);
            move_player();
        }
        assert!(client.try_send_packet(&CKeepAlive::new(74)));
        let packets = outbound_packets_before_marker(&mut decoder, listener.packet_id).await?;
        let [packet] = packets.as_slice() else {
            return Err("expected one dimension retry".into());
        };
        let retry = CPlayerPosition::read(&mut packet.payload.as_ref(), &CURRENT_MC_VERSION)?;
        assert_ne!(retry.teleport_id, teleport_id);
        assert_eq!(retry.position, current);
        let live = rider.get_entity().pos.load();
        if seat {
            assert_eq!(live, current.add_raw(0.25, 0.0, 0.0));
        }
        client.handle_confirm_teleport(
            &rider,
            &SConfirmTeleport {
                teleport_id: retry.teleport_id,
                position: current,
                yaw: 0.0,
                pitch: 0.0,
            },
        );
        assert!(!rider.is_changing_dimension.load(Ordering::Relaxed));
        assert_eq!(rider.get_entity().pos.load(), live);
        assert!(pending().is_none());
    } else {
        move_player();
        assert_eq!(rider.get_entity().pos.load(), position);
    }
    assert!(!client.is_closed());
    client.close();
    client.player.store(Arc::new(None));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "Follow the respawn listener and seat acknowledgement on the same connection"
)]
async fn java_vehicle_arrival_preserves_a_seat_from_respawn() -> TestResult {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::java::{
        client::play::{CKeepAlive, CPlayerPosition, CRespawn},
        packet_decoder::TCPNetworkDecoder,
        server::play::SConfirmTeleport,
    };

    struct Board(Arc<dyn EntityBase>, bool, AtomicCell<Option<Vector3<f64>>>);
    impl EventRwHandler<PacketSentEvent> for Board {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CRespawn::to_id(CURRENT_MC_VERSION) {
                    self.0
                        .get_entity()
                        .add_passenger_silently(self.0.clone(), event.player.clone());
                    crate::entity::position_rider(self.0.as_ref(), event.player.as_ref());
                    self.2.store(Some(event.player.get_entity().pos.load()));
                    if self.1 {
                        event.player.start_teleport(CENTER);
                    }
                }
            })
        }
    }
    for newer in [false, true] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let nether = server.create_world("nether".to_owned(), Dimension::THE_NETHER);
        activate_origin_chunk(&nether);
        let (rider, peer) = java_rider(&server, &world, "Rider")?;
        let client = rider.client.java().ok_or("Missing Java client")?;
        client.set_player(rider.clone());
        let pig = PigEntity::new(Entity::new(nether.clone(), CENTER, &EntityType::PIG));
        assert!(nether.spawn_entity(pig.clone()));
        let board = Arc::new(Board(pig.clone(), newer, AtomicCell::new(None)));
        server
            .plugin_manager
            .register_blocking(board.clone(), EventPriority::Normal, None);
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let ((), positions) = tokio::join!(
            async {
                rider
                    .teleport_world(nether.clone(), CENTER, None, None)
                    .await;
                assert!(client.try_send_packet(&CKeepAlive::new(80)));
            },
            outbound_packets_before_marker(
                &mut decoder,
                CPlayerPosition::to_id(CURRENT_MC_VERSION)
            )
        );
        assert!(positions?.is_empty());
        let seat = board.2.load().ok_or("missing seat position")?;
        assert_ne!(seat, CENTER);
        assert_eq!(rider.get_entity().pos.load(), seat);
        assert_mounted(pig.get_entity(), rider.get_entity());
        assert!(rider.is_changing_dimension.load(Ordering::Relaxed));
        let pending = || {
            *rider
                .awaiting_teleport
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        let (id, position) = pending().ok_or("lost Java dimension arrival")?;
        if newer {
            assert_eq!(position, CENTER);
        } else {
            assert_eq!(position, rider.get_entity().pos.load());
            rider.tick_counter.fetch_add(21, Ordering::Relaxed);
            rider.set_client_loaded(true);
            client.handle_position(
                &rider,
                &server,
                &pumpkin_protocol::java::server::play::SPlayerPosition {
                    position,
                    collision: 0,
                },
            );
            assert_ne!(pending().map(|pair| pair.0), Some(id));
            assert!(client.try_send_packet(&CKeepAlive::new(81)));
            let packets = outbound_packets_before_marker(
                &mut decoder,
                CPlayerPosition::to_id(CURRENT_MC_VERSION),
            )
            .await?;
            assert_eq!(packets.len(), 1);
        }
        let (teleport_id, position) = pending().ok_or("missing confirmation")?;
        client.handle_confirm_teleport(
            &rider,
            &SConfirmTeleport {
                teleport_id,
                position,
                yaw: 0.0,
                pitch: 0.0,
            },
        );
        assert!(pending().is_none());
        assert!(!rider.is_changing_dimension.load(Ordering::Relaxed));
        assert_mounted(pig.get_entity(), rider.get_entity());
        client.close();
        client.player.store(Arc::new(None));
        nether.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strider_advancement_can_replace_the_stick_before_damage() -> TestResult {
    use crate::{
        entity::passive::strider::StriderEntity,
        plugin::api::events::player::player_advancement_done::PlayerAdvancementDoneEvent,
    };
    use pumpkin_data::{
        advancement::Advancement, data_component_impl::EquipmentSlot, item::Item,
        item_stack::ItemStack,
    };

    fn listen_for_strider_advancement(player: &Arc<crate::entity::player::Player>) {
        let mut progress = player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        progress.set_player(player);
        progress
            .progress
            .get_mut_or_start_progress(Advancement::NETHER_RIDE_STRIDER);
        progress.register_listeners(Advancement::NETHER_RIDE_STRIDER);
    }

    struct ReplaceStick;
    impl EventRwHandler<PlayerAdvancementDoneEvent> for ReplaceStick {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerAdvancementDoneEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.advancement_id == Advancement::NETHER_RIDE_STRIDER.id.to_string() {
                    let inventory = event.player.inventory();
                    assert_eq!(inventory.get_slot(0).get_damage(), 0);
                    inventory.set_slot(0, ItemStack::new(1, &Item::WARPED_FUNGUS_ON_A_STICK));
                }
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let strider = StriderEntity::new(Entity::new(world.clone(), CENTER, &EntityType::STRIDER));
    assert!(world.spawn_entity(strider.clone()));
    strider
        .get_entity()
        .add_passenger_silently(strider.clone(), player.clone());
    assert_mounted(strider.get_entity(), player.get_entity());
    listen_for_strider_advancement(&player);
    server
        .plugin_manager
        .register_blocking(Arc::new(ReplaceStick), EventPriority::Normal, None);
    let stick = ItemStack::new(1, &Item::WARPED_FUNGUS_ON_A_STICK);
    let original = stick.uid;
    player.inventory().set_slot(0, stick);
    assert!(!player.damage_item_in_slot(&EquipmentSlot::MAIN_HAND, 1));
    let replacement = player.inventory().get_slot(0);
    assert_ne!(replacement.uid, original);
    assert_eq!(replacement.get_damage(), 0);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_exit_acknowledges_a_plugin_replacement_packet() -> TestResult {
    java_vehicle_exit_acknowledges_observed_position(ExitPacketAction::Replace).await?;
    java_vehicle_exit_acknowledges_observed_position(ExitPacketAction::ReplaceJavaRelativeX).await
}

async fn java_vehicle_exit_acknowledges_observed_position(action: ExitPacketAction) -> TestResult {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ClientPacket, PositionFlag, RawPacket, ServerPacket,
        java::{
            client::play::{CKeepAlive, CPlayerPosition},
            packet_decoder::TCPNetworkDecoder,
            server::play::SConfirmTeleport,
        },
        packet::MultiVersionJavaPacket,
    };
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 9, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(9, 63, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (rider, peer) = java_rider(&server, &world, "jeb_")?;
    let client = rider.client.java().ok_or("Missing Java client")?;
    client.player.store(Arc::new(Some(rider.clone())));
    let boat = mounted_java_boat(&world, &rider, CENTER);
    let relative_x = matches!(action, ExitPacketAction::ReplaceJavaRelativeX);
    if relative_x {
        rider.get_entity().set_rotation(-90.0, 0.0);
    }
    let before_exit = rider.get_entity().pos.load();
    let listener = Arc::new(ObserveExitPacket {
        player: rider.gameprofile.id,
        packet_id: CPlayerPosition::to_id(CURRENT_MC_VERSION),
        action,
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<crate::plugin::server::packet::PacketSentEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );

    boat.get_entity().remove_passenger(rider.entity_id());
    java_writer_fence(client).await?;
    let original_exit = rider.get_entity().pos.load();
    let mut destination = original_exit;
    if relative_x {
        destination.x = before_exit.x + 0.5;
        assert_ne!(before_exit.x, original_exit.x);
    }
    assert!(listener.ran.load(Ordering::Relaxed));
    assert!(!rider.is_passenger());
    assert!(!boat.get_entity().has_passenger(rider.entity_id()));
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let observed =
        outbound_packets_before_marker(&mut decoder, CPlayerPosition::to_id(CURRENT_MC_VERSION))
            .await?;
    let [outgoing] = observed.as_slice() else {
        return Err("Expected one winning position packet".into());
    };
    let sent = CPlayerPosition::read(&mut outgoing.payload.as_ref(), &CURRENT_MC_VERSION)?;
    assert!(sent.relatives.contains(&PositionFlag::RotateDelta));
    let wire_x = if relative_x { 0.5 } else { destination.x };
    assert_eq!(
        sent.position,
        Vector3::new(wire_x, destination.y, destination.z)
    );
    let pending = || {
        *rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    assert_eq!(pending(), Some((sent.teleport_id, destination)));
    let mut payload = Vec::new();
    SConfirmTeleport {
        teleport_id: sent.teleport_id,
        position: destination,
        yaw: sent.yaw,
        pitch: sent.pitch,
    }
    .write_packet_data(&mut payload, &CURRENT_MC_VERSION)?;
    rider.inbound_packets.push(RawPacket {
        id: SConfirmTeleport::to_id(CURRENT_MC_VERSION),
        payload: payload.into(),
    });
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(pending(), None);
    assert_eq!(rider.get_entity().pos.load(), destination);
    assert!(!client.is_closed());
    client.close();
    client.player.store(Arc::new(None));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_exit_preserves_a_relocation_from_outgoing_pose_metadata() -> TestResult {
    vehicle_exit_rechecks_outgoing_pose_metadata(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_exit_rechecks_clearance_after_outgoing_pose_metadata() -> TestResult {
    vehicle_exit_rechecks_outgoing_pose_metadata(true).await
}

async fn vehicle_exit_rechecks_outgoing_pose_metadata(obstruct: bool) -> TestResult {
    use pumpkin_protocol::{bedrock::client::set_actor_data::CSetActorData, packet::Packet};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for z in 7..=10 {
        chunk.set_block_absolute_y(8, 63, z, Block::STONE.default_state.id);
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (rider, _packets) = bedrock_rider(&server, &world, "jeb_").await?;
    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    cart.get_entity().set_rotation(-90.0, 0.0);
    cart.get_entity()
        .velocity
        .store(Vector3::new(0.25, 0.0, 0.0));
    world.spawn_entity(cart.clone());
    cart.get_entity().add_passenger(cart.clone(), rider.clone());
    let entity = rider.get_entity();
    entity.set_pose(EntityPose::Crouching);
    let destination = Vector3::new(13.5, 65.0, 13.5);
    let listener = Arc::new(ObserveExitPacket {
        player: rider.gameprofile.id,
        packet_id: CSetActorData::PACKET_ID,
        action: if obstruct {
            ExitPacketAction::Obstruct
        } else {
            ExitPacketAction::Relocate(destination)
        },
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<crate::plugin::server::packet::PacketSentEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );

    cart.get_entity().remove_passenger(rider.entity_id());
    assert!(listener.ran.load(Ordering::Relaxed));
    assert_eq!(entity.pose.load(), EntityPose::Standing);
    if obstruct {
        assert_eq!(entity.pos.load(), Vector3::new(8.5, 64.0, 7.5));
    } else {
        assert_eq!(entity.pos.load(), destination);
        assert!(
            rider
                .awaiting_teleport
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none()
        );
    }
    assert!(!entity.has_vehicle());
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locked_java_vehicle_keeps_its_position_without_a_rider_teleport() -> TestResult {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ClientPacket, RawPacket, ServerPacket,
        java::{
            client::play::{CKeepAlive, CMoveVehicle},
            packet_decoder::TCPNetworkDecoder,
            server::play::SPlayerRotation,
        },
        packet::MultiVersionJavaPacket,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (rider, peer) = java_rider(&server, &world, "Notch")?;
    let boat = mounted_java_boat(&world, &rider, CENTER);
    rider.set_movement_locked(true);
    let mut data = Vec::new();
    SPlayerRotation {
        yaw: 35.0,
        pitch: 0.0,
        ground: false,
        horizontal_collision: false,
    }
    .write_packet_data(&mut data, &CURRENT_MC_VERSION)?;
    rider.inbound_packets.push(RawPacket {
        id: SPlayerRotation::to_id(CURRENT_MC_VERSION),
        payload: data.into(),
    });
    queue_vehicle_position(&rider, CENTER.add_raw(1.0, 0.0, 0.0), 35.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(boat.get_entity().pos.load(), CENTER);
    assert!((rider.get_entity().yaw.load() - 35.0).abs() < f32::EPSILON);
    assert!(
        rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    let client = rider.client.java().ok_or("Missing Java client")?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let move_id = CMoveVehicle::to_id(CURRENT_MC_VERSION);
    let packets = outbound_packets_before_marker(&mut decoder, move_id).await?;
    let [correction] = packets.as_slice() else {
        return Err("Expected exactly one vehicle correction".into());
    };
    let correction = CMoveVehicle::read(&mut correction.payload.as_ref(), &CURRENT_MC_VERSION)?;
    let corrected = Vector3::new(correction.x, correction.y, correction.z);
    assert_eq!(corrected, CENTER);
    queue_vehicle_position(&rider, corrected, correction.yaw)?;
    queue_vehicle_position(
        &rider,
        corrected.add_raw(0.000_005, 0.0, 0.0),
        correction.yaw,
    )?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert!(client.try_send_packet(&CKeepAlive::new(74)));
    assert!(
        outbound_packets_before_marker(&mut decoder, move_id)
            .await?
            .is_empty()
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fully_blocked_java_vehicle_proposal_drops_the_last_recorded_crossing() -> TestResult {
    use pumpkin_util::math::position::BlockPos;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    let pad = BlockPos::new(7, 64, 8);
    chunk.set_block_absolute_y(7, 63, 8, Block::WATER.default_state.id);
    chunk.set_block_absolute_y(7, 64, 8, Block::LILY_PAD.default_state.id);
    chunk.set_block_absolute_y(12, 64, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let start = Vector3::new(4.5, 64.125, 8.5);
    let boat = Arc::new(TestContactVehicle(Entity::new(
        world.clone(),
        start,
        &EntityType::OAK_BOAT,
    )));
    let entity = boat.get_entity();
    world.spawn_entity(boat.clone());
    entity.add_passenger_silently(boat.clone(), rider.clone());
    assert_mounted(entity, rider.get_entity());
    let half_width = entity.bounding_box.load().max.x - start.x;
    let beside_wall = Vector3::new(12.0 - half_width, start.y, start.z);
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    queue_vehicle_position(&rider, beside_wall, 25.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(entity.pos.load(), beside_wall);
    assert!(entity.vehicle_block_effect_reach() > 0.0);
    queue_vehicle_position(&rider, beside_wall.add_raw(0.5, 0.0, 0.0), 70.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(entity.pos.load(), beside_wall);
    assert!(entity.horizontal_collision.load(Ordering::Relaxed));
    assert!((entity.yaw.load() - 70.0).abs() < f32::EPSILON);
    assert_eq!(world.get_block(&pad), &Block::LILY_PAD);
    assert!(entity.apply_recorded_vehicle_block_effects(boat.as_ref(), beside_wall));
    assert_eq!(world.get_block(&pad), &Block::LILY_PAD);
    world.level.shutdown().await;
    Ok(())
}

struct InvertMountFromListener {
    rider: Arc<dyn EntityBase>,
    mount: Arc<dyn EntityBase>,
}

impl EventRwHandler<crate::plugin::api::events::entity::entity_mount::EntityMountEvent>
    for InvertMountFromListener
{
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::entity::entity_mount::EntityMountEvent,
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
    use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;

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

struct RemountFromPassengerPacket {
    rider: Arc<crate::entity::player::Player>,
    boat: Arc<BoatEntity>,
    ran: AtomicBool,
    dismounts: Mutex<Vec<(Vector3<f64>, bool)>>,
}

impl EventRwHandler<GenericGameEvent> for RemountFromPassengerPacket {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_data::game_event::GameEvent;

        Box::pin(async move {
            if event.event_key == GameEvent::EntityDismount.name() {
                let attached = self.rider.is_passenger()
                    || self
                        .boat
                        .get_entity()
                        .has_passenger(self.rider.get_entity().entity_id);
                self.dismounts
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((event.position, attached));
            }
        })
    }
}

impl EventRwHandler<crate::plugin::server::packet::PacketSentEvent> for RemountFromPassengerPacket {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::server::packet::PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_data::packet::CURRENT_MC_VERSION;
        use pumpkin_protocol::{
            java::client::play::CSetPassengers, packet::MultiVersionJavaPacket, ser::NetworkReadExt,
        };

        Box::pin(async move {
            let mut data = event.payload.as_ref();
            if event.player.get_entity().entity_id == self.rider.get_entity().entity_id
                && event.packet_id == CSetPassengers::to_id(CURRENT_MC_VERSION)
                && data
                    .get_var_int()
                    .is_ok_and(|id| id.0 == self.boat.get_entity().entity_id)
                && data.get_var_int().is_ok_and(|count| count.0 == 0)
                && !self.ran.swap(true, Ordering::Relaxed)
            {
                assert!(
                    self.boat
                        .get_entity()
                        .add_passenger_forced(self.boat.clone(), self.rider.clone())
                );
                self.boat
                    .get_entity()
                    .set_pos(CENTER.add_raw(1.0, 0.0, 0.0));
                event.cancelled = true;
                event
                    .extra_packets
                    .push((event.packet_id, event.payload.clone()));
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_remount_wins_over_the_older_passenger_list_for_all_recipients() -> TestResult
{
    use crate::plugin::server::packet::PacketSentEvent;
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        java::{
            client::play::{CKeepAlive, CSetPassengers},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
        ser::NetworkReadExt,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (rider, rider_peer) = java_rider(&server, &world, "Notch")?;
    let (watcher, watcher_peer) = java_rider(&server, &world, "jeb_")?;
    let rider_client = rider.client.java().ok_or("Missing rider's Java client")?;
    let watcher_client = watcher
        .client
        .java()
        .ok_or("Missing watcher's Java client")?;
    watch_vehicle_chunk(&rider)?;
    watch_vehicle_chunk(&watcher)?;
    rider.get_entity().set_pos(CENTER);
    world
        .entity_tracker
        .add_entity(&(rider.clone() as Arc<dyn EntityBase>), &world);
    rider_client.player.store(Arc::new(Some(rider.clone())));
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    assert!(boat.get_entity().add_passenger(boat.clone(), rider.clone()));
    java_writer_fence(rider_client).await?;
    java_writer_fence(watcher_client).await?;
    let listener = Arc::new(RemountFromPassengerPacket {
        rider: rider.clone(),
        boat: boat.clone(),
        ran: AtomicBool::new(false),
        dismounts: Mutex::default(),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);

    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(listener.clone(), EventPriority::Normal, None);

    boat.get_entity()
        .remove_passenger(rider.get_entity().entity_id);
    java_writer_fence(rider_client).await?;
    assert!(listener.ran.load(Ordering::Relaxed));
    assert_eq!(
        listener
            .dismounts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_slice(),
        [(CENTER, false)]
    );
    assert_mounted(boat.get_entity(), rider.get_entity());
    let packet_id = CSetPassengers::to_id(CURRENT_MC_VERSION);
    for (client, peer) in [(rider_client, rider_peer), (watcher_client, watcher_peer)] {
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets = outbound_packets_before_marker(&mut decoder, packet_id).await?;
        assert!(
            packets.len() >= 2,
            "expected the initial mount and the remount"
        );
        for (index, raw) in packets.iter().enumerate() {
            let mut data = raw.payload.as_ref();
            assert_eq!(data.get_var_int()?.0, boat.get_entity().entity_id);
            let count = data.get_var_int()?.0;
            // The observer's writer may deliver the unlink before the rider callback remounts.
            if count == 0 && std::ptr::eq(client, watcher_client) && index == 1 && packets.len() > 2
            {
                continue;
            }
            assert_eq!(count, 1, "a stale passenger list reached the client");
            assert_eq!(data.get_var_int()?.0, rider.get_entity().entity_id);
        }
    }
    assert!(
        rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|(_, pending)| pending == rider.get_entity().pos.load())
    );
    rider_client.close();
    rider_client.player.store(Arc::new(None));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_vehicle_boarding_rechecks_rider_eligibility() -> TestResult {
    use crate::plugin::api::events::vehicle::vehicle_enter::VehicleEnterEvent;

    struct SneakOnEnter {
        rider: Arc<dyn EntityBase>,
        ran: AtomicBool,
    }

    impl EventRwHandler<VehicleEnterEvent> for SneakOnEnter {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            _event: &'a mut VehicleEnterEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if !self.ran.swap(true, Ordering::Relaxed) {
                    self.rider.get_entity().set_sneaking(true);
                }
            })
        }
    }

    for kind in [&EntityType::OAK_BOAT, &EntityType::MINECART] {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        activate_origin_chunk(&world);
        let base = Entity::new(world.clone(), CENTER, kind);
        base.set_has_no_gravity(true);
        let vehicle: Arc<dyn EntityBase> = if kind == &EntityType::OAK_BOAT {
            Arc::new(BoatEntity::new(base))
        } else {
            Arc::new(AbstractMinecart::from_entity(base))
        };
        let pig = PigEntity::new(Entity::new(
            world.clone(),
            CENTER.add_raw(0.25, 0.0, 0.0),
            &EntityType::PIG,
        ));
        world.spawn_entity(vehicle.clone());
        world.spawn_entity(pig.clone());
        let listener = Arc::new(SneakOnEnter {
            rider: pig.clone(),
            ran: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<VehicleEnterEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        let entity = vehicle.get_entity();
        let tick = || {
            entity.set_pos(CENTER);
            if kind == &EntityType::MINECART {
                entity.velocity.store(Vector3::new(0.2, 0.0, 0.0));
            }
            vehicle.tick(vehicle.as_ref(), &server);
        };

        assert!(pig.can_ride(vehicle.as_ref()));
        tick();
        assert!(listener.ran.load(Ordering::Relaxed));
        assert!(pig.get_entity().is_sneaking());
        assert!(
            !vehicle.is_vehicle(),
            "{} linked an ineligible rider",
            kind.resource_name
        );
        assert!(!pig.is_passenger());

        pig.get_entity().set_sneaking(false);
        tick();
        assert_mounted(entity, pig.get_entity());
        world.level.shutdown().await;
    }
    Ok(())
}

struct ObserveVehicleContact;

impl<E: crate::plugin::Payload> EventRwHandler<E> for ObserveVehicleContact {
    fn handle<'a>(&'a self, _server: &'a Arc<Server>, _event: &'a mut E) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_ticks_with_unbounded_actions_request_serial_execution() -> TestResult {
    use super::entity_islands::{EntityReach, plugins_observe_entity_ticks, resolve};

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let config = pumpkin_config::world::EntityIslandsConfig::default();
    let runs_parallel = |kind| {
        let cart = AbstractMinecart::from_entity(Entity::new(world.clone(), CENTER, kind));
        resolve(vec![EntityReach::of(&cart, &config)], &config).is_some()
    };
    assert!(runs_parallel(&EntityType::HOPPER_MINECART));
    assert!(!runs_parallel(&EntityType::TNT_MINECART));
    assert!(!runs_parallel(&EntityType::COMMAND_BLOCK_MINECART));
    assert!(runs_parallel(&EntityType::MINECART));
    assert!(!plugins_observe_entity_ticks(&server.plugin_manager));
    register_vehicle_contact_listener::<
        crate::plugin::api::events::entity::entity_mount::EntityMountEvent,
    >(&server);
    assert!(plugins_observe_entity_ticks(&server.plugin_manager));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_history_reaches_unbounded_block_break_listeners() -> TestResult {
    exercise_vehicle_history_listener(
        register_vehicle_contact_listener::<BlockBreakEvent>,
        &[&Block::LILY_PAD, &Block::POWDER_SNOW],
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_history_reaches_unbounded_block_drop_listeners() -> TestResult {
    exercise_vehicle_history_listener(
        register_vehicle_contact_listener::<BlockDropItemEvent>,
        &[&Block::LILY_PAD],
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_history_reaches_unbounded_block_physics_listeners() -> TestResult {
    exercise_vehicle_history_listener(
        register_vehicle_contact_listener::<BlockPhysicsEvent>,
        &[&Block::LILY_PAD, &Block::STONE_PRESSURE_PLATE],
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_history_reaches_unbounded_block_redstone_listeners() -> TestResult {
    exercise_vehicle_history_listener(
        register_vehicle_contact_listener::<BlockRedstoneEvent>,
        &[&Block::STONE_PRESSURE_PLATE],
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_history_reaches_unbounded_cauldron_listeners() -> TestResult {
    exercise_vehicle_history_listener(
        register_vehicle_contact_listener::<CauldronLevelChangeEvent>,
        &[&Block::WATER_CAULDRON, &Block::POWDER_SNOW_CAULDRON],
    )
    .await
}

fn register_vehicle_contact_listener<E>(server: &Server)
where
    E: Payload + Send + Sync + 'static,
    ObserveVehicleContact: EventRwHandler<E>,
{
    server.plugin_manager.register_blocking::<E, _>(
        Arc::new(ObserveVehicleContact),
        EventPriority::Normal,
        None,
    );
}

async fn exercise_vehicle_history_listener(
    register_listener: fn(&Server),
    blocks: &[&Block],
) -> TestResult {
    use super::entity_islands::{self, BlockWriteCheck, EntityReach, TickReach};
    use pumpkin_util::math::boundingbox::BoundingBox;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let center = ChunkData::empty_sync(0, 0);
    center.set_block_absolute_y(8, 64, 8, Block::POWDER_SNOW.default_state.id);
    for (x, z) in (0..=3).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
        let chunk = if (x, z) == (0, 0) {
            center.clone()
        } else {
            ChunkData::empty_sync(x, z)
        };
        world.level.loaded_chunks.insert(Vector2::new(x, z), chunk);
    }
    let shift = Vector3::new(19.0, 0.0, 0.0);
    let vehicle = TestContactVehicle(Entity::new(
        world.clone(),
        CENTER + shift,
        &EntityType::MINECART,
    ));
    vehicle
        .get_entity()
        .fire_ticks
        .store(100, Ordering::Relaxed);
    let config = pumpkin_config::world::EntityIslandsConfig {
        unaudited_reach: 0.0,
        ..Default::default()
    };
    let needs_serial = |peer_writes_near_vehicle| -> Result<bool, Box<dyn std::error::Error>> {
        let report = EntityReach::of(&vehicle, &config);
        let checks = [
            report.block_write_check(&vehicle),
            BlockWriteCheck::Unconditional,
        ];
        let mut reaches =
            entity_islands::resolve(vec![report], &config).ok_or("Unexpected unresolved reach")?;
        let mut writer = TickReach::conservative(
            &BoundingBox::new_array([128.0, 64.0, 8.0], [129.0, 65.0, 9.0]),
            0.0,
            vec![],
        );
        if peer_writes_near_vehicle {
            writer.block_writes =
                Some(BoundingBox::new_array([27.0, 64.0, 8.0], [28.0, 65.0, 9.0]));
        }
        reaches.push(writer);
        entity_islands::prune_block_writes(&world, &mut reaches, &checks, &[])
            .ok_or("Unexpected contact planning budget")?;
        let nodes = reaches
            .into_iter()
            .enumerate()
            .map(|(i, reach)| (i as i32, reach))
            .collect::<Vec<_>>();
        Ok(entity_islands::partition(&nodes, &[], &[]).is_none())
    };
    assert!(!needs_serial(false)?);
    register_listener(&server);
    assert!(!needs_serial(false)?);
    assert!(needs_serial(true)?);
    vehicle
        .get_entity()
        .record_vehicle_movement(CENTER, shift, shift);
    for block in blocks {
        center.set_block_absolute_y(8, 64, 8, block.default_state.id);
        assert!(needs_serial(false)?, "{block:?} reached the listener");
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_destination_compares_all_collision_boxes_of_the_same_block() -> TestResult {
    use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos};

    let directory = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::OAK_STAIRS.default_state.id);
    chunk.set_block_absolute_y(9, 64, 8, Block::OAK_STAIRS.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let block = BlockPos::new(8, 64, 8);
    let upper = world
        .get_block_state(&block)
        .get_block_collision_shapes_at(&block)
        .map(|shape| shape.at_pos(block))
        .find(|bounds| bounds.min.y > 64.0)
        .ok_or("Expected an upper stair box")?;
    let center = (upper.min + upper.max) * 0.5;
    let original = BoundingBox::new(
        Vector3::new(center.x - 0.1, 64.2, center.z - 0.1),
        Vector3::new(center.x + 0.1, 64.3, center.z + 0.1),
    );
    let boat = BoatEntity::new(Entity::new(world.clone(), CENTER, &EntityType::OAK_BOAT));
    assert!(!upper.intersects(&original));
    assert!(upper.intersects(&original.shift(Vector3::new(0.0, 0.5, 0.0))));
    assert!(!world.has_new_vehicle_collision(&boat, original, Vector3::new(0.0, 0.5, 0.0)));
    assert!(world.has_new_vehicle_collision(&boat, original, Vector3::new(1.0, 0.0, 0.0)));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_java_look_packets_do_not_overwrite_accepted_vehicle_movement() -> TestResult {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ClientPacket, RawPacket,
        java::server::play::{SClientTickEnd, SPlayerRotation},
        packet::MultiVersionJavaPacket,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let boat = mounted_java_boat(&world, &rider, CENTER);
    let queue_look = || -> TestResult {
        let mut payload = Vec::new();
        SPlayerRotation {
            yaw: 20.0,
            pitch: 0.0,
            ground: false,
            horizontal_collision: false,
        }
        .write_packet_data(&mut payload, &CURRENT_MC_VERSION)?;
        rider.inbound_packets.push(RawPacket {
            id: SPlayerRotation::to_id(CURRENT_MC_VERSION),
            payload: payload.into(),
        });
        Ok(())
    };
    let end_tick = async || {
        rider.inbound_packets.push(RawPacket {
            id: SClientTickEnd::to_id(CURRENT_MC_VERSION),
            payload: bytes::Bytes::new(),
        });
        world.process_player_packets(&server).await
    };

    let movement = Vector3::new(1.0, 0.0, 0.0);
    for look_first in [true, false] {
        if look_first {
            queue_look()?;
        }
        queue_vehicle_position(&rider, boat.get_entity().pos.load() + movement, 0.0)?;
        if !look_first {
            queue_look()?;
        }
        end_tick().await?;
        assert_eq!(rider.get_entity().movement.load(), movement);
    }
    queue_look()?;
    end_tick().await?;
    assert_eq!(rider.get_entity().movement.load(), Vector3::default());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_riding_distance_counts_only_movement_after_boarding() -> TestResult {
    use pumpkin_data::{
        packet::CURRENT_MC_VERSION,
        statistic::{CustomStatistic, StatisticCategory},
    };
    use pumpkin_protocol::{
        ClientPacket, RawPacket, java::server::play::SInteract, packet::MultiVersionJavaPacket,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    world
        .forced_chunks
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(chunk);
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let entry = CENTER.add_raw(-1.0, 0.0, 0.0);
    rider.get_entity().set_pos(entry);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    assert!(!rider.is_passenger());
    let board = |player: &crate::entity::player::Player, vehicle: &Entity| -> TestResult {
        let interact = SInteract {
            entity_id: vehicle.entity_id.into(),
            r#type: 2.into(),
            target_position: Some(Vector3::default()),
            hand: Some(0.into()),
            sneaking: false,
        };
        let mut data = Vec::new();
        interact.write_packet_data(&mut data, &CURRENT_MC_VERSION)?;
        player.inbound_packets.push(RawPacket {
            id: SInteract::to_id(CURRENT_MC_VERSION),
            payload: data.into(),
        });
        Ok(())
    };
    board(&rider, boat.get_entity())?;

    world.tick(&server).await?;
    assert_mounted(boat.get_entity(), rider.get_entity());
    let distance = ((rider.get_entity().pos.load() - entry).length() as f32 * 100.0).round() as i32;
    assert!(distance > 0, "the first ride tick reached the seat");
    let stat = || {
        rider
            .stats
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(StatisticCategory::Custom, CustomStatistic::BoatOneCm as i32)
    };
    assert_eq!(stat(), 0, "boarding a stationary boat adds no distance");
    world.tick(&server).await?;
    assert_eq!(stat(), 0, "the stationary second tick adds no distance");

    let (cart_rider, _cart_peer) = java_rider(&server, &world, "jeb_")?;
    let cart_start = CENTER.add_raw(4.0, 0.0, 0.0);
    cart_rider
        .get_entity()
        .set_pos(cart_start.add_raw(-1.0, 0.0, 0.0));
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        cart_start,
        &EntityType::MINECART,
    )));
    let cart_entity = cart.get_entity();
    cart_entity.velocity.store(Vector3::new(0.2, 0.0, 0.0));
    world.spawn_entity(cart.clone());
    board(&cart_rider, cart_entity)?;
    world.tick(&server).await?;
    assert_mounted(cart_entity, cart_rider.get_entity());
    let cart_distance =
        ((cart_entity.pos.load() - cart_start).length() as f32 * 100.0).round() as i32;
    assert!(cart_distance > 0, "the cart moved after boarding");
    assert_eq!(
        cart_rider
            .stats
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(
                StatisticCategory::Custom,
                CustomStatistic::MinecartOneCm as i32
            ),
        cart_distance,
        "only cart movement after boarding adds distance",
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_riding_distance_follows_each_rider_once_per_tick() -> TestResult {
    use pumpkin_data::statistic::{CustomStatistic, StatisticCategory};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (driver, _driver_peer) = java_rider(&server, &world, "Notch")?;
    let (passenger, _passenger_peer) = java_rider(&server, &world, "jeb_")?;
    let (cart_rider, _cart_peer) = java_rider(&server, &world, "deadmau5")?;
    let boat = mounted_java_boat(&world, &driver, CENTER);
    boat.get_entity()
        .add_passenger(boat.clone(), passenger.clone());
    let cart_pos = CENTER.add_raw(0.0, 0.0, 4.0);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        cart_pos,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    cart.get_entity()
        .add_passenger(cart.clone(), cart_rider.clone());
    crate::entity::ride_tick_riders(boat.as_ref());
    crate::entity::ride_tick_riders(cart.as_ref());

    let players = world.players.load();
    let starts = world.capture_vehicle_rides(&players);
    queue_vehicle_position(&driver, CENTER.add_raw(1.5, 0.0, 0.0), 0.0)?;
    queue_vehicle_position(&driver, CENTER.add_raw(1.0, 0.0, 0.0), 0.0)?;
    world
        .process_packet_batch(&server, players.to_vec())
        .await?;
    cart.get_entity()
        .move_entity(cart.as_ref(), Vector3::new(1.0, 0.0, 0.0));
    crate::entity::ride_tick_riders(boat.as_ref());
    crate::entity::ride_tick_riders(cart.as_ref());
    world.record_vehicle_rides(starts);

    for (rider, stat) in [
        (&driver, CustomStatistic::BoatOneCm),
        (&passenger, CustomStatistic::BoatOneCm),
        (&cart_rider, CustomStatistic::MinecartOneCm),
    ] {
        let stats = rider.stats.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(stats.get(StatisticCategory::Custom, stat as i32), 100);
    }
    let starts = world.capture_vehicle_rides(&players);
    queue_vehicle_position(&driver, CENTER.add_raw(2.0, 0.0, 0.0), 0.0)?;
    world
        .process_packet_batch(&server, players.to_vec())
        .await?;
    assert_eq!(boat.get_entity().pos.load(), CENTER.add_raw(2.0, 0.0, 0.0));
    cart.get_entity()
        .move_entity(cart.as_ref(), Vector3::new(0.25, 0.0, 0.0));
    crate::entity::ride_tick_riders(cart.as_ref());
    server
        .plugin_manager
        .register_blocking::<VehicleExitEvent, _>(
            Arc::new(MoveCartDuringExit(cart.clone())),
            EventPriority::Normal,
            None,
        );
    cart.get_entity().remove_passenger(cart_rider.entity_id());
    assert!(!cart_rider.get_entity().has_vehicle());
    let client = cart_rider
        .client
        .java()
        .ok_or("Missing cart rider client")?;
    // The destination world can prepare the new roster before the source accounts for the ride.
    assert!(!client.prepare_vehicle_movement(&cart_rider));
    boat.get_entity().remove_passenger(driver.entity_id());
    assert!(!driver.get_entity().has_vehicle());
    world.record_vehicle_rides(starts);
    assert_eq!(
        driver.get_stat(StatisticCategory::Custom, CustomStatistic::BoatOneCm as i32),
        200,
    );
    assert_eq!(
        cart_rider.get_stat(
            StatisticCategory::Custom,
            CustomStatistic::MinecartOneCm as i32
        ),
        175,
    );
    world.level.shutdown().await;
    Ok(())
}

struct MoveCartDuringExit(Arc<AbstractMinecart>);

impl EventRwHandler<VehicleExitEvent> for MoveCartDuringExit {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut VehicleExitEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {
            let cart = self.0.as_ref();
            let entity = cart.get_entity();
            if event.vehicle_id == entity.entity_id {
                entity.set_pos(entity.pos.load().add_raw(0.5, 0.0, 0.0));
                crate::entity::ride_tick_riders(cart);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_speed_factor_uses_the_resolved_endpoint_before_correction() -> TestResult {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ServerPacket,
        java::{
            client::play::{CKeepAlive, CMoveVehicle},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(9, 63, 8, Block::SOUL_SAND.default_state.id);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    let (rider, peer) = java_rider(&server, &world, "Notch")?;
    let boat = mounted_java_boat(&world, &rider, CENTER);
    let vehicle = boat.get_entity();
    let velocity = Vector3::new(0.2, 0.1, 0.1);
    let factor = f64::from(Block::SOUL_SAND.get_speed_factor());
    assert!(factor < 1.0);
    let slowed = velocity.multiply(factor, 1.0, factor);

    vehicle.velocity.store(velocity);
    let target = CENTER.add_raw(1.0, 0.0, 0.0);
    queue_vehicle_position(&rider, target, 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(vehicle.pos.load(), target);
    assert_eq!(vehicle.velocity.load(), slowed);

    vehicle.set_pos(CENTER);
    vehicle.velocity.store(velocity);
    chunk.set_block_absolute_y(10, 64, 8, Block::STONE.default_state.id);
    queue_vehicle_position(&rider, CENTER.add_raw(2.0, 0.0, 0.0), 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(vehicle.pos.load(), CENTER);
    assert_eq!(vehicle.velocity.load(), slowed);

    vehicle.velocity.store(velocity);
    queue_vehicle_position(&rider, CENTER.add_raw(15.0, 0.0, 0.0), 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(vehicle.pos.load(), CENTER);
    assert_eq!(vehicle.velocity.load(), velocity);

    let near_boundary = Vector3::new(8.9999, 64.0, 8.3125);
    vehicle.set_pos(near_boundary);
    for x in 8..=9 {
        chunk.set_block_absolute_y(x, 64, 9, Block::STONE.default_state.id);
    }
    queue_vehicle_position(&rider, near_boundary.add_raw(0.0002, 0.0, 0.75), 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(vehicle.pos.load(), near_boundary);
    assert_eq!(vehicle.velocity.load(), velocity);

    for x in 8..=9 {
        chunk.set_block_absolute_y(x, 64, 9, Block::AIR.default_state.id);
    }
    let free_step = near_boundary.add_raw(0.0002, 0.0, 0.0);
    queue_vehicle_position(&rider, free_step, 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(vehicle.pos.load(), free_step);
    assert_eq!(vehicle.velocity.load(), slowed);
    let client = rider.client.java().ok_or("Missing Java client")?;
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let corrections =
        outbound_packets_before_marker(&mut decoder, CMoveVehicle::to_id(CURRENT_MC_VERSION))
            .await?;
    assert_eq!(corrections.len(), 3);
    for (packet, expected) in corrections.into_iter().zip([CENTER, CENTER, near_boundary]) {
        let correction = CMoveVehicle::read(&mut packet.payload.as_ref(), &CURRENT_MC_VERSION)?;
        assert_eq!(
            Vector3::new(correction.x, correction.y, correction.z),
            expected
        );
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lava_ignites_both_carts_but_only_destroys_the_unprotected_vehicle() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for (z, lava) in [(8, &Block::LAVA), (11, &Block::LAVA_CAULDRON)] {
        for x in [8, 11] {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
            chunk.set_block_absolute_y(x, 64, z, lava.default_state.id);
        }
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let make_cart = |x, y, z, invulnerable| {
        let entity = Entity::new(world.clone(), Vector3::new(x, y, z), &EntityType::MINECART);
        entity.set_invulnerable(invulnerable);
        entity.set_has_no_gravity(true);
        let cart = Arc::new(AbstractMinecart::from_entity(entity));
        world.spawn_entity(cart.clone());
        cart
    };
    for (y, z) in [(64.01, 8.5), (64.35, 11.5)] {
        let protected = make_cart(8.5, y, z, true);
        let ordinary = make_cart(11.5, y, z, false);
        assert!(!protected.get_entity().is_on_fire());
        assert!(!ordinary.get_entity().is_removed());
        for cart in [&protected, &ordinary] {
            cart.get_entity()
                .apply_vehicle_destination_block_effects(cart.as_ref());
        }
        assert!(!ordinary.get_entity().is_removed());
        assert_eq!(ordinary.vehicle.damage.load(), 40.0);
        for cart in [&protected, &ordinary] {
            cart.get_entity()
                .apply_vehicle_destination_block_effects(cart.as_ref());
        }
        assert!(
            !protected.get_entity().is_removed(),
            "protected cart at Z {z}"
        );
        assert_eq!(
            protected.get_entity().fire_ticks.load(Ordering::Relaxed),
            300
        );
        assert!(ordinary.get_entity().is_removed());
        for _ in 0..3 {
            protected.tick(protected.as_ref(), &server);
            assert!(
                !protected.get_entity().is_removed(),
                "protected cart at Z {z}"
            );
            assert_eq!(
                protected.vehicle.damage.load(),
                0.0,
                "protected cart at Z {z}"
            );
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_minecart_takes_a_final_lava_hit_even_on_its_first_tick() -> TestResult {
    struct VetoDestinationHits {
        cart: Arc<AbstractMinecart>,
        attempts: std::sync::atomic::AtomicUsize,
    }

    impl EntityBase for VetoDestinationHits {
        fn get_entity(&self) -> &Entity {
            self.cart.get_entity()
        }

        fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
            None
        }

        fn cast_any(&self) -> &dyn std::any::Any {
            self.cart.as_ref()
        }

        fn damage_with_context(
            &self,
            _caller: &dyn EntityBase,
            amount: f32,
            damage_type: DamageType,
            position: Option<Vector3<f64>>,
            source: Option<&dyn EntityBase>,
            cause: Option<&dyn EntityBase>,
        ) -> bool {
            assert_eq!(damage_type, DamageType::LAVA);
            assert_eq!(amount, 4.0);
            self.attempts.fetch_add(1, Ordering::Relaxed) == 2
                && self.cart.damage_with_context(
                    self.cart.as_ref(),
                    amount,
                    damage_type,
                    position,
                    source,
                    cause,
                )
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 64, 8, Block::LAVA.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let entity = Entity::new(
        world.clone(),
        CENTER.add_raw(0.0, 0.01, 0.0),
        &EntityType::MINECART,
    );
    entity.set_has_no_gravity(true);
    let cart = Arc::new(AbstractMinecart::from_entity(entity));
    world.spawn_entity(cart.clone());
    let caller = VetoDestinationHits {
        cart: cart.clone(),
        attempts: std::sync::atomic::AtomicUsize::new(0),
    };
    let mut fresh = pumpkin_nbt::compound::NbtCompound::new();
    cart.write_custom_nbt(&mut fresh);
    assert_eq!(fresh.get_bool("HasTicked"), Some(true));
    assert_eq!(cart.vehicle.damage.load(), 0.0);
    cart.tick(&caller, &server);
    assert_eq!(caller.attempts.load(Ordering::Relaxed), 3);
    assert_eq!(cart.vehicle.damage.load(), 40.0);
    cart.tick(&caller, &server);
    assert_eq!(caller.attempts.load(Ordering::Relaxed), 6);
    assert_eq!(cart.vehicle.damage.load(), 39.0);
    assert!(!cart.get_entity().is_removed());
    let mut saved = pumpkin_nbt::compound::NbtCompound::new();
    cart.write_custom_nbt(&mut saved);
    assert_eq!(saved.get_bool("HasTicked"), Some(false));
    cart.read_custom_nbt(&fresh);
    assert!(cart.get_entity().first_tick.load(Ordering::Relaxed));
    cart.read_custom_nbt(&pumpkin_nbt::compound::NbtCompound::new());
    assert!(!cart.get_entity().first_tick.load(Ordering::Relaxed));
    world.level.shutdown().await;
    Ok(())
}

pub(super) fn minecart_in_powder_snow(world: &Arc<World>) -> Arc<AbstractMinecart> {
    let chunk = ChunkData::empty_sync(0, 0);
    for x in [7, 8] {
        chunk.set_block_absolute_y(x, 63, 8, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(x, 64, 8, Block::POWDER_SNOW.default_state.id);
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let entity = Entity::new(
        world.clone(),
        Vector3::new(8.0, 64.01, 8.5),
        &EntityType::MINECART,
    );
    entity.set_frozen_ticks(5);
    let cart = Arc::new(AbstractMinecart::from_entity(entity));
    world.spawn_entity(cart.clone());
    cart
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn powder_snow_advances_freezing_once_per_vehicle_effect_pass() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&folder).await?;
    let cart = minecart_in_powder_snow(&world);

    for expected in [6, 7] {
        cart.get_entity()
            .apply_vehicle_destination_block_effects(cart.as_ref());
        assert_eq!(cart.get_entity().get_frozen_ticks(), expected);
    }
    let mut saved = pumpkin_nbt::compound::NbtCompound::new();
    saved.put_int("TicksFrozen", Entity::MAX_FROZEN_TICKS + 60);
    cart.get_entity().read_nbt_non_mut(&saved);
    assert_eq!(
        cart.get_entity().get_frozen_ticks(),
        Entity::MAX_FROZEN_TICKS + 60
    );
    cart.get_entity()
        .apply_vehicle_destination_block_effects(cart.as_ref());
    assert_eq!(
        cart.get_entity().get_frozen_ticks(),
        Entity::MAX_FROZEN_TICKS
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_cauldron_uses_fire_ignited_in_the_same_contact_step() -> TestResult {
    use pumpkin_data::block_properties::WaterCauldronLikeProperties;
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    let mut full = WaterCauldronLikeProperties::default(&Block::WATER_CAULDRON);
    full.level = 3;
    for (z, cauldron) in [
        (4, &Block::WATER_CAULDRON),
        (9, &Block::POWDER_SNOW_CAULDRON),
    ] {
        for x in [8, 9, 12] {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
        }
        chunk.set_block_absolute_y(8, 64, z, full.to_state_id(cauldron));
        chunk.set_block_absolute_y(9, 64, z, Block::FIRE.default_state.id);
        chunk.set_block_absolute_y(12, 64, z, full.to_state_id(cauldron));
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    for (z, cauldron) in [
        (4, &Block::WATER_CAULDRON),
        (9, &Block::POWDER_SNOW_CAULDRON),
    ] {
        world.level_info.rcu(|current| {
            let mut updated = (**current).clone();
            updated.game_rules.mob_griefing = cauldron == &Block::WATER_CAULDRON;
            updated
        });
        for (cart_x, cauldron_x, expected_level) in [(9.0, 8, 2), (12.5, 12, 3)] {
            let entity = Entity::new(
                world.clone(),
                Vector3::new(cart_x, 64.35, f64::from(z) + 0.5),
                &EntityType::MINECART,
            );
            entity.set_invulnerable(true);
            entity.fire_ticks.store(0, Ordering::Relaxed);
            let cart = Arc::new(AbstractMinecart::from_entity(entity));
            world.spawn_entity(cart.clone());
            let pos = BlockPos::new(cauldron_x, 64, z);
            assert_eq!(world.get_block_state_id(&pos), full.to_state_id(cauldron));
            assert_eq!(cart.get_entity().fire_ticks.load(Ordering::Relaxed), 0);
            cart.get_entity()
                .apply_vehicle_destination_block_effects(cart.as_ref());
            assert_eq!(cart.get_entity().fire_ticks.load(Ordering::Relaxed), 0);
            let expected_block = if expected_level == 2 {
                &Block::WATER_CAULDRON
            } else {
                cauldron
            };
            let mut expected = WaterCauldronLikeProperties::default(expected_block);
            expected.level = expected_level;
            assert_eq!(
                world.get_block_state_id(&pos),
                expected.to_state_id(expected_block)
            );
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fire_clears_freezing_after_powder_snow_in_the_same_vehicle_contact_step() -> TestResult {
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in [8, 9] {
        chunk.set_block_absolute_y(x, 63, 4, Block::STONE.default_state.id);
    }
    chunk.set_block_absolute_y(8, 64, 4, Block::POWDER_SNOW.default_state.id);
    chunk.set_block_absolute_y(9, 64, 4, Block::FIRE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let snow = BlockPos::new(8, 64, 4);
    assert_eq!(world.get_block(&snow), &Block::POWDER_SNOW);
    let entity = Entity::new(
        world.clone(),
        Vector3::new(9.0, 64.01, 4.5),
        &EntityType::MINECART,
    );
    entity.set_invulnerable(true);
    entity.set_frozen_ticks(5);
    let cart = Arc::new(AbstractMinecart::from_entity(entity));
    world.spawn_entity(cart.clone());
    cart.get_entity()
        .apply_vehicle_destination_block_effects(cart.as_ref());
    assert_eq!(cart.get_entity().get_frozen_ticks(), 0);
    // The same contact step ignites the cart before powder snow melts and extinguishes it.
    assert_eq!(cart.get_entity().fire_ticks.load(Ordering::Relaxed), 0);
    assert_eq!(world.get_block(&snow), &Block::AIR);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_movement_respects_the_world_border() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let start = Vector3::new(7.05, 64.01, 4.5);
    let boat = mounted_java_boat(&world, &rider, start);
    world
        .worldborder
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .set_diameter(&world, 32.0, None);
    let target = start.add_raw(5.5, 0.0, 0.0);
    queue_vehicle_position(&rider, target, 60.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(boat.get_entity().pos.load(), target);

    boat.get_entity().set_pos(start);
    world
        .worldborder
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .set_diameter(&world, 16.0, Some(2));
    // Halfway through the shrink the wall is still at x=12. The same
    // movement crosses the final wall at x=8 on the following tick.
    world.tick(&server).await?;
    let crossing = start.add_raw(2.45, 0.0, 0.0);
    queue_vehicle_position(&rider, crossing, 60.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(boat.get_entity().pos.load(), crossing);

    world.tick(&server).await?;
    boat.get_entity().set_pos(start);
    queue_vehicle_position(&rider, crossing, 60.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(boat.get_entity().pos.load(), start);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_moved_wrongly_detects_a_fence_rooted_below_the_starting_hull() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(4, 63, 10, Block::OAK_FENCE.default_state.id);
    for z in [7, 10] {
        for y in [64, 65] {
            chunk.set_block_absolute_y(6, y, z, Block::STONE.default_state.id);
        }
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    for (z, name, expected) in [(7.5, "Notch", 4.55), (10.5, "jeb_", 8.5)] {
        let (rider, _peer) = java_rider(&server, &world, name)?;
        let start = Vector3::new(4.5, 64.1, z);
        let boat = mounted_java_boat(&world, &rider, start);
        let first_target = start.add_raw(0.05, 0.0, 0.0);
        queue_vehicle_position(&rider, first_target, 35.0)?;
        world
            .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
            .await?;
        assert_eq!(boat.get_entity().pos.load(), first_target);

        queue_vehicle_position(&rider, Vector3::new(8.5, start.y, z), 75.0)?;
        world
            .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
            .await?;
        assert_eq!(
            boat.get_entity().pos.load(),
            Vector3::new(expected, start.y, z)
        );
    }
    world.level.shutdown().await;
    Ok(())
}

struct ReplaceVehicleFromCorrection {
    rider: Arc<crate::entity::player::Player>,
    previous: Arc<BoatEntity>,
    replacement: Arc<BoatEntity>,
    ran: AtomicBool,
}

impl EventRwHandler<crate::plugin::server::packet::PacketSentEvent>
    for ReplaceVehicleFromCorrection
{
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::server::packet::PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_data::packet::CURRENT_MC_VERSION;
        use pumpkin_protocol::{
            java::client::play::{CKeepAlive, CMoveVehicle},
            packet::MultiVersionJavaPacket,
        };

        Box::pin(async move {
            let rider_id = self.rider.get_entity().entity_id;
            if event.player.get_entity().entity_id == rider_id
                && event.packet_id == CMoveVehicle::to_id(CURRENT_MC_VERSION)
                && !self.ran.swap(true, Ordering::Relaxed)
            {
                self.previous.get_entity().remove_passenger_sync(rider_id);
                assert!(
                    self.replacement
                        .get_entity()
                        .add_passenger_forced(self.replacement.clone(), self.rider.clone())
                );
                event.cancelled = true;
                event
                    .extra_packets
                    .push((event.packet_id, event.payload.clone()));
                event.extra_packets.push((
                    CKeepAlive::to_id(CURRENT_MC_VERSION),
                    bytes::Bytes::copy_from_slice(&75i64.to_be_bytes()),
                ));
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_correction_cannot_reach_the_replacement_mount() -> TestResult {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        java::{
            client::play::{CKeepAlive, CMoveVehicle, CSetPassengers},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
        ser::NetworkReadExt,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, peer) = java_rider(&server, &world, "Notch")?;
    let client = rider.client.java().ok_or("Missing Java client")?;
    watch_vehicle_chunk(&rider)?;
    client.player.store(Arc::new(Some(rider.clone())));
    let previous = mounted_java_boat(&world, &rider, CENTER);
    let replacement_pos = CENTER.add_raw(4.0, 0.0, 0.0);
    let replacement = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        replacement_pos,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(replacement.clone());
    let listener = Arc::new(ReplaceVehicleFromCorrection {
        rider: rider.clone(),
        previous,
        replacement: replacement.clone(),
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<crate::plugin::server::packet::PacketSentEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );
    rider.set_movement_locked(true);
    queue_vehicle_position(&rider, CENTER.add_raw(0.5, 0.0, 0.0), 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    java_writer_fence(client).await?;
    assert!(listener.ran.load(Ordering::Relaxed));
    assert_mounted(replacement.get_entity(), rider.get_entity());
    assert_eq!(replacement.get_entity().pos.load(), replacement_pos);
    assert!(client.try_send_packet(&CKeepAlive::new(74)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let mut attached = false;
    let mut unrelated_extra = false;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let packet = decoder.get_raw_packet().await?;
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                match packet.payload.as_ref().get_i64_be()? {
                    74 => break,
                    75 => unrelated_extra = true,
                    _ => {}
                }
            }
            assert_ne!(packet.id, CMoveVehicle::to_id(CURRENT_MC_VERSION));
            if packet.id == CSetPassengers::to_id(CURRENT_MC_VERSION) {
                let mut payload = packet.payload.as_ref();
                if payload.get_var_int()?.0 == replacement.get_entity().entity_id {
                    assert_eq!(payload.get_var_int()?.0, 1);
                    assert_eq!(payload.get_var_int()?.0, rider.get_entity().entity_id);
                    attached = true;
                }
            }
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await??;
    assert!(attached, "the replacement attachment reached the client");
    assert!(
        unrelated_extra,
        "the observer's unrelated extra reached the client"
    );
    client.close();
    client.player.store(Arc::new(None));
    world.level.shutdown().await;
    Ok(())
}

pub type BedrockQueue = tokio::sync::mpsc::UnboundedReceiver<crate::net::bedrock::OutgoingPacket>;

pub async fn bedrock_rider(
    server: &Arc<Server>,
    world: &Arc<World>,
    name: &str,
) -> Result<(Arc<crate::entity::player::Player>, BedrockQueue), Box<dyn std::error::Error>> {
    use crate::entity::player::Player;
    use crate::net::{ClientPlatform, GameProfile, PlayerConfig, bedrock::BedrockClient};
    use arc_swap::ArcSwap;
    use pumpkin_util::GameMode;

    let (client, packets) = BedrockClient::test_outgoing_queue(server).await?;
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::Bedrock(client.clone())),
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
    player
        .watched_section
        .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
            Vector2::new(0, 0),
            std::num::NonZeroU8::new(4).ok_or("Zero view distance")?,
        ));
    client.set_player(player.clone());
    player.set_client_loaded(true);
    world.add_player(&player)?;
    Ok((player, packets))
}

pub(super) fn bedrock_links(
    packets: &mut BedrockQueue,
    vehicle_id: i32,
) -> TestResult<Vec<(i64, u8)>> {
    Ok(bedrock_link_sequence(packets)?
        .into_iter()
        .filter_map(|(carrier, rider, role)| {
            (carrier == i64::from(vehicle_id)).then_some((rider, role))
        })
        .collect())
}

pub(super) fn read_bedrock_link(mut data: &[u8]) -> TestResult<(i64, i64, u8)> {
    use pumpkin_protocol::{codec::var_long::VarLong, serial::PacketRead};

    Ok((
        VarLong::read(&mut data)?.0,
        VarLong::read(&mut data)?.0,
        u8::read(&mut data)?,
    ))
}

fn bedrock_link_sequence(packets: &mut BedrockQueue) -> TestResult<Vec<(i64, i64, u8)>> {
    use pumpkin_protocol::{bedrock::client::CSetActorLink, packet::Packet};

    let mut links = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CSetActorLink::PACKET_ID
        {
            links.push(read_bedrock_link(&payload)?);
        }
    }
    Ok(links)
}

fn spawn_switch_boat(world: &Arc<World>, x: f64) -> Arc<BoatEntity> {
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(x, 0.0, 0.0),
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    boat
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_switch_unlinks_the_old_boat_before_boarding_and_starts_cooldown()
-> TestResult {
    use pumpkin_data::item_stack::ItemStack;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    mark_origin_chunk_sent(&player);
    let first = spawn_switch_boat(&world, 0.0);
    let second = spawn_switch_boat(&world, 2.0);
    let mut hand = ItemStack::EMPTY.clone();
    assert!(first.interact(&player, &mut hand));
    let rider_id = i64::from(player.entity_id());
    let first_id = i64::from(first.get_entity().entity_id);
    let second_id = i64::from(second.get_entity().entity_id);
    assert!(second.interact(&player, &mut hand));
    assert_eq!(
        bedrock_link_sequence(&mut packets)?,
        [
            (first_id, rider_id, 1),
            (first_id, rider_id, 0),
            (second_id, rider_id, 1),
        ]
    );
    assert!(!first.get_entity().has_passengers());
    assert_mounted(second.get_entity(), player.get_entity());
    assert!(!first.interact(&player, &mut hand));
    assert_mounted(second.get_entity(), player.get_entity());
    second.get_entity().remove_passenger(player.entity_id());
    player.get_entity().set_pos(CENTER);
    assert!(!first.interact(&player, &mut hand));
    assert_eq!(
        bedrock_link_sequence(&mut packets)?,
        [(second_id, rider_id, 0)]
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transferred_players_keep_boat_controls_in_either_arrival_order() -> TestResult {
    use super::boat_vehicle_tests::read_vehicle_passenger_updates;
    use pumpkin_protocol::java::client::play::CKeepAlive;

    for (driver_last, mixed) in [(false, false), (true, false), (false, true), (true, true)] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        world
            .level
            .insert_loaded_chunk(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let (viewer, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
        mark_origin_chunk_sent(&viewer);
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        let id = boat.get_entity().entity_id;
        let (driver, _driver_peer) = java_rider(&server, &world, "Notch")?;
        let (back, _back_peer) = java_rider(&server, &world, "deadmau5")?;
        let pig = mixed.then(|| mount_pig(&world, &boat));
        let mut order = vec![driver.gameprofile.id, back.gameprofile.id];
        let mut expected = vec![driver.entity_id(), back.entity_id()];
        if let Some(pig) = &pig {
            order.push(pig.get_entity().entity_uuid);
            expected.push(pig.get_entity().entity_id);
        }
        let order: Arc<[_]> = order.into();
        let arrivals = if driver_last {
            [&back, &driver]
        } else {
            [&driver, &back]
        };
        world.maintain_regions().await?;
        for rider in arrivals {
            rider.get_entity().set_pos(CENTER);
            world
                .entity_tracker
                .add_entity(&(rider.clone() as Arc<dyn EntityBase>), &world);
            world.queue_pending_mount(
                crate::entity::TransferredSeat::capture(boat.get_entity(), order.clone()),
                rider,
                rider.position_teleport_generation(),
                rider.get_entity().passenger_revision(),
                super::TeleportCause::Command,
            );
            world.drain_command_transfers().await?;
            assert!(rider.get_entity().has_vehicle());
        }
        let front_id = driver.entity_id();
        let back_id = back.entity_id();
        assert_eq!(
            boat.get_controlling_passenger()
                .map(|r| r.get_entity().entity_id),
            Some(front_id)
        );
        let roles = bedrock_links(&mut packets, id)?;
        let front = (i64::from(front_id), 1);
        let rear = (i64::from(back_id), 2);
        let mut expected_roles = Vec::new();
        if let Some(pig) = &pig {
            expected_roles.push((i64::from(pig.get_entity().entity_id), 1));
        }
        expected_roles.push(if driver_last {
            (i64::from(back_id), 1)
        } else {
            front
        });
        if let Some(pig) = &pig {
            expected_roles.push((i64::from(pig.get_entity().entity_id), 2));
        }
        if driver_last {
            expected_roles.push(front);
        }
        expected_roles.push(rear);
        assert_eq!(roles, expected_roles);
        assert_eq!(rider_order(boat.get_entity()), order.as_ref());

        let (observer, mut peer) = java_rider(&server, &world, "Observer")?;
        for tracked in expected.iter().copied().chain([id]) {
            world
                .entity_tracker
                .get_tracked_entity(tracked)
                .ok_or("missing transferred ride")?
                .add_pairing(&observer);
        }
        let client = observer.client.java().ok_or("missing Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let (lists, _) = read_vehicle_passenger_updates(&mut peer, id).await?;
        assert_eq!(lists.last(), Some(&expected));
        let client = viewer.client.bedrock().ok_or("missing Bedrock client")?;
        client.clear_player();
        client.close().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transferred_players_respect_a_new_boat_occupant_in_either_arrival_order() -> TestResult {
    use super::boat_vehicle_tests::read_vehicle_passenger_updates;
    use pumpkin_protocol::java::client::play::CKeepAlive;

    for driver_last in [false, true] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        world
            .level
            .insert_loaded_chunk(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let (viewer, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
        mark_origin_chunk_sent(&viewer);
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        let hull = boat.get_entity();
        let (driver, _driver_peer) = java_rider(&server, &world, "Notch")?;
        let (back, _back_peer) = java_rider(&server, &world, "deadmau5")?;
        let order: Arc<[_]> = [driver.gameprofile.id, back.gameprofile.id].into();
        let [first, late] = if driver_last {
            [&back, &driver]
        } else {
            [&driver, &back]
        };
        for rider in [first, late] {
            rider.get_entity().set_pos(CENTER);
            world
                .entity_tracker
                .add_entity(&(rider.clone() as Arc<dyn EntityBase>), &world);
            world.queue_pending_mount(
                crate::entity::TransferredSeat::capture(hull, order.clone()),
                rider,
                rider.position_teleport_generation(),
                rider.get_entity().passenger_revision(),
                super::TeleportCause::Command,
            );
        }
        // The pig did not cross with the two players. It boards before their
        // pending mounts run, leaving only one of the original seats free.
        let pig = mount_pig(&world, &boat);
        let newcomer = pig.get_entity();
        world.maintain_regions().await?;
        world.drain_command_transfers().await?;
        assert_mounted(hull, first.get_entity());
        assert_mounted(hull, newcomer);
        assert!(!late.get_entity().has_vehicle());
        assert_eq!(
            rider_order(hull),
            [first.gameprofile.id, newcomer.entity_uuid]
        );
        let pig_id = i64::from(newcomer.entity_id);
        assert_eq!(
            bedrock_links(&mut packets, hull.entity_id)?,
            [(pig_id, 1), (i64::from(first.entity_id()), 1), (pig_id, 2),]
        );

        let (observer, mut peer) = java_rider(&server, &world, "Observer")?;
        for tracked in [
            first.entity_id(),
            late.entity_id(),
            newcomer.entity_id,
            hull.entity_id,
        ] {
            world
                .entity_tracker
                .get_tracked_entity(tracked)
                .ok_or("missing entity")?
                .add_pairing(&observer);
        }
        let client = observer.client.java().ok_or("missing Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let (lists, _) = read_vehicle_passenger_updates(&mut peer, hull.entity_id).await?;
        assert_eq!(
            lists.last(),
            Some(&vec![first.entity_id(), newcomer.entity_id])
        );
        let client = viewer.client.bedrock().ok_or("missing Bedrock client")?;
        client.clear_player();
        client.close().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_updates_the_remaining_riders_role_for_existing_watchers() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (watcher, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    mark_origin_chunk_sent(&watcher);
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let front = mount_pig(&world, &boat);
    let back = mount_pig(&world, &boat);
    let vehicle = boat.get_entity();
    let front_id = front.get_entity().entity_id;
    let back_id = i64::from(back.get_entity().entity_id);
    assert_eq!(
        bedrock_links(&mut packets, vehicle.entity_id)?,
        [(i64::from(front_id), 1), (back_id, 2)]
    );

    vehicle.remove_passenger(front_id);
    assert_eq!(
        bedrock_links(&mut packets, vehicle.entity_id)?,
        [(i64::from(front_id), 0), (back_id, 1)]
    );
    let (fresh, mut fresh_packets) = bedrock_rider(&server, &world, "jeb_").await?;
    let tracked = world
        .entity_tracker
        .get_tracked_entity(vehicle.entity_id)
        .ok_or("Boat is not tracked")?;
    tracked.add_pairing(&fresh);
    assert!(bedrock_links(&mut fresh_packets, vehicle.entity_id)?.is_empty());
    let tracked_rider = world
        .entity_tracker
        .get_tracked_entity(back.get_entity().entity_id)
        .ok_or("Remaining rider is not tracked")?;
    tracked_rider.add_pairing(&fresh);
    assert_eq!(
        bedrock_links(&mut fresh_packets, vehicle.entity_id)?,
        [(back_id, 1)]
    );
    for player in [&watcher, &fresh] {
        let client = player.client.bedrock().ok_or("Missing Bedrock client")?;
        client.clear_player();
        client.close().await;
    }
    world.level.shutdown().await;
    Ok(())
}

fn bedrock_boat_seat_offsets(
    packets: &mut BedrockQueue,
    rider_id: i32,
) -> Result<Vec<Vector3<f32>>, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        bedrock::client::set_actor_data::{CSetActorData, entity_data_key},
        codec::{var_uint::VarUInt, var_ulong::VarULong},
        packet::Packet,
        serial::PacketRead,
    };

    let mut offsets = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        if i32::from(id) != CSetActorData::PACKET_ID
            || !CSetActorData::updates_key(
                &payload,
                VarULong(rider_id as u64),
                pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                entity_data_key::SEAT_OFFSET,
            )?
        {
            continue;
        }

        let mut data = payload.as_ref();
        VarULong::read(&mut data)?;
        assert_eq!(VarUInt::read(&mut data)?.0, 5);
        let mut offset = None;
        let mut lock = None;
        let mut limit = None;
        let mut rotation = None;
        let mut degrees = None;
        for _ in 0..5 {
            let key = VarUInt::read(&mut data)?.0;
            let kind = VarUInt::read(&mut data)?.0;
            assert_eq!(u32::from(u8::read(&mut data)?), kind);
            match (key, kind) {
                (entity_data_key::SEAT_OFFSET, 8) => {
                    offset = Some(Vector3::<f32>::read(&mut data)?);
                }
                (entity_data_key::SEAT_LOCK_PASSENGER_ROTATION, 0) => {
                    lock = Some(u8::read(&mut data)?);
                }
                (entity_data_key::SEAT_LOCK_PASSENGER_ROTATION_DEGREES, 3) => {
                    limit = Some(f32::read(&mut data)?);
                }
                (entity_data_key::SEAT_ROTATION_OFFSET, 0) => {
                    rotation = Some(u8::read(&mut data)?);
                }
                (entity_data_key::SEAT_ROTATION_OFFSET_DEGREES, 3) => {
                    degrees = Some(f32::read(&mut data)?);
                }
                _ => return Err(format!("Unexpected seat metadata key {key}, kind {kind}").into()),
            }
        }
        let offset = offset.ok_or("Missing seat offset")?;
        let riding = offset != Vector3::default();
        assert_eq!(lock, Some(u8::from(riding)));
        assert_eq!(limit, Some(if riding { 90.0 } else { 0.0 }));
        assert_eq!(rotation, Some(u8::from(riding)));
        assert_eq!(degrees, Some(if riding { -90.0 } else { 0.0 }));
        offsets.push(offset);
    }
    Ok(offsets)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_player_seat_tracks_changes_and_late_pairing() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (front, mut front_packets) = bedrock_rider(&server, &world, "Notch").await?;
    let (back, mut back_packets) = bedrock_rider(&server, &world, "jeb_").await?;
    // Existing riders have already received the hull and each other.
    // The third player below deliberately pairs after both mounts.
    mark_origin_chunk_sent(&front);
    mark_origin_chunk_sent(&back);
    for player in [&front, &back] {
        let tracked_rider: Arc<dyn EntityBase> = player.clone();
        world.entity_tracker.add_entity(&tracked_rider, &world);
    }
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let carrier = boat.get_entity();
    let front_id = front.entity_id();
    let back_id = back.entity_id();

    assert!(carrier.add_passenger(boat.clone(), front.clone()));
    let y = (front.bedrock_y_offset() - boat.bedrock_y_offset() - 0.4125) as f32;
    let centered = Vector3::new(0.0, y, 0.0);
    let forward = Vector3::new(0.2, y, 0.0);
    let rear = Vector3::new(-0.6, y, 0.0);
    assert_eq!(
        bedrock_boat_seat_offsets(&mut front_packets, front_id)?,
        [centered]
    );

    assert!(carrier.add_passenger(boat.clone(), back.clone()));
    assert_eq!(
        bedrock_boat_seat_offsets(&mut front_packets, front_id)?,
        [forward]
    );
    assert_eq!(
        bedrock_boat_seat_offsets(&mut back_packets, back_id)?,
        [rear]
    );

    let (observer, mut observer_packets) = bedrock_rider(&server, &world, "Steve").await?;
    for id in [carrier.entity_id, back_id] {
        let tracked = world
            .entity_tracker
            .get_tracked_entity(id)
            .ok_or("Missing tracked seat endpoint")?;
        tracked.add_pairing(&observer);
    }
    assert_eq!(
        bedrock_boat_seat_offsets(&mut observer_packets, back_id)?,
        [rear]
    );

    carrier.remove_passenger(front_id);
    assert_eq!(
        bedrock_boat_seat_offsets(&mut front_packets, front_id)?,
        [Vector3::default()]
    );
    assert_eq!(
        bedrock_boat_seat_offsets(&mut back_packets, back_id)?,
        [centered]
    );

    carrier.remove_passenger_sync(back_id);
    assert!(!back.get_entity().has_vehicle());
    assert_eq!(
        bedrock_boat_seat_offsets(&mut back_packets, back_id)?,
        [Vector3::default()]
    );

    for player in [&front, &back, &observer] {
        let client = player.client.bedrock().ok_or("Missing Bedrock client")?;
        client.clear_player();
        client.close().await;
    }
    world.level.shutdown().await;
    Ok(())
}

fn bedrock_riding_flag(packet_id: i32, payload: &[u8], rider_id: u64) -> Option<bool> {
    use pumpkin_protocol::{
        bedrock::client::set_actor_data::{CSetActorData, entity_data_key},
        codec::var_ulong::VarULong,
        packet::Packet,
    };

    if packet_id != CSetActorData::PACKET_ID {
        return None;
    }
    let flags = CSetActorData::long_field(
        payload,
        VarULong(rider_id),
        pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
        entity_data_key::FLAGS,
    )
    .ok()??;
    Some(flags & (1i64 << entity_data_flag::RIDING) != 0)
}

#[derive(Clone, Copy)]
enum BedrockAttachmentUpdate {
    Flags,
    Teleport(Vector3<f64>),
    Link,
    SwitchBoat { replay: bool },
    Promote { driver: i32 },
    SpawnBoat,
    Dismount,
    Unwind,
    UnwindAfterMount,
}

struct RemountFromBedrockAttachment {
    source_id: i32,
    destination: Arc<BoatEntity>,
    rider: Arc<crate::entity::player::Player>,
    update: BedrockAttachmentUpdate,
    unrelated: (i32, bytes::Bytes),
    ran: AtomicBool,
}

impl EventRwHandler<crate::plugin::server::packet::PacketSentEvent>
    for RemountFromBedrockAttachment
{
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::server::packet::PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{bedrock::client::CSetActorLink, packet::Packet};

        Box::pin(async move {
            let rider_id = self.rider.entity_id();
            let payload = event.payload.as_ref();
            let is_detach = match self.update {
                BedrockAttachmentUpdate::Flags | BedrockAttachmentUpdate::Teleport(_) => {
                    bedrock_riding_flag(event.packet_id, payload, rider_id as u64) == Some(false)
                }
                _ => {
                    event.packet_id == CSetActorLink::PACKET_ID
                        && read_bedrock_link(payload).is_ok_and(|link| {
                            link == (i64::from(self.source_id), i64::from(rider_id), 0)
                        })
                }
            };
            if is_detach && !self.ran.swap(true, Ordering::Relaxed) {
                if let BedrockAttachmentUpdate::Teleport(target) = self.update {
                    assert!(!self.rider.get_entity().has_vehicle());
                    self.rider.request_teleport(target, 0.0, 0.0);
                    event.extra_packets.push(self.unrelated.clone());
                    return;
                }
                if matches!(self.update, BedrockAttachmentUpdate::Unwind) {
                    std::panic::resume_unwind(Box::new("unwind during unlink"));
                }
                assert!(
                    self.destination
                        .get_entity()
                        .add_passenger_forced(self.destination.clone(), self.rider.clone())
                );
                match self.update {
                    BedrockAttachmentUpdate::UnwindAfterMount => {
                        std::panic::resume_unwind(Box::new("unwind during unlink"));
                    }
                    BedrockAttachmentUpdate::SpawnBoat => {
                        assert!(self.rider.world().spawn_entity(self.destination.clone()));
                    }
                    BedrockAttachmentUpdate::Dismount => {
                        self.destination.get_entity().remove_passenger(rider_id);
                    }
                    BedrockAttachmentUpdate::Promote { driver } => {
                        assert_eq!(
                            self.destination
                                .get_controlling_passenger()
                                .map(|p| p.get_entity().entity_id),
                            Some(driver)
                        );
                        self.destination.get_entity().remove_passenger(driver);
                    }
                    _ => {}
                }
                if !matches!(
                    self.update,
                    BedrockAttachmentUpdate::SwitchBoat { replay: false }
                ) {
                    event.cancelled = true;
                    event
                        .extra_packets
                        .push((event.packet_id, event.payload.clone()));
                }
                event.extra_packets.push(self.unrelated.clone());
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_remount_wins_over_older_riding_metadata() -> TestResult {
    check_bedrock_remount(BedrockAttachmentUpdate::Flags).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_remount_wins_over_replayed_unlink() -> TestResult {
    check_bedrock_remount(BedrockAttachmentUpdate::Link).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_remount_unlinks_before_the_second_boat_even_when_replayed() -> TestResult {
    for replay in [false, true] {
        check_bedrock_remount(BedrockAttachmentUpdate::SwitchBoat { replay }).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_remount_pairs_a_new_boat_after_unlink() -> TestResult {
    check_bedrock_remount(BedrockAttachmentUpdate::SpawnBoat).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_remount_exits_second_boat_before_teleport() -> TestResult {
    check_bedrock_remount(BedrockAttachmentUpdate::Dismount).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_remount_recovers_after_unlink_listener_unwinds() -> TestResult {
    check_bedrock_remount(BedrockAttachmentUpdate::Unwind).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_remount_defers_teleport_requested_during_detach_flags() -> TestResult {
    check_bedrock_remount(BedrockAttachmentUpdate::Teleport(
        CENTER.add_raw(4.0, 1.0, 2.0),
    ))
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_remount_recovers_nested_link_on_tick_after_unwind() -> TestResult {
    check_bedrock_remount(BedrockAttachmentUpdate::UnwindAfterMount).await
}

fn register_bedrock_remount(
    server: &Server,
    rider: &Arc<crate::entity::player::Player>,
    source_id: i32,
    destination: &Arc<BoatEntity>,
    update: BedrockAttachmentUpdate,
) -> TestResult<(Arc<RemountFromBedrockAttachment>, bytes::Bytes)> {
    use pumpkin_protocol::{
        bedrock::client::set_actor_data::{
            CSetActorData, MetadataValue, PropertySyncData, SyncedActorDataList, entity_data_key,
        },
        codec::var_ulong::VarULong,
    };

    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    let mut metadata = SyncedActorDataList::new();
    metadata.set(entity_data_key::NAME, MetadataValue::String("Rider".into()));
    let extra = client.serialize_packet(&CSetActorData {
        target_runtime_id: VarULong(rider.entity_id() as u64),
        actor_data: metadata,
        synced_properties: PropertySyncData::default(),
        tick: VarULong(0),
    })?;
    let (extra_id, extra_payload) =
        crate::net::bedrock::split_raw_packet(&extra).ok_or("Missing extra packet ID")?;
    let listener = Arc::new(RemountFromBedrockAttachment {
        source_id,
        destination: destination.clone(),
        rider: rider.clone(),
        update,
        unrelated: (i32::from(extra_id), extra_payload),
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<crate::plugin::server::packet::PacketSentEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );

    Ok((listener, extra))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_remount_during_flags_orders_links_for_rider_and_observer() -> TestResult {
    check_observed_bedrock_remount(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_remount_defers_promotion_until_the_old_unlink() -> TestResult {
    check_observed_bedrock_remount(true).await
}

async fn check_observed_bedrock_remount(promote: bool) -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, mut own) = bedrock_rider(&server, &world, "Rider").await?;
    let (observer, mut watched) = bedrock_rider(&server, &world, "Observer").await?;
    for player in [&rider, &observer] {
        mark_origin_chunk_sent(player);
    }
    for player in [&rider, &observer] {
        world
            .entity_tracker
            .add_entity(&(player.clone() as Arc<dyn EntityBase>), &world);
    }
    let source = spawn_switch_boat(&world, 0.0);
    let destination = spawn_switch_boat(&world, 2.0);
    let source_id = source.get_entity().entity_id;
    let boat_id = i64::from(destination.get_entity().entity_id);
    let rider_id = i64::from(rider.entity_id());
    let driver_id = i64::from(observer.entity_id());
    assert!(
        source
            .get_entity()
            .add_passenger(source.clone(), rider.clone())
    );
    let mut initial = vec![(i64::from(source_id), rider_id, 1)];
    let update = if promote {
        assert!(
            destination
                .get_entity()
                .add_passenger(destination.clone(), observer.clone())
        );
        initial.push((boat_id, driver_id, 1));
        BedrockAttachmentUpdate::Promote {
            driver: observer.entity_id(),
        }
    } else {
        BedrockAttachmentUpdate::Flags
    };
    for packets in [&mut own, &mut watched] {
        assert_eq!(bedrock_link_sequence(packets)?, initial);
    }
    let (listener, _) = register_bedrock_remount(&server, &rider, source_id, &destination, update)?;
    source.get_entity().remove_passenger(rider.entity_id());
    assert!(listener.ran.load(Ordering::Relaxed));
    assert!(!source.get_entity().has_passengers());
    assert_mounted(destination.get_entity(), rider.get_entity());
    assert_eq!(
        destination
            .get_controlling_passenger()
            .map(|p| p.get_entity().entity_id),
        Some(rider.entity_id())
    );
    for packets in [&mut own, &mut watched] {
        let mut links = bedrock_link_sequence(packets)?;
        if promote {
            // The outgoing driver has an independent unlink. The promoted
            // rider must never receive the obsolete second-seat role.
            assert_eq!(links.len(), 3);
            assert!(links.contains(&(boat_id, driver_id, 0)));
            links.retain(|(_, id, _)| *id == rider_id);
        }
        assert_eq!(
            links,
            [(i64::from(source_id), rider_id, 0), (boat_id, rider_id, 1)]
        );
    }

    destination.get_entity().remove_passenger(rider.entity_id());
    assert!(!rider.get_entity().has_vehicle());
    for packets in [&mut own, &mut watched] {
        assert_eq!(bedrock_link_sequence(packets)?, [(boat_id, rider_id, 0)]);
    }
    for player in [&rider, &observer] {
        let client = player.client.bedrock().ok_or("Missing Bedrock client")?;
        client.clear_player();
        client.close().await;
    }
    world.level.shutdown().await;
    Ok(())
}

async fn check_bedrock_remount(update: BedrockAttachmentUpdate) -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    mark_origin_chunk_sent(&rider);
    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    let boat = spawn_switch_boat(&world, 0.0);
    let destination = match update {
        BedrockAttachmentUpdate::Flags
        | BedrockAttachmentUpdate::Link
        | BedrockAttachmentUpdate::Teleport(_) => boat.clone(),
        BedrockAttachmentUpdate::SpawnBoat => Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER.add_raw(2.0, 0.0, 0.0),
            &EntityType::OAK_BOAT,
        ))),
        _ => spawn_switch_boat(&world, 2.0),
    };
    let source_id = boat.get_entity().entity_id;
    let rider_id = i64::from(rider.entity_id());
    assert!(boat.get_entity().add_passenger(boat.clone(), rider.clone()));
    assert_eq!(
        bedrock_link_sequence(&mut packets)?,
        [(i64::from(source_id), rider_id, 1)]
    );
    let (listener, extra) =
        register_bedrock_remount(&server, &rider, source_id, &destination, update)?;

    let dismount = || boat.get_entity().remove_passenger(rider.entity_id());
    if matches!(
        update,
        BedrockAttachmentUpdate::Unwind | BedrockAttachmentUpdate::UnwindAfterMount
    ) {
        let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(dismount)) else {
            return Err("unlink listener did not unwind".into());
        };
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"unwind during unlink"));
        if matches!(update, BedrockAttachmentUpdate::UnwindAfterMount) {
            assert_mounted(destination.get_entity(), rider.get_entity());
            let revision = rider.get_entity().riding_revision();
            assert!(bedrock_link_sequence(&mut packets)?.is_empty());
            world.entity_tracker.update_all(&world);
            assert_eq!(rider.get_entity().riding_revision(), revision);
        } else {
            assert!(!rider.get_entity().has_vehicle());
            assert!(
                destination
                    .get_entity()
                    .add_passenger_forced(destination.clone(), rider.clone())
            );
        }
        assert_mounted(destination.get_entity(), rider.get_entity());
        assert_eq!(
            bedrock_link_sequence(&mut packets)?,
            [(i64::from(destination.get_entity().entity_id), rider_id, 1)]
        );
    } else {
        dismount();
        if matches!(update, BedrockAttachmentUpdate::SpawnBoat) {
            world.entity_tracker.update_all(&world);
        }
        check_bedrock_remount_packets(&listener, &mut packets, &extra)?;
    }
    assert!(listener.ran.load(Ordering::Relaxed));
    if !Arc::ptr_eq(&boat, &destination) {
        assert!(!boat.get_entity().has_passengers());
    }
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

fn check_bedrock_remount_packets(
    listener: &RemountFromBedrockAttachment,
    packets: &mut BedrockQueue,
    extra: &bytes::Bytes,
) -> TestResult {
    use pumpkin_protocol::{
        bedrock::client::{CSetActorLink, move_player::CMovePlayer},
        packet::Packet,
    };

    let rider = &listener.rider;
    let rider_id = i64::from(rider.entity_id());
    let source_id = listener.source_id;
    let destination = listener.destination.get_entity();
    let mut exits = Vec::new();
    let mut links = Vec::new();
    let mut flags = Vec::new();
    let mut name_updates = 0;
    while let Ok(packet) = packets.try_recv() {
        name_updates += usize::from(packet.data == extra);
        let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        if i32::from(id) == CSetActorLink::PACKET_ID {
            links.push(read_bedrock_link(&data)?);
        } else if i32::from(id) == CMovePlayer::PACKET_ID
            && let Some(position) = bedrock_exit_position(&data, rider.entity_id())?
        {
            exits.push((links.len(), position));
        }
        if let Some(flag) = bedrock_riding_flag(i32::from(id), &data, rider.entity_id() as u64) {
            flags.push(flag);
        }
    }
    assert_eq!(
        name_updates, 1,
        "the unrelated name update must arrive once"
    );
    let new_link = (i64::from(destination.entity_id), rider_id, 1);
    let old_unlink = (i64::from(source_id), rider_id, 0);
    if let BedrockAttachmentUpdate::Teleport(target) = listener.update {
        assert!(!rider.get_entity().has_vehicle());
        assert!(!destination.has_passengers());
        assert_eq!(rider.get_entity().pos.load(), target);
        assert_eq!(links, [old_unlink]);
        assert_eq!(exits, [(1, rider.bedrock_pos().to_f32_lossy())]);
        return Ok(());
    }
    if matches!(listener.update, BedrockAttachmentUpdate::Dismount) {
        assert!(!rider.get_entity().has_vehicle());
        assert!(!destination.has_passengers());
        let new_unlink = (new_link.0, rider_id, 0);
        assert_eq!(links.len(), 2);
        assert!(links.contains(&old_unlink));
        assert!(links.contains(&new_unlink));
        assert_eq!(exits.len(), 1);
        assert!(
            links[..exits[0].0].contains(&new_unlink),
            "the exit teleport overtook the second unlink"
        );
        assert_eq!(exits[0].1, rider.bedrock_pos().to_f32_lossy());
        return Ok(());
    }
    assert_mounted(destination, rider.get_entity());
    if matches!(
        listener.update,
        BedrockAttachmentUpdate::SwitchBoat { .. } | BedrockAttachmentUpdate::SpawnBoat
    ) {
        assert_eq!(links, [old_unlink, new_link]);
    } else if matches!(listener.update, BedrockAttachmentUpdate::Flags) {
        assert_eq!(flags, [true], "a stale riding flag reached the client");
    } else {
        assert_eq!(links, [new_link], "a stale unlink reached the client");
    }
    Ok(())
}

pub(super) fn bedrock_exit_position(
    payload: &[u8],
    rider_id: i32,
) -> TestResult<Option<Vector3<f32>>> {
    use pumpkin_protocol::bedrock::client::move_player::CMovePlayer;
    let (id, position, mode) = read_bedrock_move(payload)?;
    assert_eq!(id, rider_id as u64);
    Ok((mode == CMovePlayer::MODE_TELEPORT).then_some(position))
}

pub(super) fn read_bedrock_move(mut payload: &[u8]) -> TestResult<(u64, Vector3<f32>, u8)> {
    use pumpkin_protocol::{codec::var_ulong::VarULong, serial::PacketRead};
    let id = VarULong::read(&mut payload)?.0;
    let position = Vector3::<f32>::read(&mut payload)?;
    for _ in 0..3 {
        f32::read(&mut payload)?;
    }
    Ok((id, position, u8::read(&mut payload)?))
}

fn bedrock_exit_positions(
    packets: &mut BedrockQueue,
    rider_id: i32,
) -> Result<Vec<Vector3<f32>>, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{bedrock::client::move_player::CMovePlayer, packet::Packet};

    let mut positions = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CMovePlayer::PACKET_ID
            && let Some(position) = bedrock_exit_position(&payload, rider_id)?
        {
            positions.push(position);
        }
    }
    Ok(positions)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn absolute_move_yields_to_an_observer_teleport() -> TestResult {
    use pumpkin_protocol::{bedrock::client::CMovePlayer, packet::Packet};

    use std::sync::atomic::AtomicU8;
    struct Redirect(Arc<crate::entity::player::Player>, AtomicU8);
    impl EventRwHandler<PacketSentEvent> for Redirect {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CMovePlayer::PACKET_ID
                    && read_bedrock_move(&event.payload).is_ok_and(|(id, _, mode)| {
                        id == self.0.entity_id() as u64 && mode == CMovePlayer::MODE_NORMAL
                    })
                {
                    match self.1.load(Ordering::Relaxed) {
                        1 => {
                            self.1.store(0, Ordering::Relaxed);
                            self.0.teleport(
                                CENTER.add_raw(3.0, 0.0, 0.0),
                                None,
                                None,
                                self.0.world(),
                            );
                        }
                        2 => {
                            self.1.store(0, Ordering::Relaxed);
                            self.0.get_entity().yaw.store(37.0);
                        }
                        3 => event.cancelled = true,
                        _ => {}
                    }
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _own) = bedrock_rider(&server, &world, "Mover").await?;
    let (a, mut first) = bedrock_rider(&server, &world, "First").await?;
    let (b, mut second) = bedrock_rider(&server, &world, "Second").await?;
    for viewer in [&a, &b] {
        mark_origin_chunk_sent(viewer);
    }
    world
        .entity_tracker
        .add_entity(&(player.clone() as Arc<dyn EntityBase>), &world);
    let redirect = Arc::new(Redirect(player.clone(), AtomicU8::new(0)));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(redirect.clone(), EventPriority::Normal, None);
    for queue in [&mut first, &mut second] {
        while queue.try_recv().is_ok() {}
    }
    for (x, action) in [(1.0, 1), (4.0, 2), (5.0, 3), (6.0, 0)] {
        redirect.1.store(action, Ordering::Relaxed);
        let before = player.position();
        player.get_entity().set_pos(CENTER.add_raw(x, 0.0, 0.0));
        player.finish_absolute_move(before, false);
        if action != 3 {
            assert_eq!(redirect.1.load(Ordering::Relaxed), 0);
        }
        for queue in [&mut first, &mut second] {
            let mut positions = Vec::new();
            while let Ok(packet) = queue.try_recv() {
                if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                    && i32::from(id) == CMovePlayer::PACKET_ID
                {
                    let (actor, position, mode) = read_bedrock_move(&payload)?;
                    if actor == player.entity_id() as u64 && mode == CMovePlayer::MODE_NORMAL {
                        use pumpkin_protocol::{codec::var_ulong::VarULong, serial::PacketRead};
                        let mut bytes = payload.as_ref();
                        VarULong::read(&mut bytes)?;
                        Vector3::<f32>::read(&mut bytes)?;
                        f32::read(&mut bytes)?;
                        let yaw = f32::read(&mut bytes)?;
                        assert_eq!(yaw, player.get_entity().yaw.load());
                        positions.push(position);
                    }
                }
            }
            if action == 3 {
                assert!(positions.is_empty());
            } else {
                assert_eq!(positions, [player.bedrock_pos().to_f32_lossy()]);
            }
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_dismount_discards_a_superseded_pig_exit() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(pig.clone());
    pig.get_entity()
        .add_passenger_silently(pig.clone(), rider.clone());
    assert_mounted(pig.get_entity(), rider.get_entity());
    while packets.try_recv().is_ok() {}

    // Hold the preceding unlink open while the new ride ends.
    let dispatch = world
        .entity_tracker
        .begin_unlink(rider.entity_id())
        .ok_or("Busy rider")?;
    pig.get_entity().remove_passenger(rider.entity_id());
    assert!(!rider.get_entity().has_vehicle());
    assert!(
        rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    );
    assert!(bedrock_exit_positions(&mut packets, rider.entity_id())?.is_empty());
    pig.get_entity()
        .add_passenger_silently(pig.clone(), rider.clone());
    assert_mounted(pig.get_entity(), rider.get_entity());
    dispatch.drain();
    assert!(bedrock_exit_positions(&mut packets, rider.entity_id())?.is_empty());
    assert!(
        rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none()
    );
    pig.get_entity().remove_passenger(rider.entity_id());
    assert_eq!(
        bedrock_exit_positions(&mut packets, rider.entity_id())?.len(),
        1
    );
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_dismount_sends_only_the_newer_teleport() -> TestResult {
    bedrock_vehicle_exit_tracks_the_observed_position(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_dismount_tracks_a_plugin_replacement_packet() -> TestResult {
    bedrock_vehicle_exit_tracks_the_observed_position(true).await
}

async fn bedrock_vehicle_exit_tracks_the_observed_position(replace: bool) -> TestResult {
    use pumpkin_protocol::{bedrock::client::move_player::CMovePlayer, packet::Packet};

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    boat.get_entity().add_passenger(boat.clone(), rider.clone());
    while packets.try_recv().is_ok() {}

    let destination = Vector3::new(13.5, 65.0, 13.5);
    let listener = Arc::new(ObserveExitPacket {
        player: rider.gameprofile.id,
        packet_id: CMovePlayer::PACKET_ID,
        action: if replace {
            ExitPacketAction::Replace
        } else {
            ExitPacketAction::Teleport(destination)
        },
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<crate::plugin::server::packet::PacketSentEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );
    boat.get_entity().remove_passenger(rider.entity_id());
    assert!(listener.ran.load(Ordering::Relaxed));
    assert!(!rider.get_entity().has_vehicle());
    let destination = if replace {
        let position = rider.get_entity().pos.load();
        assert_ne!(position, destination);
        position
    } else {
        assert_eq!(rider.get_entity().pos.load(), destination);
        destination
    };
    let mut target = rider.bedrock_pos().to_f32_lossy();
    if replace {
        target.x += 0.5;
    }
    assert_eq!(
        bedrock_exit_positions(&mut packets, rider.entity_id())?,
        [target]
    );
    assert_eq!(client.teleport_sent_pos.load(), target);
    assert!(
        rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|(_, position)| *position == destination)
    );

    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

pub(super) fn bedrock_teleport_input(
    position: Vector3<f32>,
) -> pumpkin_protocol::bedrock::server::player_auth_input::SPlayerAuthInput {
    use pumpkin_protocol::bedrock::server::player_auth_input::InputData;
    let mut packet = bedrock_input_at(position);
    packet
        .input_data
        .set(InputData::HandledTeleport as usize, true);
    packet
}

pub(super) fn bedrock_input_at(
    position: Vector3<f32>,
) -> pumpkin_protocol::bedrock::server::player_auth_input::SPlayerAuthInput {
    use pumpkin_protocol::{
        bedrock::server::player_auth_input::SPlayerAuthInput,
        codec::{bitset::Bitset, var_ulong::VarULong},
    };

    SPlayerAuthInput {
        pitch: 0.0,
        yaw: 0.0,
        position,
        move_vec: Vector2::default(),
        head_yaw: 0.0,
        input_data: Bitset::default(),
        input_mode: 0.into(),
        play_mode: 0.into(),
        interaction_model: 0.into(),
        interact_pitch: 0.0,
        interact_yaw: 0.0,
        tick: VarULong(0),
        delta: Vector3::default(),
        block_actions: None,
        item_interaction: None,
        item_stack_request: None,
        vehicle_rotation: None,
        vehicle_unique_id: None,
        analog_move: Vector2::default(),
        camera_orientation: Vector3::default(),
        raw_move: Vector2::default(),
    }
}

pub(super) fn on_next_bedrock_teleport(
    server: &Server,
    action: impl FnOnce(&mut PacketSentEvent) + Send + 'static,
) {
    use pumpkin_protocol::{bedrock::client::move_player::CMovePlayer, packet::Packet};

    struct OnTeleport<F>(Mutex<Option<F>>);
    impl<F: FnOnce(&mut PacketSentEvent) + Send> EventRwHandler<PacketSentEvent> for OnTeleport<F> {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CMovePlayer::PACKET_ID
                    && read_bedrock_move(&event.payload).is_ok_and(|(id, _, mode)| {
                        id == event.player.entity_id() as u64 && mode == CMovePlayer::MODE_TELEPORT
                    })
                {
                    let action = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
                    if let Some(action) = action {
                        action(event);
                    }
                }
            })
        }
    }

    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(
            Arc::new(OnTeleport(Mutex::new(Some(action)))),
            EventPriority::Normal,
            None,
        );
}

fn forward_step() -> crate::entity::player::ClientMove {
    crate::entity::player::ClientMove {
        position: Some(CENTER.add_raw(0.25, 0.0, 0.0)),
        yaw: None,
        pitch: None,
        head_yaw: None,
        on_ground: true,
        horizontal_collision: false,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_move_corrects_both_editions_to_the_listener_position() -> TestResult {
    use crate::plugin::player::player_move::PlayerMoveEvent;
    use pumpkin_protocol::{
        ServerPacket,
        java::{
            client::play::{CKeepAlive, CPlayerPosition},
            packet_decoder::TCPNetworkDecoder,
        },
    };

    struct Relocate(Vector3<f64>);
    impl EventRwHandler<PlayerMoveEvent> for Relocate {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerMoveEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.player.get_entity().set_pos(self.0);
                event.cancelled = true;
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (java, peer) = java_rider(&server, &world, "Java")?;
    let (bedrock, mut packets) = bedrock_rider(&server, &world, "Bedrock").await?;
    let destination = CENTER.add_raw(2.0, 0.0, 0.0);
    server.plugin_manager.register_blocking(
        Arc::new(Relocate(destination)),
        EventPriority::Normal,
        None,
    );
    for rider in [&java, &bedrock] {
        rider.get_entity().set_pos(CENTER);
        let id = rider.teleport_id_count.load(Ordering::Acquire);
        rider.apply_client_move(&server, forward_step());
        assert_eq!(rider.get_entity().pos.load(), destination);
        assert_eq!(
            *rider
                .awaiting_teleport
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            Some(((id + 1).into(), destination))
        );
    }
    let client = java.client.java().ok_or("missing Java client")?;
    assert!(client.try_send_packet(&CKeepAlive::new(83)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let positions =
        outbound_packets_before_marker(&mut decoder, CPlayerPosition::to_id(CURRENT_MC_VERSION))
            .await?;
    let [packet] = positions.as_slice() else {
        return Err("expected one correction".into());
    };
    assert_eq!(
        CPlayerPosition::read(&mut packet.payload.as_ref(), &CURRENT_MC_VERSION)?.position,
        destination
    );
    assert_eq!(
        bedrock_exit_positions(&mut packets, bedrock.entity_id())?,
        [bedrock.bedrock_pos().to_f32_lossy()]
    );
    let client = bedrock.client.bedrock().ok_or("missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boarding_in_a_move_listener_supersedes_the_move_and_its_correction() -> TestResult {
    use crate::plugin::player::player_move::PlayerMoveEvent;
    use pumpkin_protocol::{
        bedrock::client::{CSetActorLink, move_player::CMovePlayer},
        packet::Packet,
    };

    struct Board(bool, AtomicCell<Option<(i32, Vector3<f64>)>>);
    impl EventRwHandler<PlayerMoveEvent> for Board {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerMoveEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let rider = &event.player;
                let boat = spawn_switch_boat(&rider.world(), 1.0);
                assert!(
                    boat.get_entity()
                        .add_passenger_forced(boat.clone(), rider.clone())
                );
                self.1.store(Some((
                    rider.teleport_id_count.load(Ordering::Acquire),
                    rider.get_entity().pos.load(),
                )));
                event.cancelled = self.0;
            })
        }
    }

    for cancel in [true, false] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (java, _peer) = java_rider(&server, &world, "Java")?;
        let (bedrock, mut packets) = bedrock_rider(&server, &world, "Bedrock").await?;
        mark_origin_chunk_sent(&bedrock);
        let board = Arc::new(Board(cancel, AtomicCell::new(None)));
        server
            .plugin_manager
            .register_blocking(board.clone(), EventPriority::Normal, None);
        for rider in [&java, &bedrock] {
            rider.get_entity().set_pos(CENTER);
            rider.apply_client_move(&server, forward_step());
            let (id, seat) = board.1.take().ok_or("missing move listener mount")?;
            assert!(rider.is_passenger());
            assert_ne!(Some(seat), forward_step().position);
            assert_eq!(rider.get_entity().pos.load(), seat);
            assert_eq!(rider.teleport_id_count.load(Ordering::Acquire), id);
            assert_eq!(rider.is_awaiting_teleport(), rider.client.java().is_some());
        }
        let mut linked = false;
        while let Ok(packet) = packets.try_recv() {
            let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
                continue;
            };
            if i32::from(id) == CSetActorLink::PACKET_ID {
                linked |= read_bedrock_link(&data)?.1 == i64::from(bedrock.entity_id());
            } else if i32::from(id) == CMovePlayer::PACKET_ID {
                assert!(bedrock_exit_position(&data, bedrock.entity_id())?.is_none());
            }
        }
        assert!(linked);
        let client = bedrock.client.bedrock().ok_or("missing Bedrock client")?;
        let mut input = bedrock_input_at(CENTER.to_f32_lossy());
        input.tick.0 = 1;
        input.pitch = 17.0;
        client.handle_player_auth_input(&bedrock, input, &server);
        assert_eq!(
            bedrock.get_entity().pitch.load().to_bits(),
            17.0f32.to_bits()
        );
        client.clear_player();
        client.close().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_immediate_teleport_yields_to_mount_from_packet_observer() -> TestResult {
    check_mount_from_teleport_observer(false).await?;
    check_mount_from_teleport_observer(true).await
}

async fn check_mount_from_teleport_observer(changing: bool) -> TestResult {
    use pumpkin_protocol::{
        bedrock::client::{CSetActorLink, move_player::CMovePlayer},
        packet::Packet,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    mark_origin_chunk_sent(&rider);
    let boat = spawn_switch_boat(&world, 1.0);
    let mount = boat.clone();
    on_next_bedrock_teleport(&server, move |event| {
        let player = &event.player;
        assert!(
            mount
                .get_entity()
                .add_passenger_forced(mount.clone(), player.clone())
        );
    });

    if changing {
        rider.is_changing_dimension.store(true, Ordering::Relaxed);
        rider.set_client_loaded(false);
    }
    rider.request_teleport(CENTER.add_raw(2.0, 0.0, 0.0), 0.0, 0.0);
    assert_mounted(boat.get_entity(), rider.get_entity());
    if changing {
        assert!(rider.is_awaiting_teleport());
        for tick in 1..=20 {
            let mut input = bedrock_input_at(CENTER.to_f32_lossy());
            input.tick.0 = tick;
            client.handle_player_auth_input(&rider, input, &server);
            assert!(rider.has_client_loaded());
            assert!(!rider.is_changing_dimension.load(Ordering::Relaxed));
            assert!(!rider.is_awaiting_teleport());
        }
        assert_mounted(boat.get_entity(), rider.get_entity());
    }
    let mut links = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        if i32::from(id) == CSetActorLink::PACKET_ID {
            links.push(read_bedrock_link(&data)?);
        } else if i32::from(id) == CMovePlayer::PACKET_ID {
            assert!(
                bedrock_exit_position(&data, rider.entity_id())?.is_none(),
                "superseded teleport reached the mounted rider"
            );
        }
    }
    assert_eq!(
        links,
        [(
            i64::from(boat.get_entity().entity_id),
            i64::from(rider.entity_id()),
            1
        )]
    );
    assert!(
        rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_boarding_retires_a_sent_teleport_before_acknowledgement() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    mark_origin_chunk_sent(&rider);
    let boat = spawn_switch_boat(&world, 1.0);
    let pending = || {
        *rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };

    let destination = CENTER.add_raw(2.0, 0.0, 0.0);
    rider.set_client_loaded(false);
    rider.request_teleport(destination, 0.0, 0.0);
    assert!(!rider.has_client_loaded());
    let sent = rider.bedrock_pos().to_f32_lossy();
    assert_eq!(
        bedrock_exit_positions(&mut packets, rider.entity_id())?,
        [sent]
    );
    assert_eq!(pending().map(|(_, pos)| pos), Some(destination));

    assert!(
        boat.get_entity()
            .add_passenger_forced(boat.clone(), rider.clone())
    );
    assert_mounted(boat.get_entity(), rider.get_entity());
    rider.send_bedrock_teleport(client);
    assert!(bedrock_exit_positions(&mut packets, rider.entity_id())?.is_empty());
    // Twenty mismatches trigger a resend only while the teleport still owns the rider.
    for tick in 1..=20 {
        let mut input = bedrock_teleport_input(sent.add_raw(-1.0, 0.0, 0.0));
        input.tick.0 = tick;
        client.handle_player_auth_input(&rider, input, &server);
        assert!(rider.has_client_loaded());
    }
    assert!(bedrock_exit_positions(&mut packets, rider.entity_id())?.is_empty());
    assert!(pending().is_none());
    assert_mounted(boat.get_entity(), rider.get_entity());

    // A silent detach can leave the revision changed with no replacement teleport.
    boat.get_entity()
        .remove_passenger_on_disconnect(rider.entity_id());
    rider.request_teleport(destination, 0.0, 0.0);
    assert!(pending().is_some());
    boat.get_entity()
        .add_passenger_silently(boat.clone(), rider.clone());
    boat.get_entity()
        .remove_passenger_on_disconnect(rider.entity_id());
    assert!(!rider.get_entity().has_vehicle());
    let mut stale = bedrock_teleport_input(sent.add_raw(-1.0, 0.0, 0.0));
    stale.tick.0 = 21;
    client.handle_player_auth_input(&rider, stale, &server);
    let mut second = bedrock_teleport_input(sent.add_raw(-1.0, 0.0, 0.0));
    second.tick.0 = 22;
    client.handle_player_auth_input(&rider, second, &server);
    assert_eq!(rider.get_entity().pos.load(), destination);
    assert!(pending().is_some());
    let mut arrived = bedrock_teleport_input(sent);
    arrived.tick.0 = 23;
    client.handle_player_auth_input(&rider, arrived, &server);
    assert!(pending().is_none());
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_cancelled_retry_preserves_the_original_teleport() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    let pending = || {
        *rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    let input = |tick, position| {
        let mut packet = bedrock_teleport_input(position);
        packet.tick.0 = tick;
        client.handle_player_auth_input(&rider, packet, &server);
    };

    let destination = CENTER.add_raw(2.0, 0.0, 0.0);
    rider.set_client_loaded(false);
    rider.request_teleport(destination, 0.0, 0.0);
    let [sent] = bedrock_exit_positions(&mut packets, rider.entity_id())?
        .try_into()
        .map_err(|_| "Expected one initial teleport")?;
    let original = pending().ok_or("Initial teleport was not pending")?;
    assert_eq!(original.1, destination);
    let stale = sent.add_raw(-1.0, 0.0, 0.0);
    for tick in 1..20 {
        input(tick, stale);
    }
    assert!(bedrock_exit_positions(&mut packets, rider.entity_id())?.is_empty());

    let cancelled = Arc::new(AtomicBool::new(false));
    let observed = cancelled.clone();
    on_next_bedrock_teleport(&server, move |event| {
        event.cancelled = true;
        observed.store(true, Ordering::Relaxed);
    });
    input(20, stale);
    assert!(cancelled.load(Ordering::Relaxed));
    assert!(bedrock_exit_positions(&mut packets, rider.entity_id())?.is_empty());
    assert_eq!(pending(), Some(original));
    for tick in 21..40 {
        input(tick, stale);
    }
    assert!(bedrock_exit_positions(&mut packets, rider.entity_id())?.is_empty());
    assert_eq!(pending(), Some(original));
    assert!(!rider.has_client_loaded());
    input(40, stale);
    assert_eq!(
        bedrock_exit_positions(&mut packets, rider.entity_id())?,
        [sent]
    );
    input(41, sent);
    assert!(pending().is_none());
    assert!(rider.has_client_loaded());
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_immediate_teleport_recovers_after_packet_observer_unwinds() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    let pending = || {
        *rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    on_next_bedrock_teleport(&server, |_| {
        std::panic::resume_unwind(Box::new("interrupted Bedrock teleport"));
    });

    let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rider.request_teleport(CENTER.add_raw(2.0, 0.0, 0.0), 0.0, 0.0);
    })) else {
        return Err("teleport observer did not unwind".into());
    };
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"interrupted Bedrock teleport")
    );
    assert!(pending().is_none());
    assert!(bedrock_exit_positions(&mut packets, rider.entity_id())?.is_empty());

    let destination = CENTER.add_raw(3.0, 1.0, 2.0);
    rider.request_teleport(destination, 0.0, 0.0);
    let target = rider.bedrock_pos().to_f32_lossy();
    assert_eq!(pending().map(|(_, pos)| pos), Some(destination));
    assert_eq!(
        bedrock_exit_positions(&mut packets, rider.entity_id())?,
        [target]
    );
    client.handle_player_auth_input(&rider, bedrock_teleport_input(target), &server);
    assert!(pending().is_none());
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_unlink_ignores_acknowledgement_of_the_previous_teleport() -> TestResult {
    check_bedrock_input_before_unlink(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_unlink_blocks_retries_until_the_teleport_is_sent() -> TestResult {
    check_bedrock_input_before_unlink(false).await
}

async fn check_bedrock_input_before_unlink(acknowledge_previous: bool) -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    let input = |position| {
        client.handle_player_auth_input(&rider, bedrock_teleport_input(position), &server);
    };
    let pending = || {
        *rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };

    rider.request_teleport(CENTER, 0.0, 0.0);
    let previous = client.teleport_sent_pos.load();
    assert_eq!(
        bedrock_exit_positions(&mut packets, rider.entity_id())?,
        [previous]
    );
    input(previous);
    assert!(pending().is_none());

    let dispatch = world
        .entity_tracker
        .begin_unlink(rider.entity_id())
        .ok_or("Busy rider")?;
    let destination = CENTER.add_raw(4.0, 1.0, 2.0);
    rider.request_teleport(destination, 0.0, 0.0);
    let target = rider.bedrock_pos().to_f32_lossy();
    let reserved = pending().ok_or("Missing reserved teleport")?;
    assert_eq!(reserved.1, destination);
    assert_ne!(previous, target);
    let mismatch = previous.add_raw(1.0, 0.0, 0.0);
    if acknowledge_previous {
        input(previous);
    } else {
        for _ in 0..20 {
            input(mismatch);
        }
    }
    assert_eq!(pending(), Some(reserved));
    assert!(bedrock_exit_positions(&mut packets, rider.entity_id())?.is_empty());

    dispatch.drain();
    assert_eq!(
        bedrock_exit_positions(&mut packets, rider.entity_id())?,
        [target]
    );
    assert_eq!(client.teleport_sent_pos.load(), target);
    assert_eq!(pending(), Some(reserved));

    // Only inputs following delivery count toward the twenty-input resend.
    for _ in 0..19 {
        input(previous);
    }
    assert!(bedrock_exit_positions(&mut packets, rider.entity_id())?.is_empty());
    input(previous);
    assert_eq!(
        bedrock_exit_positions(&mut packets, rider.entity_id())?,
        [target]
    );
    assert_eq!(pending(), Some(reserved));
    input(target);
    assert!(pending().is_none());
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_dismount_acknowledges_the_transmitted_float_position() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    let client = rider.client.bedrock().ok_or("Missing Bedrock client")?;
    // At this coordinate adjacent f32 values are farther apart than the acknowledgement tolerance.
    let start = Vector3::new(4_194_304.125, 64.0, 8.5);
    rider.get_entity().set_pos(start);
    let chunk = ChunkData::empty_sync(262_144, 0);
    chunk.set_block_absolute_y(0, 63, 8, Block::STONE.default_state.id);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(262_144, 0), chunk);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        start,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    cart.get_entity().add_passenger(cart.clone(), rider.clone());
    while packets.try_recv().is_ok() {}
    cart.get_entity().remove_passenger(rider.entity_id());
    assert!(!rider.get_entity().has_vehicle());

    let [position] = bedrock_exit_positions(&mut packets, rider.entity_id())?
        .try_into()
        .map_err(|_| "Expected one Bedrock dismount teleport")?;
    let pending = || {
        *rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    let (_, exact) = pending().ok_or("Missing pending dismount")?;
    assert!((f64::from(position.x) - exact.x).abs() > 0.1);
    assert_eq!(client.teleport_sent_pos.load(), position);

    client.handle_player_auth_input(
        &rider,
        bedrock_teleport_input(Vector3::new(position.x + 1.0, position.y, position.z)),
        &server,
    );
    assert!(pending().is_some());
    client.handle_player_auth_input(&rider, bedrock_input_at(position), &server);
    assert!(pending().is_some());
    client.handle_player_auth_input(&rider, bedrock_teleport_input(position), &server);
    assert!(pending().is_none());
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

const SPLASH_REPLACEMENT_MOTION: Vector3<f64> = Vector3::new(-0.25, 0.125, 0.0);

#[derive(Debug, PartialEq)]
enum SplashObservation {
    Sound(f32),
    Splash(Vector3<f64>, bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplashCallback {
    Sound,
    Splash,
}

struct SplashObserver {
    subject: Arc<dyn EntityBase>,
    destination: Option<Vector3<f64>>,
    observations: Mutex<Vec<SplashObservation>>,
    teleport_on: AtomicCell<Option<SplashCallback>>,
}

impl SplashObserver {
    fn register(
        server: &Server,
        subject: Arc<dyn EntityBase>,
        destination: Option<Vector3<f64>>,
    ) -> Arc<Self> {
        let observer = Arc::new(Self {
            subject,
            destination,
            observations: Mutex::default(),
            teleport_on: AtomicCell::new(None),
        });
        server
            .plugin_manager
            .register_blocking::<GenericGameEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        observer
    }

    fn teleport_from(&self, callback: SplashCallback) {
        if self.teleport_on.load() == Some(callback) {
            let entity = self.subject.get_entity();
            entity.velocity.store(SPLASH_REPLACEMENT_MOTION);
            self.subject.teleport(
                self.destination.unwrap_or_else(|| entity.pos.load()),
                None,
                None,
                entity.world.load_full(),
            );
        }
    }

    fn take_observations(&self) -> Vec<SplashObservation> {
        std::mem::take(
            &mut *self
                .observations
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
}

impl EventRwHandler<GenericGameEvent> for SplashObserver {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {
            if event.event_key != GameEvent::Splash.name() {
                return;
            }
            let entity = self.subject.get_entity();
            assert!(entity.water_height.load() > 0.0);
            self.observations
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(SplashObservation::Splash(
                    entity.velocity.load(),
                    entity.touching_water.load(Ordering::Relaxed),
                ));
            self.teleport_from(SplashCallback::Splash);
        })
    }
}

// The Java writer runs asynchronously. Observe the synchronous sound dispatch here
// so a teleport can interrupt the same fluid sample before the game event.
impl EntityBase for SplashObserver {
    fn get_entity(&self) -> &Entity {
        self.subject.get_entity()
    }

    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        self.subject.get_living_entity()
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self.subject.cast_any()
    }

    fn play_entity_sound(&self, sound: Sound, volume: f32, pitch: f32) {
        self.subject.play_entity_sound(sound, volume, pitch);
        if sound == Sound::EntityGenericSplash {
            self.observations
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(SplashObservation::Sound(volume));
            self.teleport_from(SplashCallback::Sound);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cart_water_entry_splash_precedes_current_and_respects_teleport() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    // The empty eastern neighbor lets this source pull down toward the lower water.
    chunk.set_block_absolute_y(9, 63, 8, Block::WATER.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);

    let start = CENTER.add_raw(0.0, 1.25, 0.0);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        start,
        &EntityType::MINECART,
    )));
    let entity = cart.get_entity();
    entity.set_has_no_gravity(true);
    let observer = SplashObserver::register(&server, cart.clone(), None);

    let impact_y = -0.55 * f64::from(0.95f32);
    let incoming = Vector3::new(0.0, impact_y, 0.0);
    for teleport_on in [
        None,
        Some(SplashCallback::Splash),
        Some(SplashCallback::Sound),
    ] {
        entity.set_pos(start);
        entity.velocity.store(Vector3::default());
        cart.tick(cart.as_ref(), &server);
        assert!(!entity.first_tick.load(Ordering::Relaxed));
        assert!(!entity.touching_water.load(Ordering::Relaxed));
        assert_eq!(entity.water_height.load().to_bits(), 0.0f64.to_bits());
        observer.teleport_on.store(teleport_on);
        entity.velocity.store(Vector3::new(0.0, -0.55, 0.0));

        cart.tick(observer.as_ref(), &server);

        let events = observer.take_observations();
        let [SplashObservation::Sound(volume), after_sound @ ..] = events.as_slice() else {
            return Err(format!("Expected a splash sound first: {events:?}").into());
        };
        assert!(
            (volume - impact_y.abs() as f32 * 0.2).abs() < 1.0e-7,
            "splash volume {volume}"
        );
        if teleport_on == Some(SplashCallback::Sound) {
            assert!(after_sound.is_empty());
        } else {
            assert_eq!(after_sound, [SplashObservation::Splash(incoming, false)]);
        }
        assert_eq!(
            entity.touching_water.load(Ordering::Relaxed),
            teleport_on.is_none()
        );
        assert_eq!(
            entity.velocity.load(),
            if teleport_on.is_some() {
                SPLASH_REPLACEMENT_MOTION
            } else {
                incoming.add_raw(0.014, 0.0, 0.0)
            }
        );
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restored_cart_dispatches_splash_on_its_first_wet_tick() -> TestResult {
    use std::sync::atomic::AtomicUsize;

    use pumpkin_nbt::compound::NbtCompound;

    use crate::entity::r#type::load_entity_from_nbt;

    struct SplashCount(AtomicUsize);

    impl EventRwHandler<GenericGameEvent> for SplashCount {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if event.event_key == GameEvent::Splash.name() {
                    self.0.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let observer = Arc::new(SplashCount(AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(observer.clone(), EventPriority::Normal, None);

    let position = CENTER.add_raw(0.0, 0.25, 0.0);
    let original =
        AbstractMinecart::from_entity(Entity::new(world.clone(), position, &EntityType::MINECART));
    original.get_entity().set_has_no_gravity(true);
    original.tick(&original, &server);
    assert!(original.get_entity().touching_water.load(Ordering::Relaxed));
    assert_eq!(observer.0.load(Ordering::Relaxed), 0);
    let mut saved = NbtCompound::new();
    original.write_nbt(&mut saved);
    assert_eq!(saved.get_bool("HasTicked"), Some(false));

    for (tag, expected) in [(Some(false), 1), (None, 1), (Some(true), 0)] {
        let mut nbt = saved.clone();
        match tag {
            Some(value) => nbt.put_bool("HasTicked", value),
            None => {
                nbt.child_tags.remove("HasTicked");
            }
        }
        let restored =
            load_entity_from_nbt(&nbt, position, &world).ok_or("Missing saved minecart")?;
        assert_eq!(restored.get_entity().pos.load(), position);
        assert!(!restored.get_entity().touching_water.load(Ordering::Relaxed));
        observer.0.store(0, Ordering::Relaxed);

        restored.tick(restored.as_ref(), &server);
        assert!(restored.get_entity().touching_water.load(Ordering::Relaxed));
        assert_eq!(
            observer.0.load(Ordering::Relaxed),
            expected,
            "HasTicked={tag:?}"
        );
        restored.tick(restored.as_ref(), &server);
        assert_eq!(
            observer.0.load(Ordering::Relaxed),
            expected,
            "second wet tick with HasTicked={tag:?}"
        );
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pig_water_entry_discards_contact_after_splash_teleport() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    chunk.set_block_absolute_y(9, 63, 8, Block::WATER.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);

    let dry = CENTER.add_raw(0.0, 1.25, 0.0);
    let wet = CENTER.add_raw(0.0, 0.25, 0.0);
    let destination = CENTER.add_raw(-4.0, 0.0, 0.0);
    let incoming = Vector3::new(0.0, -0.5, 0.0);
    let pig = PigEntity::new(Entity::new(world.clone(), dry, &EntityType::PIG));
    let observer = SplashObserver::register(&server, pig.clone(), Some(destination));
    let entity = pig.get_entity();
    for teleport_on in [
        None,
        Some(SplashCallback::Splash),
        Some(SplashCallback::Sound),
    ] {
        entity.set_pos(dry);
        entity.fire_ticks.store(0, Ordering::Relaxed);
        entity.tick(pig.as_ref(), &server);
        assert!(!entity.touching_water.load(Ordering::Relaxed));
        assert!(!entity.first_tick.load(Ordering::Relaxed));

        observer.teleport_on.store(teleport_on);
        entity.set_pos(wet);
        entity.velocity.store(incoming);
        entity.fire_ticks.store(41, Ordering::Relaxed);
        entity.tick(observer.as_ref(), &server);

        let observations = observer.take_observations();
        let [SplashObservation::Sound(_), after_sound @ ..] = observations.as_slice() else {
            return Err(format!("Expected a splash sound first: {observations:?}").into());
        };
        if teleport_on == Some(SplashCallback::Sound) {
            assert!(after_sound.is_empty());
        } else {
            assert_eq!(after_sound, [SplashObservation::Splash(incoming, false)]);
        }
        if teleport_on.is_some() {
            assert_eq!(entity.pos.load(), destination);
            assert_eq!(entity.velocity.load(), SPLASH_REPLACEMENT_MOTION);
            assert!(!entity.touching_water.load(Ordering::Relaxed));
            assert_eq!(entity.water_height.load(), 0.0);
            // The dry destination still burns after the ordinary fire timer advances.
            assert_eq!(entity.fire_ticks.load(Ordering::Relaxed), 40);
        } else {
            assert_eq!(entity.pos.load(), wet);
            assert_eq!(entity.velocity.load(), incoming.add_raw(0.014, 0.0, 0.0));
            assert!(entity.touching_water.load(Ordering::Relaxed));
            assert!(entity.water_height.load() > 0.0);
            assert_eq!(entity.fire_ticks.load(Ordering::Relaxed), 0);
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "The three denied clicks and the two swing outcomes share one tracked cart fixture."
)]
async fn java_vehicle_block_use_waits_for_world_and_teleport_eligibility() -> TestResult {
    use pumpkin_data::{
        data_component_impl::{InteractAnimationImpl, SwingAnimationType},
        item::Item,
        item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_protocol::java::{client::play::CSwingArm, server::play::SUseItemOn};
    use pumpkin_util::{math::position::BlockPos, permission::PermissionLvl};
    use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
    use std::{num::NonZeroU8, sync::atomic::AtomicUsize};

    struct ObservePlacementSwing(AtomicUsize);
    impl EventRwHandler<PacketSentEvent> for ObservePlacementSwing {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSwingArm::to_id(CURRENT_MC_VERSION) {
                    assert_eq!(event.player.gameprofile.name, "jeb_");
                    let mut payload = event.payload.as_ref();
                    assert!(payload.get_var_int().is_ok());
                    for expected in [0, 2, 9] {
                        assert_eq!(
                            payload.get_var_int().map(|value| value.0).ok(),
                            Some(expected)
                        );
                    }
                    assert!(payload.is_empty());
                    self.0.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world_with_spawn_protection(&folder, 4).await?;
    world.level_info.rcu(|old| {
        let mut level_info = (**old).clone();
        level_info.spawn_x = 8;
        level_info.spawn_z = 8;
        level_info
    });
    let (placer, _placer_peer) = java_rider(&server, &world, "Notch")?;
    let (watcher, _watcher_peer) = java_rider(&server, &world, "jeb_")?;
    let watcher_client = watcher.client.java().ok_or("Java watcher")?;
    watcher_client.player.store(Arc::new(Some(watcher.clone())));
    let placement_position = Vector3::new(8.5, 65.0, 6.5);
    placer.get_entity().set_pos(placement_position);
    watcher.get_entity().set_pos(Vector3::new(10.0, 65.0, 6.5));
    let chunk_pos = Vector2::new(0, 0);
    watcher.watched_section.store(Cylindrical::new(
        chunk_pos,
        NonZeroU8::new(3).ok_or("watch distance")?,
    ));
    watcher
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(chunk_pos);
    let rail = BlockPos::new(8, 65, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 65, 8, Block::RAIL.default_state.id);
    world.level.loaded_chunks.insert(chunk_pos, chunk);
    let tracked: Arc<dyn EntityBase> = placer.clone();
    world.entity_tracker.add_entity(&tracked, &world);
    let swing = Arc::new(ObservePlacementSwing(AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(swing.clone(), EventPriority::Normal, None);
    let mut cart = ItemStack::new(1, &Item::MINECART);
    cart.set_data_component(InteractAnimationImpl {
        animation_type: SwingAnimationType::Stab,
        duration: 9,
    });
    placer.inventory().set_held_item(cart.clone());
    placer.last_attacked_ticks.store(20, Ordering::Relaxed);
    let client = placer.client.java().ok_or("Java placer")?;
    let click = |sequence| {
        client.handle_use_item_on(
            &placer,
            &SUseItemOn {
                hand: 0.into(),
                position: rail,
                face: 1.into(),
                cursor_pos: Vector3::new(0.5, 0.5, 0.5),
                inside_block: false,
                is_against_world_border: false,
                sequence,
            },
            &server,
        )
    };
    let assert_unspent = || {
        assert_eq!(placer.inventory().held_item().uid, cart.uid);
        assert_eq!(
            placer.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id)),
            0
        );
        assert_eq!(placer.last_attacked_ticks.load(Ordering::Relaxed), 20);
        assert_eq!(swing.0.load(Ordering::Relaxed), 0);
    };

    placer.permission_lvl.store(PermissionLvl::Zero);
    server
        .data
        .operator_config
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .ops
        .push(pumpkin_config::op::Op::new(
            watcher.gameprofile.id,
            "jeb_".into(),
            PermissionLvl::Two,
            false,
        ));
    assert!(world.is_in_spawn_protection(&placer, &rail));
    click(1.into())?;
    java_writer_fence(watcher_client).await?;
    assert_unspent();
    server
        .data
        .operator_config
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .ops
        .push(pumpkin_config::op::Op::new(
            placer.gameprofile.id,
            "Notch".into(),
            PermissionLvl::Two,
            false,
        ));
    let set_border = |diameter| {
        let mut border = world
            .worldborder
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        border.old_diameter = diameter;
        border.new_diameter = diameter;
    };
    set_border(16.0);
    click(2.into())?;
    java_writer_fence(watcher_client).await?;
    assert_unspent();
    set_border(32.0);
    *placer
        .awaiting_teleport
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some((5.into(), placement_position));
    click(3.into())?;
    java_writer_fence(watcher_client).await?;
    assert_unspent();
    *placer
        .awaiting_teleport
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
    click(4.into())?;
    assert!(placer.inventory().held_item().is_empty());
    assert_eq!(
        placer.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id)),
        1
    );
    assert_eq!(placer.last_attacked_ticks.load(Ordering::Relaxed), 0);
    java_writer_fence(watcher_client).await?;
    assert_eq!(swing.0.load(Ordering::Relaxed), 2);
    placer.tick_counter.store(1, Ordering::Relaxed);
    placer.last_attacked_ticks.store(9, Ordering::Relaxed);
    placer.inventory().set_held_item(cart.copy_with_count(1));
    click(5.into())?;
    assert!(placer.inventory().held_item().is_empty());
    assert_eq!(placer.last_attacked_ticks.load(Ordering::Relaxed), 9);
    java_writer_fence(watcher_client).await?;
    assert_eq!(swing.0.load(Ordering::Relaxed), 2);
    watcher_client.close();
    watcher_client.player.store(Arc::new(None));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "Both editions hold the same configured cart through the air and rail packet sequences."
)]
async fn classic_minecart_air_pass_does_not_spend_the_following_rail_use() -> TestResult {
    use pumpkin_data::{
        data_component_impl::UseCooldownImpl, item::Item, item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_protocol::{
        bedrock::server::inventory_transaction::TransactionData,
        java::server::play::{SUseItem, SUseItemOn},
    };
    use pumpkin_util::math::position::BlockPos;

    use crate::plugin::api::events::player::player_interact_event::{
        InteractAction, PlayerInteractEvent,
    };
    use std::sync::atomic::AtomicUsize;

    use super::boat_vehicle_tests::bedrock_use_item_transaction;

    struct ObserveCartAirUse(AtomicUsize);
    impl EventRwHandler<PlayerInteractEvent> for ObserveCartAirUse {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.action == InteractAction::RightClickAir {
                    self.0.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (java, _peer) = java_rider(&server, &world, "Notch")?;
    let (bedrock, _packets) = bedrock_rider(&server, &world, "jeb_").await?;
    let events = Arc::new(ObserveCartAirUse(AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(events.clone(), EventPriority::Normal, None);
    let java_client = java.client.java().ok_or("Java player")?;
    let bedrock_client = bedrock.client.bedrock().ok_or("Bedrock player")?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in [8, 11] {
        chunk.set_block_absolute_y(x, 64, 8, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(x, 65, 8, Block::RAIL.default_state.id);
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    for (player, pos) in [(&java, 8.5), (&bedrock, 11.5)] {
        player.get_entity().set_pos(Vector3::new(pos, 65.0, 6.5));
    }
    let mut cart = ItemStack::new(1, &Item::MINECART);
    let group = "minecraft:minecart";
    cart.set_data_component(UseCooldownImpl {
        seconds: 1.0,
        cooldown_group: Some(group.to_owned()),
    });
    java.inventory().set_held_item(cart.clone());
    let bedrock_cart = cart.copy_with_count(1);
    bedrock.inventory().set_held_item(bedrock_cart.clone());

    java_client.handle_use_item(
        &java,
        &SUseItem {
            hand: 0.into(),
            sequence: 1.into(),
            yaw: 0.0,
            pitch: 0.0,
        },
        &server,
    );
    bedrock_client.handle_inventory_action(
        &bedrock,
        bedrock_use_item_transaction(0, &bedrock_cart, 1),
        &mut crate::world::PacketRegions::default(),
    );
    assert_eq!(events.0.load(Ordering::Relaxed), 2);
    for player in [&java, &bedrock] {
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id)),
            0
        );
        assert!(!player.is_on_cooldown(group));
        assert_eq!(player.inventory().held_item().get_item(), &Item::MINECART);
    }
    java_client.handle_use_item_on(
        &java,
        &SUseItemOn {
            hand: 0.into(),
            position: BlockPos::new(8, 65, 8),
            face: 1.into(),
            cursor_pos: Vector3::new(0.5, 0.5, 0.5),
            inside_block: false,
            is_against_world_border: false,
            sequence: 2.into(),
        },
        &server,
    )?;
    let mut packet = bedrock_use_item_transaction(0, &bedrock_cart, 0);
    let TransactionData::UseItem(data) = &mut packet.transaction_data else {
        return Err("expected Bedrock block use".into());
    };
    data.block_position = BlockPos::new(11, 65, 8);
    bedrock_client.handle_inventory_action(
        &bedrock,
        packet,
        &mut crate::world::PacketRegions::default(),
    );
    for player in [&java, &bedrock] {
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id)),
            1
        );
        assert!(player.is_on_cooldown(group));
        assert!(player.inventory().held_item().is_empty());
    }
    bedrock_client.clear_player();
    bedrock_client.close().await;
    world.level.shutdown().await;
    Ok(())
}

async fn java_block_placement_fixture(
    folder: &tempfile::TempDir,
) -> TestResult<(
    Arc<Server>,
    Arc<World>,
    Arc<crate::entity::player::Player>,
    tokio::io::DuplexStream,
    pumpkin_protocol::java::server::play::SUseItemOn,
)> {
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_protocol::java::server::play::SUseItemOn;
    use pumpkin_util::{PermissionLvl, math::position::BlockPos};

    let (server, world) = vehicle_world(folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (player, peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(Vector3::new(8.5, 64.0, 6.5));
    player.permission_lvl.store(PermissionLvl::Four);
    player
        .inventory()
        .set_held_item(ItemStack::new(2, &Item::DIRT));
    let packet = SUseItemOn {
        hand: 0.into(),
        position: BlockPos::new(8, 63, 8),
        face: 1.into(),
        cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        inside_block: false,
        is_against_world_border: false,
        sequence: 1.into(),
    };
    Ok((server, world, player, peer, packet))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_block_placement_rechecks_obstruction() -> TestResult {
    use crate::plugin::block::block_place::BlockPlaceEvent;
    use pumpkin_util::math::position::BlockPos;

    struct MoveBoat(Arc<BoatEntity>);
    impl EventRwHandler<BlockPlaceEvent> for MoveBoat {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut BlockPlaceEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.get_entity().set_pos(CENTER);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world, player, _peer, packet) = java_block_placement_fixture(&folder).await?;
    let boat = spawn_switch_boat(&world, 4.0);
    let client = player.client.java().ok_or("Java player")?;
    let target = BlockPos::new(8, 64, 8);
    server
        .plugin_manager
        .register_blocking::<BlockPlaceEvent, _>(
            Arc::new(MoveBoat(boat.clone())),
            EventPriority::Normal,
            None,
        );
    client.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(boat.get_entity().pos.load(), CENTER);
    assert_eq!(world.get_block(&target), &Block::AIR);
    assert_eq!(player.inventory().held_item().item_count, 2);

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_block_placement_confirms_the_final_state() -> TestResult {
    use pumpkin_protocol::java::{
        client::play::{CBlockUpdate, CKeepAlive},
        packet_decoder::TCPNetworkDecoder,
    };
    use pumpkin_util::math::position::BlockPos;

    struct RemovePlacedBlock(Arc<World>);
    impl EventRwHandler<GenericGameEvent> for RemovePlacedBlock {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::BlockPlace.name() {
                    self.0.set_block_state(
                        &BlockPos::new(8, 64, 8),
                        Block::AIR.default_state.id,
                        pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world, player, peer, packet) = java_block_placement_fixture(&folder).await?;
    let client = player.client.java().ok_or("Java player")?;
    let target = BlockPos::new(8, 64, 8);
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(
            Arc::new(RemovePlacedBlock(world.clone())),
            EventPriority::Normal,
            None,
        );
    client.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert_eq!(world.get_block(&target), &Block::AIR);
    assert!(client.try_send_packet(&CKeepAlive::new(2)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let state = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut last = None;
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut payload = packet.payload.as_ref();
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                return Ok::<_, Box<dyn std::error::Error>>(last);
            }
            if packet.id == CBlockUpdate::to_id(CURRENT_MC_VERSION)
                && payload.get_block_pos(&CURRENT_MC_VERSION)? == target
            {
                last = Some(payload.get_var_int()?.0);
            }
        }
    })
    .await??;
    assert_eq!(state, Some(i32::from(Block::AIR.default_state.id.as_u16())));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_offhand_block_placement_with_a_cart_revalidates_before_writing() -> TestResult {
    use crate::plugin::block::block_place::BlockPlaceEvent;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_protocol::bedrock::server::inventory_transaction::{HandSlot, TransactionData};
    use pumpkin_util::{GameMode, math::position::BlockPos};

    struct ChangeMode(AtomicBool);
    impl EventRwHandler<BlockPlaceEvent> for ChangeMode {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPlaceEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.swap(false, Ordering::Relaxed) {
                    event.player.gamemode.store(GameMode::Spectator);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _packets) = bedrock_rider(&server, &world, "Notch").await?;
    player.get_entity().set_pos(Vector3::new(8.5, 64.0, 6.5));
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let listener = Arc::new(ChangeMode(AtomicBool::new(true)));
    server
        .plugin_manager
        .register_blocking::<BlockPlaceEvent, _>(listener.clone(), EventPriority::Normal, None);
    let offhand = ItemStack::new(2, &Item::DIRT);
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::MINECART));
    player
        .inventory()
        .set_stack_in_hand(pumpkin_util::Hand::Left, offhand.clone());

    for (expected_block, expected_count) in [(&Block::AIR, 2), (&Block::DIRT, 1)] {
        let mut packet = super::boat_vehicle_tests::bedrock_use_item_transaction(40, &offhand, 0);
        let TransactionData::UseItem(data) = &mut packet.transaction_data else {
            return Err("Missing block transaction".into());
        };
        data.hand = HandSlot::Offhand;
        let (finished, done) = tokio::sync::oneshot::channel();
        let actor = player.clone();
        let thread = std::thread::spawn(move || {
            if let Some(client) = actor.client.bedrock() {
                client.handle_inventory_action(
                    &actor,
                    packet,
                    &mut crate::world::PacketRegions::default(),
                );
            }
            let _ = finished.send(());
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), done).await??;
        thread
            .join()
            .map_err(|_| "Bedrock placement worker panicked")?;
        assert_eq!(world.get_block(&BlockPos::new(8, 64, 8)), expected_block);
        assert_eq!(
            player.inventory().off_hand_item().item_count,
            expected_count
        );
        if expected_count == 2 {
            assert!(!listener.0.load(Ordering::Relaxed));
            assert_eq!(player.gamemode.load(), GameMode::Spectator);
            player.gamemode.store(GameMode::Survival);
        }
    }
    let client = player.client.bedrock().ok_or("Missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "One tracked player exercises invalid hits, punch timing, pot feedback and legacy prediction."
)]
async fn java_vehicle_block_hit_and_swing_feedback_follow_the_origin_protocol() -> TestResult {
    use crate::{
        block::entities::decorated_pot::DecoratedPotBlockEntity,
        plugin::api::events::player::player_interact_event::{InteractAction, PlayerInteractEvent},
    };
    use pumpkin_data::{
        data_component_impl::{InteractAnimationImpl, SwingAnimationImpl, SwingAnimationType},
        item::Item,
        item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_protocol::java::{
        client::play::CSwingArm,
        server::play::{SSwingArm, SUseItemOn},
    };
    use pumpkin_util::{math::position::BlockPos, version::JavaMinecraftVersion};
    use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
    use std::{num::NonZeroU8, sync::atomic::AtomicUsize};

    #[derive(Default)]
    struct UseFeedback {
        swings: Mutex<Vec<(i32, i32, i32)>>,
        block_interactions: AtomicUsize,
    }
    impl EventRwHandler<PacketSentEvent> for UseFeedback {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSwingArm::to_id(CURRENT_MC_VERSION) {
                    assert_eq!(event.player.gameprofile.name, "jeb_");
                    let mut payload = event.payload.as_ref();
                    assert!(payload.get_var_int().is_ok());
                    if let (Ok(hand), Ok(animation), Ok(duration)) = (
                        payload.get_var_int(),
                        payload.get_var_int(),
                        payload.get_var_int(),
                    ) {
                        self.swings
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((hand.0, animation.0, duration.0));
                    }
                    assert!(payload.is_empty());
                }
            })
        }
    }
    impl EventRwHandler<PlayerInteractEvent> for UseFeedback {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.action == InteractAction::RightClickBlock {
                    self.block_interactions.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (placer, _placer_peer) = java_rider(&server, &world, "Notch")?;
    let (watcher, _watcher_peer) = java_rider(&server, &world, "jeb_")?;
    let client = placer.client.java().ok_or("Java placer")?;
    let watcher_client = watcher.client.java().ok_or("Java watcher")?;
    client.player.store(Arc::new(Some(placer.clone())));
    watcher_client.player.store(Arc::new(Some(watcher.clone())));
    placer.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    watcher.get_entity().set_pos(Vector3::new(10.0, 65.0, 6.5));
    let chunk_pos = Vector2::new(0, 0);
    watcher.watched_section.store(Cylindrical::new(
        chunk_pos,
        NonZeroU8::new(3).ok_or("watch distance")?,
    ));
    watcher
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(chunk_pos);
    let rail = BlockPos::new(8, 65, 8);
    let pot_pos = BlockPos::new(9, 65, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 65, 8, Block::RAIL.default_state.id);
    chunk.set_block_absolute_y(9, 65, 8, Block::DECORATED_POT.default_state.id);
    world.level.loaded_chunks.insert(chunk_pos, chunk);
    let pot = Arc::new(DecoratedPotBlockEntity::new(pot_pos));
    world.add_block_entity(pot.clone());
    let tracked: Arc<dyn EntityBase> = placer.clone();
    world.entity_tracker.add_entity(&tracked, &world);

    let feedback = Arc::new(UseFeedback::default());
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(feedback.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(feedback.clone(), EventPriority::Normal, None);
    let take_swings = || {
        std::mem::take(
            &mut *feedback
                .swings
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    };
    let click = |sequence, position, cursor_pos| {
        client.handle_use_item_on(
            &placer,
            &SUseItemOn {
                hand: 0.into(),
                position,
                face: 1.into(),
                cursor_pos,
                inside_block: false,
                is_against_world_border: false,
                sequence: pumpkin_protocol::VarInt(sequence),
            },
            &server,
        )
    };
    let mut cart = ItemStack::new(1, &Item::MINECART);
    cart.set_data_component(SwingAnimationImpl {
        animation_type: SwingAnimationType::Whack,
        duration: 7,
    });
    placer.inventory().set_held_item(cart.clone());
    click(1, rail, Vector3::new(0.5, 2.0, 0.5))?;
    assert_eq!(feedback.block_interactions.load(Ordering::Relaxed), 0);
    assert_eq!(placer.inventory().held_item().uid, cart.uid);
    assert_eq!(
        placer.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id)),
        0
    );

    let swing = SSwingArm { hand: 0.into() };
    client.handle_swing_arm(&server, &placer, &swing);
    java_writer_fence(watcher_client).await?;
    assert_eq!(take_swings(), [(0, 1, 7)]);
    placer.tick_counter.store(1, Ordering::Relaxed);
    placer.last_attacked_ticks.store(1, Ordering::Relaxed);
    let center = Vector3::new(0.5, 0.5, 0.5);
    click(2, rail, center)?;
    assert!(placer.inventory().held_item().is_empty());
    assert_eq!(placer.last_attacked_ticks.load(Ordering::Relaxed), 1);
    java_writer_fence(watcher_client).await?;
    assert!(take_swings().is_empty());

    placer.tick_counter.store(20, Ordering::Relaxed);
    placer.last_attacked_ticks.store(20, Ordering::Relaxed);
    let mut boat = ItemStack::new(1, &Item::OAK_BOAT);
    boat.set_data_component(InteractAnimationImpl {
        animation_type: SwingAnimationType::Stab,
        duration: 9,
    });
    placer.inventory().set_held_item(boat);
    click(3, pot_pos, center)?;
    assert!(
        pot.get_item()
            .is_some_and(|stack| stack.item == &Item::OAK_BOAT)
    );
    assert!(placer.inventory().held_item().is_empty());
    java_writer_fence(watcher_client).await?;
    assert_eq!(take_swings(), [(0, 2, 9), (0, 2, 9)]);
    assert_eq!(placer.last_attacked_ticks.load(Ordering::Relaxed), 0);

    client.version.store(JavaMinecraftVersion::V_1_21_11);
    placer.tick_counter.store(40, Ordering::Relaxed);
    placer.last_attacked_ticks.store(20, Ordering::Relaxed);
    placer.inventory().set_held_item(cart.copy_with_count(1));
    click(4, rail, center)?;
    assert!(placer.inventory().held_item().is_empty());
    java_writer_fence(watcher_client).await?;
    assert!(take_swings().is_empty());
    assert_eq!(placer.last_attacked_ticks.load(Ordering::Relaxed), 20);
    client.handle_swing_arm(&server, &placer, &swing);
    java_writer_fence(watcher_client).await?;
    assert_eq!(take_swings(), [(0, 1, 6)]);

    for client in [client, watcher_client] {
        client.close();
        client.player.store(Arc::new(None));
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "The same connection checks vehicle completion, denial feedback, and callback revalidation."
)]
async fn java_vehicle_block_corrections_keep_their_origin_after_callbacks() -> TestResult {
    use crate::plugin::api::events::player::player_interact_event::PlayerInteractEvent;
    use pumpkin_data::{item::Item, item_stack::ItemStack, translation};
    use pumpkin_protocol::{
        java::{
            client::play::{CBlockUpdate, CKeepAlive, CSystemChatMessage},
            packet_decoder::TCPNetworkDecoder,
            server::play::SUseItemOn,
        },
        ser::NetworkReadSliceExt,
    };
    use pumpkin_util::{
        PermissionLvl,
        math::position::BlockPos,
        text::{TextComponent, color::NamedColor},
        version::JavaMinecraftVersion,
    };

    // Official Java 1.20.1 clientbound play packet IDs used by the translation observer.
    const OLD_BLOCK_UPDATE: i32 = 10;
    const OLD_KEEP_ALIVE: i32 = 35;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Interaction {
        Success,
        ItemFailure,
        Veto,
        OutsideBorder,
        SpawnProtected,
        TransferDuringInteract,
        TransferDuringVeto,
        TransferDuringLegacyCorrection,
        StateChangeDuringCorrection,
    }

    struct ReplaceCorrectionOrigin {
        rail: BlockPos,
        destination: Arc<World>,
        origin_chunk: Arc<ChunkData>,
        interaction: AtomicCell<Interaction>,
        changed: AtomicBool,
    }
    impl EventRwHandler<PlayerInteractEvent> for ReplaceCorrectionOrigin {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.clicked_pos != Some(self.rail) {
                    return;
                }
                let interaction = self.interaction.load();
                if matches!(
                    interaction,
                    Interaction::TransferDuringInteract | Interaction::TransferDuringVeto
                ) {
                    event
                        .player
                        .get_entity()
                        .set_world(self.destination.clone());
                }
                if matches!(
                    interaction,
                    Interaction::Veto
                        | Interaction::TransferDuringVeto
                        | Interaction::TransferDuringLegacyCorrection
                        | Interaction::StateChangeDuringCorrection
                ) {
                    event.cancelled = true;
                }
            })
        }
    }
    impl EventRwHandler<PacketSentEvent> for ReplaceCorrectionOrigin {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id != CBlockUpdate::to_id(CURRENT_MC_VERSION)
                    || !event
                        .payload
                        .as_ref()
                        .get_block_pos(&CURRENT_MC_VERSION)
                        .is_ok_and(|pos| pos == self.rail)
                {
                    return;
                }
                match self.interaction.load() {
                    Interaction::TransferDuringLegacyCorrection => {
                        event.cancelled = true;
                        event
                            .extra_packets
                            .push((OLD_BLOCK_UPDATE, event.payload.clone()));
                        event
                            .extra_packets
                            .push((OLD_KEEP_ALIVE, 904i64.to_be_bytes().to_vec().into()));
                        event
                            .player
                            .get_entity()
                            .set_world(self.destination.clone());
                    }
                    Interaction::StateChangeDuringCorrection
                        if !self.changed.swap(true, Ordering::Relaxed) =>
                    {
                        self.origin_chunk.set_block_absolute_y(
                            8,
                            65,
                            8,
                            Block::GOLD_BLOCK.default_state.id,
                        );
                    }
                    _ => {}
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world_with_spawn_protection(&folder, 4).await?;
    world.level_info.rcu(|old| {
        let mut level_info = (**old).clone();
        level_info.spawn_x = 8;
        level_info.spawn_z = 8;
        level_info
    });
    let destination =
        server.create_world("feedback-replacement".to_owned(), world.dimension.clone());
    let rail = BlockPos::new(8, 65, 8);
    let above = BlockPos::new(8, 66, 8);
    let origin_chunk = ChunkData::empty_sync(0, 0);
    origin_chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), origin_chunk.clone());
    let destination_chunk = ChunkData::empty_sync(0, 0);
    destination_chunk.set_block_absolute_y(8, 65, 8, Block::STONE.default_state.id);
    destination
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), destination_chunk);

    let (player, peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    let client = player.client.java().ok_or("Java player")?;
    client.player.store(Arc::new(Some(player.clone())));
    player.permission_lvl.store(PermissionLvl::Zero);
    let listener = Arc::new(ReplaceCorrectionOrigin {
        rail,
        destination: destination.clone(),
        origin_chunk: origin_chunk.clone(),
        interaction: AtomicCell::new(Interaction::Success),
        changed: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(listener.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    for (sequence, interaction) in [
        (1, Interaction::Success),
        (2, Interaction::ItemFailure),
        (3, Interaction::Veto),
        (4, Interaction::TransferDuringInteract),
        (5, Interaction::TransferDuringVeto),
        (6, Interaction::TransferDuringLegacyCorrection),
        (7, Interaction::StateChangeDuringCorrection),
        (8, Interaction::OutsideBorder),
        (9, Interaction::SpawnProtected),
    ] {
        player.get_entity().set_world(world.clone());
        let cart = ItemStack::new(1, &Item::MINECART);
        player.inventory().set_held_item(cart.clone());
        let old_connection = interaction == Interaction::TransferDuringLegacyCorrection;
        client.version.store(if old_connection {
            JavaMinecraftVersion::V_1_20
        } else {
            CURRENT_MC_VERSION
        });
        let initial_state = if interaction == Interaction::ItemFailure {
            Block::STONE.default_state.id
        } else {
            Block::RAIL.default_state.id
        };
        origin_chunk.set_block_absolute_y(8, 65, 8, initial_state);
        if interaction == Interaction::OutsideBorder {
            world
                .worldborder
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .set_diameter(&world, 3.0, None);
        }
        let protected = interaction == Interaction::SpawnProtected;
        if protected {
            server
                .data
                .operator_config
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .ops
                .push(pumpkin_config::op::Op::new(
                    uuid::Uuid::nil(),
                    "jeb_".into(),
                    PermissionLvl::Two,
                    false,
                ));
        }
        listener.interaction.store(interaction);
        client.handle_use_item_on(
            &player,
            &SUseItemOn {
                hand: 0.into(),
                position: rail,
                face: 1.into(),
                cursor_pos: Vector3::new(0.5, 0.5, 0.5),
                inside_block: false,
                is_against_world_border: false,
                sequence: pumpkin_protocol::VarInt(sequence),
            },
            &server,
        )?;
        if interaction == Interaction::Success {
            assert!(player.inventory().get_slot(0).is_empty());
        } else {
            assert_eq!(player.inventory().get_slot(0).uid, cart.uid);
        }
        let transferred = matches!(
            interaction,
            Interaction::TransferDuringInteract
                | Interaction::TransferDuringVeto
                | Interaction::TransferDuringLegacyCorrection
        );
        let expected_world = if transferred { &destination } else { &world };
        assert!(client.try_send_packet(&CKeepAlive::new(i64::from(sequence))));
        let (updates, overlays, old_keep_alives) =
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let mut overlays = Vec::new();
                let mut updates = Vec::new();
                let mut old_keep_alives = Vec::new();
                loop {
                    let packet = decoder.get_raw_packet().await?;
                    let mut payload = packet.payload.as_ref();
                    if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                        assert_eq!(payload.get_i64_be()?, i64::from(sequence));
                        return Ok::<_, Box<dyn std::error::Error>>((
                            updates,
                            overlays,
                            old_keep_alives,
                        ));
                    }
                    if packet.id == CBlockUpdate::to_id(CURRENT_MC_VERSION)
                        || (old_connection && packet.id == OLD_BLOCK_UPDATE)
                    {
                        updates.push((
                            payload.get_block_pos(&CURRENT_MC_VERSION)?,
                            payload.get_var_int()?.0,
                        ));
                    } else if packet.id == CSystemChatMessage::to_id(CURRENT_MC_VERSION) {
                        overlays.push((
                            payload.get_component(&CURRENT_MC_VERSION)?,
                            payload.get_bool()?,
                        ));
                    } else if old_connection && packet.id == OLD_KEEP_ALIVE {
                        old_keep_alives.push(payload.get_i64_be()?);
                    }
                }
            })
            .await??;
        assert!(Arc::ptr_eq(expected_world, &player.world()));
        if transferred {
            assert!(updates.is_empty());
        } else {
            let final_state = if interaction == Interaction::StateChangeDuringCorrection {
                Block::GOLD_BLOCK.default_state.id
            } else {
                initial_state
            };
            assert_eq!(
                updates,
                [
                    (rail, i32::from(final_state.as_u16())),
                    (above, i32::from(Block::AIR.default_state.id.as_u16())),
                ],
            );
        }
        if protected {
            assert_eq!(
                overlays,
                [(
                    TextComponent::translate(
                        translation::java::BUILD_SPAWN_PROTECTION,
                        [TextComponent::text("8, 65, 8")],
                    )
                    .color_named(NamedColor::Red),
                    true,
                )],
            );
        } else {
            assert!(overlays.is_empty());
        }
        if old_connection {
            assert_eq!(old_keep_alives, [904]);
        } else {
            assert!(old_keep_alives.is_empty());
        }
    }

    client.close();
    client.player.store(Arc::new(None));
    destination.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "One equipment fixture compares veto, component eligibility and the authoritative swap."
)]
async fn bedrock_equippable_minecart_waits_for_veto_and_commits_one_item() -> TestResult {
    use crate::plugin::api::events::player::player_interact_event::{
        InteractAction, PlayerInteractEvent,
    };
    use pumpkin_data::{
        data_component_impl::{
            EquipmentSlot, EquippableImpl, IDSet, MaxStackSizeImpl, UseCooldownImpl,
        },
        item::Item,
        item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_protocol::bedrock::{
        network_item::NetworkItemDescriptor, server::inventory_transaction::InventoryAction,
    };

    struct VetoCartEquip(AtomicBool);
    impl EventRwHandler<PlayerInteractEvent> for VetoCartEquip {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.action == InteractAction::RightClickAir {
                    event.cancelled = self.0.load(Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _packets) = bedrock_rider(&server, &world, "jeb_").await?;
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    let inventory = player.inventory();
    let equipment_slot = inventory
        .equipment_slot_index(&EquipmentSlot::HEAD)
        .ok_or("head slot")?;
    let untouched = ItemStack::new(1, &Item::STONE);
    inventory.set_slot(1, untouched.clone());
    let group = "exercise:cart_equip";
    let mut cart = ItemStack::new(2, &Item::MINECART);
    cart.set_data_component(MaxStackSizeImpl { size: 2 });
    cart.set_data_component(UseCooldownImpl {
        seconds: 1.0,
        cooldown_group: Some(group.to_owned()),
    });
    let mut data = NbtCompound::new();
    data.put_string("slot", "head".to_owned());
    let equippable = EquippableImpl::read_data(&NbtTag::Compound(data)).ok_or("equippable cart")?;
    let veto = Arc::new(VetoCartEquip(AtomicBool::new(true)));
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(veto.clone(), EventPriority::Normal, None);

    let send = |stack: &ItemStack| {
        inventory.set_held_item(stack.clone());
        let mut packet = super::boat_vehicle_tests::bedrock_use_item_transaction(0, stack, 1);
        packet.actions.push(InventoryAction {
            source_type: 0,
            window_id: Some(0),
            source_flags: None,
            inventory_slot: 1,
            old_item: NetworkItemDescriptor::from(&untouched),
            new_item: NetworkItemDescriptor::from(ItemStack::EMPTY),
        });
        client.handle_inventory_action(
            &player,
            packet,
            &mut crate::world::PacketRegions::default(),
        );
    };
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id));
    let assert_unchanged = || {
        assert_eq!(inventory.held_item().item_count, 2);
        assert_eq!(inventory.get_slot(1).uid, untouched.uid);
        assert!(inventory.get_slot(equipment_slot).is_empty());
        assert_eq!(uses(), 0);
        assert!(!player.is_on_cooldown(group));
    };

    cart.set_data_component(equippable.clone());
    send(&cart);
    assert_unchanged();
    veto.0.store(false, Ordering::Relaxed);
    cart.set_data_component(EquippableImpl {
        swappable: false,
        ..equippable.clone()
    });
    send(&cart);
    assert_unchanged();
    cart.set_data_component(EquippableImpl {
        allowed_entities: Some(IDSet::IDs(std::borrow::Cow::Owned(vec![&EntityType::PIG]))),
        ..equippable.clone()
    });
    send(&cart);
    assert_unchanged();

    cart.set_data_component(equippable);
    send(&cart);
    assert_eq!(inventory.held_item().item_count, 1);
    assert_eq!(inventory.get_slot(1).uid, untouched.uid);
    let equipped = inventory.get_slot(equipment_slot);
    assert_eq!(equipped.get_item(), &Item::MINECART);
    assert_eq!(equipped.item_count, 1);
    assert_eq!(uses(), 1);
    assert!(player.is_on_cooldown(group));
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "The edition packet paths share consumption, cooldown, sounds and active hand ownership."
)]
async fn configured_minecart_air_use_completes_consumption_and_dispatches_kinetic_use() -> TestResult
{
    use pumpkin_data::{
        data_component::DataComponent,
        data_component_impl::{
            ConsumableImpl, ConsumeAnimation, ConsumeEffect, IdOr, KineticWeaponImpl,
            PotionContentsImpl, UseCooldownImpl, UseRemainderImpl,
        },
        effect::StatusEffect,
        entity::EntityStatus,
        item::Item,
        item_stack::ItemStack,
        potion::Potion,
        statistic::StatisticCategory,
    };
    use pumpkin_protocol::{
        bedrock::client::CPlaySound,
        java::{
            client::play::CEntityStatus,
            server::play::{SSetHeldItem, SUseItem},
        },
        packet::Packet,
    };
    use std::{borrow::Cow, sync::atomic::AtomicUsize};

    #[derive(Default)]
    struct ObserveCartFeedback {
        near_eat: AtomicUsize,
        near_kinetic: AtomicUsize,
        far_kinetic: AtomicUsize,
        actor_kinetic: AtomicUsize,
        actor_completion: AtomicUsize,
        observer_completion: AtomicUsize,
        starts: AtomicUsize,
        stops: AtomicUsize,
    }

    impl EventRwHandler<PacketSentEvent> for ObserveCartFeedback {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let name = event.player.gameprofile.name.as_str();
                if event.packet_id == CSoundEffect::to_id(CURRENT_MC_VERSION)
                    && let Ok(id) = event.payload.as_ref().get_var_int()
                {
                    if id.0 == Sound::EntityGenericEat as i32 + 1 && name == "deadmau5" {
                        self.near_eat.fetch_add(1, Ordering::Relaxed);
                    }
                    if id.0 == Sound::ItemSpearUse as i32 + 1 {
                        let count = match name {
                            "deadmau5" => &self.near_kinetic,
                            "Grumm" => &self.far_kinetic,
                            _ => &self.actor_kinetic,
                        };
                        count.fetch_add(1, Ordering::Relaxed);
                    }
                }
                if event.packet_id == CEntityStatus::to_id(CURRENT_MC_VERSION)
                    && event.payload.last().copied() == Some(EntityStatus::UseItemComplete as u8)
                {
                    let count = if name == "Notch" {
                        &self.actor_completion
                    } else {
                        &self.observer_completion
                    };
                    count.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    impl EventRwHandler<GenericGameEvent> for ObserveCartFeedback {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::ItemInteractStart.name() {
                    self.starts.fetch_add(1, Ordering::Relaxed);
                } else if event.event_key == GameEvent::ItemInteractFinish.name() {
                    self.stops.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (java, _peer) = java_rider(&server, &world, "Notch")?;
    let (near, _near_peer) = java_rider(&server, &world, "deadmau5")?;
    let (far, _far_peer) = java_rider(&server, &world, "Grumm")?;
    let (bedrock, mut actor_packets) = bedrock_rider(&server, &world, "jeb_").await?;
    let (observer, mut observer_packets) = bedrock_rider(&server, &world, "Dinnerbone").await?;
    java.get_entity().set_pos(CENTER);
    // Player consumption remains audible to observers even when the player is silent.
    java.get_entity().set_silent(true);
    near.get_entity().set_pos(CENTER);
    far.get_entity().set_pos(CENTER.add_raw(16.0, 0.0, 0.0));
    for player in [&java, &near, &far] {
        player
            .client
            .java()
            .ok_or("Java player")?
            .player
            .store(Arc::new(Some(player.clone())));
    }
    let java_client = java.client.java().ok_or("Java player")?;
    let bedrock_client = bedrock.client.bedrock().ok_or("Bedrock player")?;
    let feedback = Arc::new(ObserveCartFeedback::default());
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(feedback.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(feedback.clone(), EventPriority::Normal, None);

    let send = |player: &Arc<crate::entity::player::Player>, stack: &ItemStack, sequence| {
        player.inventory().set_held_item(stack.clone());
        if Arc::ptr_eq(player, &java) {
            java_client.handle_use_item(
                player,
                &SUseItem {
                    hand: 0.into(),
                    sequence,
                    yaw: 0.0,
                    pitch: -90.0,
                },
                &server,
            );
        } else {
            bedrock_client.handle_inventory_action(
                player,
                super::boat_vehicle_tests::bedrock_use_item_transaction(0, stack, 1),
                &mut crate::world::PacketRegions::default(),
            );
        }
    };
    let consumable = |duration| {
        ConsumableImpl::new(
            duration,
            ConsumeAnimation::Eat,
            Some(IdOr::Id(Sound::EntityGenericEat)),
            false,
            Cow::Borrowed(&[ConsumeEffect::ClearAllEffects]),
        )
    };
    let group = "exercise:instant_cart";
    let timed_group = "exercise:timed_cart";
    let mut instant = ItemStack::new(1, &Item::MINECART);
    instant.set_data_component(consumable(0.0));
    instant.set_data_component(UseCooldownImpl {
        seconds: 1.0,
        cooldown_group: Some(group.to_owned()),
    });
    instant.set_data_component(UseRemainderImpl {
        remainder: Some(ItemStack::new(1, &Item::STICK)),
    });
    // The explicit clear action runs after the potion component awards Speed.
    instant.set_data_component(PotionContentsImpl {
        potion_id: Some(i32::from(Potion::SWIFTNESS.id)),
        custom_color: None,
        custom_effects: vec![],
        custom_name: None,
    });
    let mut timed = ItemStack::new(1, &Item::MINECART);
    timed.set_data_component(consumable(0.5));
    timed.set_data_component(UseRemainderImpl {
        remainder: Some(ItemStack::new(1, &Item::STICK)),
    });
    timed.set_data_component(UseCooldownImpl {
        seconds: 1.0,
        cooldown_group: Some(timed_group.to_owned()),
    });
    let mut kinetic = ItemStack::new(1, &Item::MINECART);
    kinetic.set_data_component(KineticWeaponImpl {
        contact_cooldown_ticks: 10,
        delay_ticks: 0,
        dismount_conditions: None,
        knockback_conditions: None,
        damage_conditions: None,
        forward_movement: 0.0,
        damage_multiplier: 1.0,
        sound: Some(IdOr::Id(Sound::ItemSpearUse)),
        hit_sound: None,
    });

    for (edition, player) in [&java, &bedrock].into_iter().enumerate() {
        let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id));
        send(player, &instant.copy_with_count(1), 1.into());
        assert_eq!(player.inventory().held_item().get_item(), &Item::STICK);
        assert_eq!(uses(), 1);
        assert!(player.is_on_cooldown(group));
        assert!(!player.living_entity.has_effect(&StatusEffect::SPEED));

        let held = timed.copy_with_count(1);
        send(player, &held, 2.into());
        assert_eq!(player.inventory().held_item().uid, held.uid);
        assert_eq!(uses(), 1);
        let timer = &player.living_entity.item_use_time;
        assert_eq!(timer.load(Ordering::Relaxed), 10);
        for _ in 0..4 {
            player.living_entity.tick(player.as_ref(), &server);
        }
        player.start_cooldown(timed_group.to_owned(), 5);
        for _ in 0..5 {
            player.living_entity.tick(player.as_ref(), &server);
        }
        assert_eq!(timer.load(Ordering::Relaxed), 1);
        java_writer_fence(near.client.java().ok_or("Java observer")?).await?;
        java_writer_fence(java_client).await?;
        assert_eq!(feedback.near_eat.load(Ordering::Relaxed), edition * 3 + 2);
        let completions = feedback.actor_completion.load(Ordering::Relaxed);
        player.living_entity.tick(player.as_ref(), &server);
        assert_eq!(player.inventory().held_item().get_item(), &Item::STICK);
        assert_eq!(uses(), 2);
        java_writer_fence(java_client).await?;
        java_writer_fence(near.client.java().ok_or("Java observer")?).await?;
        assert_eq!(
            feedback.actor_completion.load(Ordering::Relaxed),
            completions + usize::from(edition == 0)
        );
        assert_eq!(feedback.observer_completion.load(Ordering::Relaxed), 0);
        let duration = player
            .item_cooldowns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(timed_group)
            .map(|cooldown| cooldown.duration);
        assert_eq!(duration, Some(20));

        let held = kinetic.copy_with_count(1);
        let starts = feedback.starts.load(Ordering::Relaxed);
        let stops = feedback.stops.load(Ordering::Relaxed);
        send(player, &held, 3.into());
        assert_eq!(timer.load(Ordering::Relaxed), held.get_max_use_time());
        player.living_entity.tick(player.as_ref(), &server);
        send(player, &held, 4.into());
        assert_eq!(timer.load(Ordering::Relaxed), held.get_max_use_time() - 1);
        for viewer in [&java, &near, &far] {
            java_writer_fence(viewer.client.java().ok_or("Java viewer")?).await?;
        }
        assert_eq!(
            feedback.near_kinetic.load(Ordering::Relaxed),
            edition * 2 + 1
        );
        assert_eq!(feedback.far_kinetic.load(Ordering::Relaxed), 0);
        // Notch is the initiator in Java and a nearby observer of the Bedrock use.
        assert_eq!(feedback.actor_kinetic.load(Ordering::Relaxed), edition);
        assert_eq!(feedback.starts.load(Ordering::Relaxed), starts + 1);
        let replacement = held.copy_with_count(1);
        player.inventory().set_held_item(replacement);
        player.living_entity.tick(player.as_ref(), &server);
        assert_eq!(timer.load(Ordering::Relaxed), 0);
        assert_eq!(feedback.stops.load(Ordering::Relaxed), stops + 1);
        assert_eq!(uses(), 2);

        let mut silent = kinetic.copy_with_count(1);
        silent.remove_data_component(DataComponent::UseEffects);
        send(player, &silent, 5.into());
        assert!(timer.load(Ordering::Relaxed) > 0);
        if edition == 0 {
            let untouched = ItemStack::new(1, &Item::STICK);
            player.inventory().set_slot(1, untouched);
            java_client.handle_set_held_item(&server, player, &SSetHeldItem { slot: 1 });
            assert_eq!(player.inventory().get_slot(0).uid, silent.uid);
        } else {
            player.living_entity.clear_active_hand();
        }
        assert_eq!(timer.load(Ordering::Relaxed), 0);
        assert_eq!(feedback.starts.load(Ordering::Relaxed), starts + 1);
        assert_eq!(feedback.stops.load(Ordering::Relaxed), stops + 1);
    }

    let sounds = |packets: &mut BedrockQueue| {
        let mut count = 0;
        while let Ok(packet) = packets.try_recv() {
            if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && i32::from(id) == CPlaySound::PACKET_ID
                && payload
                    .as_ref()
                    .get_str()
                    .is_ok_and(|name| name.as_ref() == "item.spear.use")
            {
                count += 1;
            }
        }
        count
    };
    assert_eq!(sounds(&mut observer_packets), 4);
    assert_eq!(sounds(&mut actor_packets), 2);
    for player in [&bedrock, &observer] {
        let client = player.client.bedrock().ok_or("Bedrock player")?;
        client.clear_player();
        client.close().await;
    }
    for player in [&java, &near, &far] {
        let client = player.client.java().ok_or("Java player")?;
        client.close();
        client.player.store(Arc::new(None));
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_cart_tick_does_not_decrement_reentrant_replacement_use() -> TestResult {
    use crate::{
        entity::player::Player,
        item::items::cart_air_use::{CartAirUseResult, use_cart_in_air},
    };
    use pumpkin_data::{
        data_component_impl::{ConsumableImpl, ConsumeAnimation, IdOr},
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_util::Hand;
    use std::borrow::Cow;

    struct ReplaceUse {
        actor: Arc<Player>,
        stack: ItemStack,
        pending: AtomicBool,
    }

    impl EventRwHandler<PacketSentEvent> for ReplaceUse {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.player.gameprofile.name == "deadmau5"
                    && event.packet_id == CSoundEffect::to_id(CURRENT_MC_VERSION)
                    && event
                        .payload
                        .as_ref()
                        .get_var_int()
                        .is_ok_and(|id| id.0 == Sound::EntityGenericEat as i32 + 1)
                    && self.pending.swap(false, Ordering::Relaxed)
                {
                    let actor = &self.actor;
                    actor.living_entity.clear_active_hand();
                    actor.inventory().set_slot(0, self.stack.clone());
                    let result =
                        use_cart_in_air(actor, Hand::Right, 0, &self.stack, &actor.world());
                    assert!(result == CartAirUseResult::Use);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (actor, _actor_peer) = java_rider(&server, &world, "Notch")?;
    let (observer, _observer_peer) = java_rider(&server, &world, "deadmau5")?;
    actor.get_entity().set_pos(CENTER);
    observer.get_entity().set_pos(CENTER);
    let observer_client = observer.client.java().ok_or("Java observer")?;
    observer_client
        .player
        .store(Arc::new(Some(observer.clone())));

    let mut stack = ItemStack::new(1, &Item::MINECART);
    let consumable = |seconds| {
        ConsumableImpl::new(
            seconds,
            ConsumeAnimation::Eat,
            Some(IdOr::Id(Sound::EntityGenericEat)),
            false,
            Cow::Borrowed(&[]),
        )
    };
    stack.set_data_component(consumable(0.5));
    actor.inventory().set_slot(0, stack.clone());
    assert!(use_cart_in_air(&actor, Hand::Right, 0, &stack, &world) == CartAirUseResult::Use);
    // Reuse the physical stack and give the replacement the same duration
    // as the old action has left. Only the revision distinguishes the timers.
    let mut replacement = stack.clone();
    replacement.set_data_component(consumable(0.2));
    let restart = Arc::new(ReplaceUse {
        actor: actor.clone(),
        stack: replacement.clone(),
        pending: AtomicBool::new(true),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(restart.clone(), EventPriority::Normal, None);
    for _ in 0..6 {
        actor.living_entity.tick(actor.as_ref(), &server);
    }
    let timer = &actor.living_entity.item_use_time;
    assert_eq!(timer.load(Ordering::Relaxed), 4);
    java_writer_fence(observer_client).await?;
    assert!(restart.pending.load(Ordering::Relaxed));
    actor.living_entity.tick(actor.as_ref(), &server);
    java_writer_fence(observer_client).await?;
    assert!(!restart.pending.load(Ordering::Relaxed));
    assert_eq!(timer.load(Ordering::Relaxed), 4);
    assert_eq!(actor.inventory().held_item().uid, stack.uid);
    assert!(actor.inventory().held_item().are_equal(&replacement));

    observer_client.close();
    observer_client.player.store(Arc::new(None));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "The two use ticks share their target setup, source, and advancement listener."
)]
async fn configured_cart_kinetic_contacts_use_default_range_and_preserve_the_physical_source()
-> TestResult {
    use crate::{
        entity::player::Player, plugin::api::events::entity::entity_damage::EntityDamageEvent,
    };
    use pumpkin_data::{
        Advancement,
        attributes::Attributes,
        data_component_impl::{
            AttackRangeImpl, KineticConditionImpl, KineticWeaponImpl, MaxDamageImpl, WeaponImpl,
        },
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_protocol::java::server::play::SUseItem;

    struct SelectOtherSlotOnContact {
        player: Arc<Player>,
        target_id: i32,
    }

    impl EventRwHandler<EntityDamageEvent> for SelectOtherSlotOnContact {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityDamageEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_id == self.target_id && event.damage_type == DamageType::SPEAR {
                    self.player.inventory().set_selected_slot(1);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(Vector3::new(8.5, 64.0, 6.5));
    player
        .living_entity
        .set_attribute_base(&Attributes::ENTITY_INTERACTION_RANGE, 2.5);
    let spawn_pig = |x, z| {
        let pig = PigEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 65.0, z),
            &EntityType::PIG,
        ));
        world.spawn_entity(pig.clone());
        pig
    };
    let targets = [7.6, 8.0, 8.4, 8.8].map(|z| spawn_pig(8.5, z));
    let far_target = spawn_pig(8.5, 9.7);
    let side_target = spawn_pig(9.05, 8.5);
    let health = |pig: &PigEntity| pig.mob_entity.living_entity.health.load();
    let initial_health = health(far_target.as_ref());
    let advancement = Advancement::ADVENTURE_SPEAR_MANY_MOBS;
    let progress = || {
        player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    let advancement_started_done = {
        let mut initial_progress = progress();
        initial_progress.set_player(&player);
        initial_progress
            .progress
            .get_mut_or_start_progress(advancement);
        initial_progress.register_listeners(advancement);
        initial_progress
            .progress
            .get_mut_or_start_progress(advancement)
            .is_done()
    };
    assert!(!advancement_started_done);
    let has_advancement = || {
        progress()
            .progress
            .get_mut_or_start_progress(advancement)
            .is_done()
    };
    server
        .plugin_manager
        .register_blocking::<EntityDamageEvent, _>(
            Arc::new(SelectOtherSlotOnContact {
                player: player.clone(),
                target_id: far_target.get_entity().entity_id,
            }),
            EventPriority::Normal,
            None,
        );

    let mut cart = ItemStack::new(1, &Item::MINECART);
    cart.set_data_component(KineticWeaponImpl {
        contact_cooldown_ticks: 10,
        delay_ticks: 0,
        dismount_conditions: None,
        knockback_conditions: None,
        damage_conditions: Some(KineticConditionImpl {
            max_duration_ticks: 20,
            min_speed: 0.0,
            min_relative_speed: 0.0,
        }),
        forward_movement: 0.0,
        damage_multiplier: 1.0,
        sound: None,
        hit_sound: None,
    });
    cart.set_data_component(MaxDamageImpl { max_damage: 32 });
    cart.set_data_component(WeaponImpl {
        item_damage_per_attack: 1,
        disable_blocking_for_seconds: 0.0,
    });
    assert!(cart.get_data_component::<AttackRangeImpl>().is_none());
    let source_uid = cart.uid;
    let sword = ItemStack::new(1, &Item::IRON_SWORD);
    let sword_uid = sword.uid;
    let inventory = player.inventory();
    inventory.set_slot(0, cart);
    inventory.set_slot(1, sword);
    player.client.java().ok_or("Java player")?.handle_use_item(
        &player,
        &SUseItem {
            hand: 0.into(),
            sequence: 1.into(),
            yaw: 0.0,
            pitch: 0.0,
        },
        &server,
    );

    player.living_entity.tick(player.as_ref(), &server);
    assert!(targets.iter().all(|target| health(target) < initial_health));
    assert_eq!(inventory.get_slot(0).get_damage(), 4);
    assert_eq!(health(far_target.as_ref()), initial_health);
    assert_eq!(health(side_target.as_ref()), initial_health);
    assert!(!has_advancement());

    far_target
        .get_entity()
        .set_pos(Vector3::new(8.5, 65.0, 9.0));
    player.living_entity.tick(player.as_ref(), &server);
    assert!(health(far_target.as_ref()) < initial_health);
    assert_eq!(inventory.get_slot(0).uid, source_uid);
    assert_eq!(inventory.get_slot(0).get_damage(), 5);
    assert_eq!(inventory.held_item().uid, sword_uid);
    assert_eq!(inventory.held_item().get_damage(), 0);
    assert!(has_advancement());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_cart_air_equipment_uses_packet_rotation_and_resets_attack() -> TestResult {
    use pumpkin_data::{
        data_component_impl::{EquipmentSlot, EquippableImpl},
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_protocol::java::server::play::SUseItem;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (placer, _peer) = java_rider(&server, &world, "Notch")?;
    placer.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    placer.get_entity().set_rotation(0.0, 0.0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    let mut data = NbtCompound::new();
    data.put_string("slot", "head".to_owned());
    let mut cart = ItemStack::new(1, &Item::MINECART);
    cart.set_data_component(
        EquippableImpl::read_data(&NbtTag::Compound(data)).ok_or("equippable cart")?,
    );
    placer.inventory().set_held_item(cart);
    placer.last_attacked_ticks.store(20, Ordering::Relaxed);
    placer.client.java().ok_or("Java placer")?.handle_use_item(
        &placer,
        &SUseItem {
            hand: 0.into(),
            sequence: 1.into(),
            yaw: 450.0,
            pitch: -485.0,
        },
        &server,
    );
    assert_eq!(placer.rotation(), (90.0, -90.0));
    let inventory = placer.inventory();
    let head = inventory
        .equipment_slot_index(&EquipmentSlot::HEAD)
        .ok_or("head slot")?;
    assert_eq!(inventory.get_slot(head).get_item(), &Item::MINECART);
    assert!(inventory.held_item().is_empty());
    assert_eq!(placer.last_attacked_ticks.load(Ordering::Relaxed), 0);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_cart_completion_keeps_earned_items_after_world_transfer() -> TestResult {
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
    use pumpkin_data::{
        data_component_impl::{ConsumableImpl, ConsumeAnimation, IdOr, UseRemainderImpl},
        item::Item,
        item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_protocol::java::server::play::SUseItem;
    use std::{borrow::Cow, sync::atomic::AtomicUsize};

    struct TransferDuringConsumption(Arc<World>);
    impl EventRwHandler<PlayerStatisticIncrementEvent> for TransferDuringConsumption {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.player.get_entity().world.store(self.0.clone());
            })
        }
    }
    #[derive(Default)]
    struct DestinationEvents(AtomicUsize);
    impl EventRwHandler<GenericGameEvent> for DestinationEvents {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::Eat.name()
                    || event.event_key == GameEvent::ItemInteractFinish.name()
                {
                    self.0.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    let origin_folder = tempfile::tempdir()?;
    let destination_folder = tempfile::tempdir()?;
    let (server, origin) = vehicle_world(&origin_folder).await?;
    let (destination_server, destination) = vehicle_world(&destination_folder).await?;
    let (player, _peer) = java_rider(&server, &origin, "Notch")?;
    let events = Arc::new(DestinationEvents::default());
    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            Arc::new(TransferDuringConsumption(destination.clone())),
            EventPriority::Normal,
            None,
        );
    destination_server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(events.clone(), EventPriority::Normal, None);
    let mut cart = ItemStack::new(1, &Item::MINECART);
    cart.set_data_component(ConsumableImpl::new(
        0.05,
        ConsumeAnimation::Eat,
        Some(IdOr::Id(Sound::EntityGenericEat)),
        false,
        Cow::Borrowed(&[]),
    ));
    cart.set_data_component(UseRemainderImpl {
        remainder: Some(ItemStack::new(1, &Item::STICK)),
    });
    player.inventory().set_held_item(cart);
    player.client.java().ok_or("Java player")?.handle_use_item(
        &player,
        &SUseItem {
            hand: 0.into(),
            sequence: 1.into(),
            yaw: 0.0,
            pitch: 0.0,
        },
        &server,
    );
    assert_eq!(
        player.living_entity.item_use_time.load(Ordering::Relaxed),
        1
    );
    player.living_entity.tick(player.as_ref(), &server);
    assert!(Arc::ptr_eq(&player.world(), &destination));
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id)),
        1
    );
    assert_eq!(player.inventory().held_item().get_item(), &Item::STICK);
    assert_eq!(events.0.load(Ordering::Relaxed), 0);
    origin.level.shutdown().await;
    destination.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_teleport_respects_a_reentrant_exit_listener() -> TestResult {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

    use pumpkin_data::entity::EntityType;

    use crate::{
        entity::{player::Player, vehicle::boat::BoatEntity},
        plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            api::events::vehicle::vehicle_exit::VehicleExitEvent,
        },
    };

    struct TeleportOnExit {
        player: std::sync::Weak<Player>,
        cancelled: AtomicBool,
        calls: AtomicUsize,
    }

    impl EventRwHandler<VehicleExitEvent> for TeleportOnExit {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut VehicleExitEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.calls.fetch_add(1, Relaxed) == 0
                    && let Some(player) = self.player.upgrade()
                {
                    player.request_teleport(CENTER.add_raw(4.0, 0.0, 0.0), 0.0, 0.0);
                }
                event.cancelled = self.cancelled.load(Relaxed);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _packets) = bedrock_rider(&server, &world, "Rider").await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let rider = player.get_entity();
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), player.clone())
    );
    assert_mounted(boat.get_entity(), rider);
    let seated = rider.pos.load();
    let generation = player.teleport_id_count.load(Relaxed);
    let listener = Arc::new(TeleportOnExit {
        player: Arc::downgrade(&player),
        cancelled: AtomicBool::new(true),
        calls: AtomicUsize::new(0),
    });
    server
        .plugin_manager
        .register_blocking::<VehicleExitEvent, _>(listener.clone(), EventPriority::Normal, None);

    let target = CENTER.add_raw(8.0, 0.0, 0.0);
    player.request_teleport(target, 0.0, 0.0);
    assert_eq!(listener.calls.swap(0, Relaxed), 1);
    assert_mounted(boat.get_entity(), rider);
    assert_eq!(rider.pos.load(), seated);
    assert_eq!(player.teleport_id_count.load(Relaxed), generation);

    listener.cancelled.store(false, Relaxed);
    player.request_teleport(target, 0.0, 0.0);
    assert_eq!(listener.calls.load(Relaxed), 1);
    assert!(!boat.get_entity().has_passenger(rider.entity_id));
    assert!(!rider.has_vehicle());
    assert_eq!(rider.pos.load(), target);
    assert_eq!(
        player.teleport_id_count.load(Relaxed),
        generation.wrapping_add(1)
    );

    world.remove_player(&player, false).await;
    player
        .client
        .bedrock()
        .ok_or("Bedrock player")?
        .clear_player();
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn camel_riding_checks_distinguish_player_interaction_from_general_attachment() -> TestResult
{
    use crate::entity::passive::camel::CamelEntity;
    use pumpkin_data::{entity::EntityType, item_stack::ItemStack};
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    for kind in [&EntityType::CAMEL, &EntityType::CAMEL_HUSK] {
        let camel = CamelEntity::new(crate::entity::Entity::new(world.clone(), CENTER, kind));
        world.spawn_entity(camel.clone());
        let mount = camel.get_entity();
        for index in 0..4 {
            if index == 2 {
                assert!(!camel.interact(&player, &mut ItemStack::EMPTY.clone()));
                assert!(!player.get_entity().has_vehicle());
            }
            let rider = crate::entity::passive::pig::PigEntity::new(crate::entity::Entity::new(
                world.clone(),
                CENTER,
                &EntityType::PIG,
            ));
            let accepted = mount.add_passenger(camel.clone(), rider.clone());
            assert_eq!(accepted, index < 3);
            assert_eq!(rider.get_entity().has_vehicle(), accepted);
            assert_eq!(mount.has_passenger(rider.get_entity().entity_id), accepted);
        }
    }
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
    let (bedrock, _packets) = bedrock_rider(&server, &world, "BedrockRider").await?;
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
async fn animal_mount_rechecks_age_and_the_camel_interaction_limit() -> TestResult {
    use crate::entity::{
        ageable::AgeableMob,
        passive::{camel::CamelEntity, horse::HorseEntity},
    };
    use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;
    use pumpkin_data::item_stack::ItemStack;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    player.get_entity().set_pos(CENTER);
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    assert!(world.spawn_entity(horse.clone()));
    reject_changed_animal_mount(&server, &player, &horse, |horse, _| horse.set_baby(true));
    assert!(horse.is_baby());

    let camel: Arc<dyn EntityBase> =
        CamelEntity::new(Entity::new(world.clone(), CENTER, &EntityType::CAMEL));
    assert!(world.spawn_entity(camel.clone()));
    let first = mount_pig(&world, &camel);
    let competitor = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(competitor.clone()));
    let rider = player.get_entity();
    rider.set_pose(EntityPose::Crouching);
    let listener = Arc::new(FillLastSeat {
        vehicle: camel.clone(),
        competitor: competitor.clone(),
        original: rider.entity_id,
    });
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(listener.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<EntityPoseChangeEvent, _>(listener, EventPriority::Normal, None);

    assert!(camel.interact(&player, &mut ItemStack::EMPTY.clone()));
    assert_mounted(camel.get_entity(), first.get_entity());
    assert_mounted(camel.get_entity(), competitor.get_entity());
    assert!(!camel.get_entity().has_passenger(rider.entity_id));
    assert!(!rider.has_vehicle());
    assert_eq!(rider.pose.load(), EntityPose::Crouching);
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
    let (player, _packets) = bedrock_rider(&server, &world, "Rider").await?;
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
async fn vehicle_rotation_cancelled_by_legacy_writer_allows_movement() -> TestResult {
    use pumpkin_protocol::{
        ServerPacket,
        java::{
            client::play::{CKeepAlive, CPlayerPosition},
            packet_decoder::TCPNetworkDecoder,
        },
    };
    use pumpkin_util::version::JavaMinecraftVersion;
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (rider, peer) = java_rider(&server, &world, "Rider")?;
    let client = rider.client.java().ok_or("Missing Java client")?;
    client.player.store(Arc::new(Some(rider.clone())));
    client.version.store(JavaMinecraftVersion::V_1_20_2);
    let boat = mounted_java_boat(&world, &rider, CENTER);
    let listener = Arc::new(ObserveExitPacket {
        player: rider.gameprofile.id,
        packet_id: CPlayerPosition::to_id(CURRENT_MC_VERSION),
        action: ExitPacketAction::Cancel,
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);
    rider.force_set_rotation(45.0, 10.0);
    java_writer_fence(client).await?;
    assert!(listener.ran.load(Ordering::Relaxed));
    assert!(
        rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    assert_mounted(boat.get_entity(), rider.get_entity());
    let target = CENTER.add_raw(0.25, 0.0, 0.0);
    queue_vehicle_position(&rider, target, 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(boat.get_entity().pos.load(), target);

    // A redirect from the writer owns a new confirmation. The old rotation
    // must not clear it when its own packet is discarded.
    let destination = target.add_raw(2.0, 0.0, 0.0);
    let redirect = Arc::new(ObserveExitPacket {
        player: rider.gameprofile.id,
        packet_id: listener.packet_id,
        action: ExitPacketAction::Teleport(destination),
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(redirect.clone(), EventPriority::Normal, None);
    let before = rider.teleport_id_count.load(Ordering::Acquire);
    rider.force_set_rotation(90.0, 5.0);
    java_writer_fence(client).await?;
    assert!(redirect.ran.load(Ordering::Relaxed));
    assert_eq!(
        *rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        Some((before.wrapping_add(2).into(), destination))
    );
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let positions = outbound_packets_before_marker(&mut decoder, listener.packet_id).await?;
    assert_eq!(positions.len(), 1);
    let redirect = CPlayerPosition::read(&mut positions[0].payload.as_ref(), &CURRENT_MC_VERSION)?;
    assert_eq!(redirect.teleport_id.0, before.wrapping_add(2));
    assert_eq!(redirect.position, destination);
    client.close();
    client.player.store(Arc::new(None));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn java_ridden_horse_turns_before_discarding_the_server_impulse() -> TestResult {
    use crate::entity::passive::horse::HorseEntity;
    use pumpkin_data::statistic::{CustomStatistic, StatisticCategory};
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let (rider, _peer) = java_rider(&server, &world, "Driver")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.mob_entity.read_legacy_saddle(true);
    world.spawn_entity(horse.clone());
    let mount = horse.get_entity();
    mount.add_passenger_silently(horse.clone(), rider.clone());
    rider.get_entity().set_rotation(73.0, 22.0);
    mount.velocity.store(Vector3::new(0.5, 0.25, 0.0));
    horse.tick(horse.as_ref(), &server);
    assert_eq!((mount.yaw.load(), mount.pitch.load()), (73.0, 11.0));
    assert_eq!(mount.pos.load(), CENTER);
    assert_eq!(mount.velocity.load(), Vector3::default());
    crate::entity::ride_tick_riders(horse.as_ref());
    let players = world.players.load();
    let starts = world.capture_vehicle_rides(&players);
    mount.set_pos(CENTER.add_raw(1.5, 0.0, 0.0));
    crate::entity::ride_tick_riders(horse.as_ref());
    mount.set_pos(CENTER.add_raw(1.0, 0.0, 0.0));
    crate::entity::ride_tick_riders(horse.as_ref());
    world.record_vehicle_rides(starts);
    assert_eq!(
        rider.get_stat(
            StatisticCategory::Custom,
            CustomStatistic::HorseOneCm as i32
        ),
        100
    );
    world.level.shutdown().await;
    Ok(())
}

fn animal_input(
    mount: &Entity,
    tick: u64,
    yaw: f32,
    forward: bool,
) -> pumpkin_protocol::bedrock::server::player_auth_input::SPlayerAuthInput {
    use pumpkin_protocol::{
        bedrock::server::player_auth_input::InputData, codec::var_long::VarLong,
    };

    let mut packet = bedrock_input_at(CENTER.to_f32_lossy());
    packet.tick.0 = tick;
    packet.yaw = yaw;
    packet.head_yaw = yaw;
    packet.input_mode = 1.into();
    packet.vehicle_unique_id = Some(VarLong(i64::from(mount.entity_id)));
    packet
        .input_data
        .set(InputData::ClientPredictedVehicle as usize, true);
    packet.input_data.set(InputData::Up as usize, forward);
    packet
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_animal_input_keeps_the_newest_client_tick() -> TestResult {
    use crate::plugin::player::player_input::PlayerInputEvent;
    use pumpkin_protocol::java::server::play::SPlayerInput;

    struct NewerInput(AtomicBool);
    impl EventRwHandler<PlayerInputEvent> for NewerInput {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PlayerInputEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if !self.0.swap(true, Ordering::Relaxed)
                    && let Some(client) = event.player.client.bedrock()
                    && let Some(vehicle) = event.player.get_entity().get_vehicle()
                {
                    client.handle_player_auth_input(
                        &event.player,
                        animal_input(vehicle.get_entity(), 12, 45.0, true),
                        server,
                    );
                }
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (driver, _packets) = bedrock_rider(&server, &world, "Driver").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    let mount = pig.get_entity();
    mount.add_passenger_silently(pig.clone(), driver.clone());
    assert_mounted(mount, driver.get_entity());
    server
        .plugin_manager
        .register_blocking::<PlayerInputEvent, _>(
            Arc::new(NewerInput(AtomicBool::new(false))),
            EventPriority::Normal,
            None,
        );
    for tick in [10, 11, 12] {
        client.handle_player_auth_input(&driver, animal_input(mount, tick, 90.0, false), &server);
        assert_eq!(driver.mount_input(), Some(SPlayerInput::FORWARD));
        assert_eq!(driver.get_entity().yaw.load(), 45.0);
        assert_eq!(client.input_tick.load(Ordering::Relaxed), 12);
    }
    client.handle_player_auth_input(&driver, animal_input(mount, 13, 30.0, false), &server);
    assert_eq!(driver.mount_input(), Some(0));
    assert_eq!(driver.get_entity().yaw.load(), 30.0);
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_animal_input_stops_after_callback_remount() -> TestResult {
    use crate::plugin::player::player_input::PlayerInputEvent;
    use pumpkin_protocol::bedrock::server::player_auth_input::InputData;

    struct Remount;
    impl EventRwHandler<PlayerInputEvent> for Remount {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInputEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if let Some(vehicle) = event.player.get_entity().get_vehicle() {
                    let mount = vehicle.get_entity();
                    mount.remove_passenger_sync(event.player.entity_id());
                    mount.add_passenger_silently(vehicle.clone(), event.player.clone());
                }
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (driver, _packets) = bedrock_rider(&server, &world, "Driver").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    let mount = pig.get_entity();
    mount.add_passenger_silently(pig.clone(), driver.clone());
    server
        .plugin_manager
        .register_blocking::<PlayerInputEvent, _>(Arc::new(Remount), EventPriority::Normal, None);
    let rider = driver.get_entity();
    let revision = rider.riding_revision();
    let yaw = rider.yaw.load();
    let mut packet = animal_input(mount, 10, yaw + 90.0, true);
    packet
        .input_data
        .set(InputData::StartSprinting as usize, true);
    client.handle_player_auth_input(&driver, packet, &server);
    assert_ne!(rider.riding_revision(), revision);
    assert_mounted(mount, rider);
    assert_eq!(driver.mount_input(), None);
    assert!(!rider.is_sprinting());
    assert_eq!(rider.yaw.load(), yaw);
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dying_donkey_retires_open_mount_cargo_before_removal() -> TestResult {
    use crate::entity::{
        item::ItemEntity,
        passive::{abstract_horse::AbstractHorse, donkey::DonkeyEntity},
    };
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let (java, _peer) = java_rider(&server, &world, "HorseJava")?;
    let (bedrock, _packets) = bedrock_rider(&server, &world, "HorseBedrock").await?;
    let donkey = DonkeyEntity::new(Entity::new(world.clone(), CENTER, &EntityType::DONKEY));
    donkey.set_tamed(true);
    donkey.set_chest(true);
    donkey.create_inventory();
    let cargo = donkey.inventory();
    cargo.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    assert!(world.spawn_entity(donkey.clone()));
    let valid = |player: &crate::entity::player::Player| {
        let screen = player
            .current_screen_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        assert_ne!(handler.sync_id(), 0);
        handler.can_use(player)
    };
    for player in [&java, &bedrock] {
        player.get_entity().set_pos(CENTER);
        donkey.open_custom_inventory_screen(player);
        assert!(valid(player));
    }

    let living = donkey.get_living_entity().ok_or("missing donkey")?;
    living.set_health(0.0);
    living.on_death(DamageType::GENERIC, None, None);
    assert!(!donkey.get_entity().is_removed());
    assert!(!donkey.has_chest());
    let diamonds = world
        .entities
        .load()
        .iter()
        .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
        .filter(|item| {
            item.get_item_stack()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_item()
                == &Item::DIAMOND
        })
        .count();
    assert_eq!(diamonds, 1);
    for player in [&java, &bedrock] {
        assert!(!valid(player));
    }
    assert!(cargo.is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nautilus_mount_screen_rejects_another_world_and_zero_health() -> TestResult {
    use crate::entity::{
        mob::Mob,
        passive::{nautilus::NautilusEntity, tamable::TamableAnimal},
    };

    let folder = tempfile::tempdir()?;
    let other_folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (_other_server, other_world) = vehicle_world(&other_folder).await?;
    activate_origin_chunk(&world);
    activate_origin_chunk(&other_world);
    let (player, _peer) = java_rider(&server, &world, "NautilusViewer")?;
    player.get_entity().set_pos(CENTER);
    let mount = NautilusEntity::new(Entity::new(world.clone(), CENTER, &EntityType::NAUTILUS));
    mount.set_tame(true);
    assert!(world.spawn_entity(mount.clone()));
    assert!(mount.mob_open_custom_inventory_screen(&player));
    let screen = player
        .current_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let valid = || {
        screen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .can_use(player.as_ref())
    };
    assert!(valid());
    mount.get_entity().set_world(other_world.clone());
    assert!(!valid());
    mount.get_entity().set_world(world.clone());
    assert!(valid());
    mount
        .get_living_entity()
        .ok_or("missing nautilus")?
        .set_health(0.0);
    assert!(!mount.get_entity().is_removed());
    assert!(!valid());
    world.level.shutdown().await;
    other_world.level.shutdown().await;
    Ok(())
}

fn cargo_donkey(world: &Arc<World>) -> Arc<crate::entity::passive::donkey::DonkeyEntity> {
    use crate::entity::passive::{abstract_horse::AbstractHorse, donkey::DonkeyEntity};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;

    let donkey = DonkeyEntity::new(Entity::new(world.clone(), CENTER, &EntityType::DONKEY));
    donkey.set_tamed(true);
    donkey.set_chest(true);
    donkey.create_inventory();
    donkey
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    donkey
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_donkey_cargo_stays_in_world_on_player_disconnect() -> TestResult {
    use crate::data::player_server::ServerPlayerData;
    use crate::entity::passive::abstract_horse::AbstractHorse;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let disk = ServerPlayerData::new(
        folder.path().join("players"),
        std::time::Duration::ZERO,
        true,
    );
    let (player, _peer) = java_rider(&server, &world, "DonkeyRider")?;
    let donkey = cargo_donkey(&world);
    assert!(world.spawn_entity(donkey.clone()));
    assert!(
        donkey
            .get_entity()
            .add_passenger_forced(donkey.clone(), player.clone())
    );
    let id = player.gameprofile.id;
    let departure = disk.begin_departure(id).ok_or("already departing")?;
    player.remove().await;
    donkey
        .inventory()
        .set_stack(0, ItemStack::new(2, &Item::DIAMOND));
    disk.handle_player_leave(&player)?;
    drop(departure);
    assert!(!donkey.get_entity().is_removed());
    assert_eq!(donkey.inventory().get_stack(0).item_count, 2);
    assert!(
        disk.load_data(&id)?
            .ok_or("missing player")?
            .get_compound("RootVehicle")
            .is_none()
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_donkey_cargo_defers_chunk_retirement_until_stable() -> TestResult {
    use crate::entity::{
        ai::test_support::world as test_world, passive::abstract_horse::AbstractHorse,
    };
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let donkey = cargo_donkey(&world);
    let pos = donkey.get_entity().chunk_pos.load();
    let chunk = world.level.get_entity_chunk(pos).await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    world.spawn_entity_non_save(donkey.clone());
    let selected = std::iter::once(pos).collect();
    let (mut stale, _) = world.capture_entity_chunks(
        &world.entities.load_full(),
        &selected,
        Some(&selected),
        true,
    );
    assert_eq!(stale[&pos].len(), 1);
    donkey
        .inventory()
        .set_stack(0, ItemStack::new(2, &Item::DIAMOND));
    assert!(world.detach_saved_entities(&mut stale).is_empty());
    assert!(stale.is_empty());
    let cargo = donkey.inventory();
    assert!(cargo.update_stack(0, &mut |_| {
        let (busy, deferred) = world.capture_entity_chunks(
            &world.entities.load_full(),
            &selected,
            Some(&selected),
            true,
        );
        assert!(busy.is_empty() && deferred.contains(&pos));
        true
    }));
    world.remove_entities_in_chunks([pos]).await;
    assert!(!donkey.get_entity().is_removed());
    drop(cargo);
    world.remove_entities_in_chunks([pos]).await;
    assert!(donkey.get_entity().is_removed());
    world.level.clean_entity_chunks([pos]);
    world.level.shutdown().await;

    let reopened = test_world(&folder);
    let saved = reopened.level.get_entity_chunk(pos).await;
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("already active")?;
    let [restored] = loaded.as_slice() else {
        return Err("expected one donkey".into());
    };
    let horse = restored
        .get_mob()
        .and_then(|mob| mob.as_abstract_horse())
        .ok_or("not a mount")?;
    let stack = horse.inventory().get_stack(0);
    assert_eq!(stack.item, &Item::DIAMOND);
    assert_eq!(stack.item_count, 2);
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn donkey_keeps_chest_flag_until_cargo_and_chest_spawn() -> TestResult {
    use crate::entity::passive::{abstract_horse::AbstractHorse, donkey::DonkeyEntity};
    use crate::plugin::api::events::entity::item_spawn::ItemSpawnEvent;
    use pumpkin_data::item::Item;

    struct ObserveDrops(Arc<DonkeyEntity>, Mutex<Vec<(String, bool)>>);
    impl EventRwHandler<ItemSpawnEvent> for ObserveDrops {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut ItemSpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.1
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((event.item_name.clone(), self.0.has_chest()));
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let donkey = cargo_donkey(&world);
    assert!(world.spawn_entity(donkey.clone()));
    let listener = Arc::new(ObserveDrops(donkey.clone(), Mutex::default()));
    server
        .plugin_manager
        .register_blocking::<ItemSpawnEvent, _>(listener.clone(), EventPriority::Normal, None);
    donkey.drop_horse_inventory();
    assert!(!donkey.has_chest());
    assert_eq!(
        *listener.1.lock().unwrap_or_else(PoisonError::into_inner),
        [
            (Item::DIAMOND.registry_key.to_string(), true),
            (Item::CHEST.registry_key.to_string(), true)
        ]
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_saddle_prevents_stale_mount_disconnect() -> TestResult {
    use crate::{data::player_server::ServerPlayerData, entity::passive::horse::HorseEntity};
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let storage = || {
        ServerPlayerData::new(
            folder.path().join("players"),
            std::time::Duration::ZERO,
            true,
        )
    };
    let disk = storage();
    let (player, _peer) = java_rider(&server, &world, "HorseRider")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.mob_entity.read_legacy_saddle(true);
    assert!(world.spawn_entity(horse.clone()));
    assert!(
        horse
            .get_entity()
            .add_passenger_forced(horse.clone(), player.clone())
    );
    let id = player.gameprofile.id;
    let departure = disk.begin_departure(id).ok_or("already departing")?;
    player.remove().await;
    let saddle = horse
        .mob_entity
        .set_item_slot(&EquipmentSlot::SADDLE, ItemStack::EMPTY.clone());
    assert_eq!(saddle.item, &Item::SADDLE);
    disk.handle_player_leave(&player)?;
    drop(departure);
    drop(disk);
    assert!(!horse.get_entity().is_removed());
    assert!(horse.mob_entity.is_slot_empty(&EquipmentSlot::SADDLE));
    assert!(
        storage()
            .load_data(&id)?
            .ok_or("missing player")?
            .get_compound("RootVehicle")
            .is_none()
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_horse_armor_defers_unload_until_the_next_snapshot() -> TestResult {
    use crate::entity::{ai::test_support::world as test_world, passive::horse::HorseEntity};
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    let pos = horse.get_entity().chunk_pos.load();
    let chunk = world.level.get_entity_chunk(pos).await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    world.spawn_entity_non_save(horse.clone());
    let selected = std::iter::once(pos).collect();
    let (mut stale, _) = world.capture_entity_chunks(
        &world.entities.load_full(),
        &selected,
        Some(&selected),
        true,
    );
    assert_eq!(stale[&pos].len(), 1);
    horse.mob_entity.set_item_slot(
        &EquipmentSlot::BODY,
        ItemStack::new(1, &Item::DIAMOND_HORSE_ARMOR),
    );
    assert!(world.detach_saved_entities(&mut stale).is_empty());
    assert!(stale.is_empty());
    world.remove_entities_in_chunks([pos]).await;
    assert!(horse.get_entity().is_removed());
    world.level.clean_entity_chunks([pos]);
    world.level.shutdown().await;

    let reopened = test_world(&folder);
    let saved = reopened.level.get_entity_chunk(pos).await;
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("already active")?;
    let [restored] = loaded.as_slice() else {
        return Err("expected one horse".into());
    };
    let armor = restored
        .get_mob()
        .ok_or("missing horse")?
        .get_mob_entity()
        .set_item_slot(&EquipmentSlot::BODY, ItemStack::EMPTY.clone());
    assert_eq!(armor.item, &Item::DIAMOND_HORSE_ARMOR);
    assert_eq!(armor.item_count, 1);
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chest_installation_debits_only_the_first_live_transition() -> TestResult {
    use crate::entity::passive::{abstract_horse::AbstractHorse, donkey::DonkeyEntity};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "ChestOwner")?;
    let mut stack = ItemStack::new(3, &Item::CHEST);
    for removed in [true, false] {
        let donkey = DonkeyEntity::new(Entity::new(world.clone(), CENTER, &EntityType::DONKEY));
        donkey.set_tamed(true);
        assert!(world.spawn_entity(donkey.clone()));
        if removed {
            assert!(world.discard_entity(donkey.as_ref()));
        }
        donkey.equip_chest(&player, &mut stack);
        donkey.equip_chest(&player, &mut stack);
        assert_eq!(donkey.has_chest(), !removed);
        assert_eq!(stack.item_count, if removed { 3 } else { 2 });
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn detached_horse_cannot_drop_saved_saddle_before_chunk_write() -> TestResult {
    use crate::entity::{ai::test_support::world as test_world, passive::horse::HorseEntity};
    use pumpkin_data::data_component_impl::EquipmentSlot;
    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.mob_entity.read_legacy_saddle(true);
    world.spawn_entity_non_save(horse.clone());
    let pos = horse.get_entity().chunk_pos.load();
    let selected = std::iter::once(pos).collect();
    let (mut snapshots, _) = world.capture_entity_chunks(
        &world.entities.load_full(),
        &selected,
        Some(&selected),
        true,
    );
    assert_eq!(world.detach_saved_entities(&mut snapshots).len(), 1);
    assert!(horse.get_entity().is_removed());
    assert!(horse.mob_entity.is_slot_empty(&EquipmentSlot::SADDLE));
    let destinations = world
        .prepare_entity_destinations(&mut snapshots, &mut rustc_hash::FxHashSet::default())
        .await;
    world.save_entities_by_chunk(destinations, snapshots, &selected, true);
    let chunk = world.level.get_entity_chunk(pos).await;
    let loaded = world
        .activate_entity_chunk(&chunk)
        .ok_or("already active")?;
    let [restored] = loaded.as_slice() else {
        return Err("expected one horse".into());
    };
    assert!(
        !restored
            .get_mob()
            .ok_or("missing horse")?
            .get_mob_entity()
            .is_slot_empty(&EquipmentSlot::SADDLE)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn retired_mount_rejects_body_armor_without_debit() -> TestResult {
    use crate::entity::{mob::Mob, passive::horse::HorseEntity};
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "ArmorOwner")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    assert!(world.spawn_entity(horse.clone()));
    assert!(world.discard_entity(horse.as_ref()));
    let mut stack = ItemStack::new(1, &Item::DIAMOND_HORSE_ARMOR);
    horse.equip_body_armor(&player, &mut stack);
    assert_eq!(stack.item_count, 1);
    assert!(horse.mob_entity.is_slot_empty(&EquipmentSlot::BODY));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn retained_mount_slot_defers_retirement_through_saddle_transfer() -> TestResult {
    use crate::entity::{
        ai::test_support::world as test_world, mob::equipment::EquipmentSlotContainer,
        passive::horse::HorseEntity,
    };
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item};
    use pumpkin_inventory::Inventory;
    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.mob_entity.read_legacy_saddle(true);
    let pos = horse.get_entity().chunk_pos.load();
    let chunk = world.level.get_entity_chunk(pos).await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    let mount: Arc<dyn EntityBase> = horse.clone();
    world.spawn_entity_non_save(mount.clone());
    let slot = EquipmentSlotContainer::new(Arc::downgrade(&mount), EquipmentSlot::SADDLE);
    assert_eq!(slot.get_stack(0).item, &Item::SADDLE);
    world.remove_entities_in_chunks([pos]).await;
    assert!(!horse.get_entity().is_removed());
    let saddle = slot.remove_stack_specific(0, 1);
    assert_eq!(saddle.item, &Item::SADDLE);
    assert_eq!(saddle.item_count, 1);
    assert!(slot.remove_stack(0).is_empty());
    drop(slot);
    world.remove_entities_in_chunks([pos]).await;
    assert!(horse.get_entity().is_removed());
    world.level.clean_entity_chunks([pos]);
    world.level.shutdown().await;
    let reopened = test_world(&folder);
    let saved = reopened.level.get_entity_chunk(pos).await;
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("already active")?;
    let [restored] = loaded.as_slice() else {
        return Err("expected one horse".into());
    };
    assert!(
        restored
            .get_mob()
            .ok_or("missing horse")?
            .get_mob_entity()
            .is_slot_empty(&EquipmentSlot::SADDLE)
    );
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delayed_saddle_debit_rechecks_removal_at_equipment_commit() -> TestResult {
    use crate::entity::{ai::test_support::world as test_world, passive::horse::HorseEntity};
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};
    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    world.spawn_entity_non_save(horse.clone());
    let living = &horse.mob_entity.living_entity;
    assert!(living.is_alive());
    let mut source = ItemStack::new(1, &Item::SADDLE);
    world
        .remove_entities_in_chunks([horse.get_entity().chunk_pos.load()])
        .await;
    assert!(horse.get_entity().is_removed());
    assert!(
        living
            .try_equip_empty_slot(&EquipmentSlot::SADDLE, true, || source.split(1))
            .is_none()
    );
    assert_eq!(source.item_count, 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shearing_cannot_drop_a_saddle_retired_in_the_event() -> TestResult {
    use crate::entity::{mob::Mob, passive::horse::HorseEntity};
    use crate::plugin::api::events::player::player_shear_entity::PlayerShearEntityEvent;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    struct Retire(Arc<World>);
    impl EventRwHandler<PlayerShearEntityEvent> for Retire {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerShearEntityEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let mount = self
                    .0
                    .get_entity_by_id(event.entity_id)
                    .expect("live mount");
                let selected = std::iter::once(mount.get_entity().chunk_pos.load()).collect();
                let (mut snapshots, _) = self.0.capture_entity_chunks(
                    &self.0.entities.load_full(),
                    &selected,
                    Some(&selected),
                    true,
                );
                assert!(!self.0.detach_saved_entities(&mut snapshots).is_empty());
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Shearer")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.mob_entity.read_legacy_saddle(true);
    assert!(world.spawn_entity(horse.clone()));
    server
        .plugin_manager
        .register_blocking::<PlayerShearEntityEvent, _>(
            Arc::new(Retire(world.clone())),
            EventPriority::Normal,
            None,
        );
    let mut shears = ItemStack::new(1, &Item::SHEARS);
    let result = horse.attempt_to_shear_equipment(&player, &mut shears, pumpkin_util::Hand::Right);
    assert!(horse.get_entity().is_removed());
    assert_eq!(result, Some(false));
    assert_eq!(shears.get_damage(), 0);
    assert!(
        !world
            .entities
            .load()
            .iter()
            .any(|e| e.get_entity().entity_type == &EntityType::ITEM)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn racing_player_and_dispenser_install_only_one_mount_chest() -> TestResult {
    use crate::entity::passive::{
        abstract_horse::{AbstractHorse, try_equip_dispenser_chest},
        donkey::DonkeyEntity,
    };
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "ChestRider")?;
    let donkey = DonkeyEntity::new(Entity::new(world.clone(), CENTER, &EntityType::DONKEY));
    donkey.set_tamed(true);
    assert!(world.spawn_entity(donkey.clone()));
    let start = Arc::new(std::sync::Barrier::new(2));
    let target = donkey.clone();
    let ready = start.clone();
    let dispenser = tokio::task::spawn_blocking(move || {
        ready.wait();
        try_equip_dispenser_chest(target.as_ref()).is_some()
    });
    let target = donkey.clone();
    let debit = tokio::task::spawn_blocking(move || {
        let mut stack = ItemStack::new(1, &Item::CHEST);
        start.wait();
        target.interact_with_held_item(&player, &mut stack, false);
        stack.is_empty()
    });
    assert_ne!(dispenser.await?, debit.await?);
    assert!(donkey.has_chest());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shearing_rejects_an_identical_replacement_saddle() -> TestResult {
    use crate::entity::{mob::Mob, passive::horse::HorseEntity};
    use crate::plugin::api::events::player::player_shear_entity::PlayerShearEntityEvent;
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};
    struct Replace(Arc<HorseEntity>, ItemStack);
    impl EventRwHandler<PlayerShearEntityEvent> for Replace {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut PlayerShearEntityEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let old = self
                    .0
                    .mob_entity
                    .set_item_slot(&EquipmentSlot::SADDLE, self.1.clone());
                assert!(old.are_equal(&self.1));
                assert_ne!(old.uid, self.1.uid);
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Shearer")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.mob_entity.read_legacy_saddle(true);
    assert!(world.spawn_entity(horse.clone()));
    let replacement = ItemStack::new(1, &Item::SADDLE);
    server
        .plugin_manager
        .register_blocking::<PlayerShearEntityEvent, _>(
            Arc::new(Replace(horse.clone(), replacement.clone())),
            EventPriority::Normal,
            None,
        );
    let mut shears = ItemStack::new(1, &Item::SHEARS);
    let result = horse.attempt_to_shear_equipment(&player, &mut shears, pumpkin_util::Hand::Right);
    assert_eq!(result, Some(false));
    assert_eq!(shears.get_damage(), 0);
    assert_eq!(
        horse
            .mob_entity
            .set_item_slot(&EquipmentSlot::SADDLE, ItemStack::EMPTY.clone())
            .uid,
        replacement.uid
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mount_quick_move_competes_with_another_viewer_and_shears() -> TestResult {
    use crate::entity::{
        item::ItemEntity,
        mob::Mob,
        passive::{abstract_horse::AbstractHorse, horse::HorseEntity},
        player::Player,
    };
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;

    fn move_slot(player: &Arc<Player>, index: i32) -> ItemStack {
        let screen = player
            .current_screen_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(handler.can_use(player.as_ref()));
        handler.quick_move(player.as_ref(), index)
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (first, _peer) = java_rider(&server, &world, "First")?;
    let (second, _wire) = java_rider(&server, &world, "Second")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.set_tamed(true);
    assert!(world.spawn_entity(horse.clone()));
    for viewer in [&first, &second] {
        viewer.get_entity().set_pos(CENTER);
        horse.open_custom_inventory_screen(viewer);
        viewer
            .inventory()
            .set_stack(9, ItemStack::new(1, &Item::SADDLE));
    }
    let start = Arc::new(std::sync::Barrier::new(2));
    let equip = |viewer: Arc<Player>| {
        let ready = start.clone();
        tokio::task::spawn_blocking(move || {
            ready.wait();
            move_slot(&viewer, 2)
        })
    };
    let a = equip(first.clone());
    let b = equip(second.clone());
    let _ = (a.await?, b.await?);
    assert!(!horse.mob_entity.is_slot_empty(&EquipmentSlot::SADDLE));
    let carried = || {
        [first.clone(), second.clone()]
            .iter()
            .map(|viewer| usize::from(viewer.inventory().count(&Item::SADDLE)))
            .sum::<usize>()
    };
    assert_eq!(carried(), 1);
    let take = first.clone();
    let ready = start.clone();
    let viewer = tokio::task::spawn_blocking(move || {
        ready.wait();
        move_slot(&take, 0)
    });
    let target = horse.clone();
    let user = second.clone();
    let shear = tokio::task::spawn_blocking(move || {
        start.wait();
        let mut shears = ItemStack::new(1, &Item::SHEARS);
        target.attempt_to_shear_equipment(&user, &mut shears, pumpkin_util::Hand::Right)
    });
    let _ = (viewer.await?, shear.await?);
    let dropped = world
        .entities
        .load()
        .iter()
        .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
        .filter(|item| {
            item.get_item_stack()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .item
                == &Item::SADDLE
        })
        .count();
    assert!(horse.mob_entity.is_slot_empty(&EquipmentSlot::SADDLE));
    assert_eq!(carried() + dropped, 2);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shearing_rechecks_the_rider_added_by_a_listener() -> TestResult {
    use crate::entity::{mob::Mob, passive::horse::HorseEntity};
    use crate::plugin::api::events::player::player_shear_entity::PlayerShearEntityEvent;
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};
    struct Mount(Arc<HorseEntity>);
    impl EventRwHandler<PlayerShearEntityEvent> for Mount {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerShearEntityEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert!(
                    self.0
                        .get_entity()
                        .add_passenger_forced(self.0.clone(), event.player.clone())
                );
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Shearer")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.mob_entity.read_legacy_saddle(true);
    assert!(world.spawn_entity(horse.clone()));
    server
        .plugin_manager
        .register_blocking::<PlayerShearEntityEvent, _>(
            Arc::new(Mount(horse.clone())),
            EventPriority::Normal,
            None,
        );
    let mut shears = ItemStack::new(1, &Item::SHEARS);
    let result = horse.attempt_to_shear_equipment(&player, &mut shears, pumpkin_util::Hand::Right);
    assert!(horse.get_entity().has_passengers());
    assert_eq!(result, Some(false));
    assert_eq!(shears.get_damage(), 0);
    assert!(!horse.mob_entity.is_slot_empty(&EquipmentSlot::SADDLE));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn retired_mount_rejects_legacy_saddle_and_drop_chance() -> TestResult {
    use crate::entity::{ai::test_support::world as test_world, passive::horse::HorseEntity};
    use pumpkin_data::data_component_impl::EquipmentSlot;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    world.spawn_entity_non_save(horse.clone());
    world.remove_entity(horse.as_ref());
    assert!(horse.get_entity().is_removed());
    horse.mob_entity.read_legacy_saddle(true);
    assert!(horse.mob_entity.is_slot_empty(&EquipmentSlot::SADDLE));
    assert!(
        !horse
            .mob_entity
            .living_entity
            .equipment_drop_chances
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&EquipmentSlot::SADDLE)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saddle_removal_excludes_boarding_during_the_final_rider_check() -> TestResult {
    use crate::entity::{
        mob::{Mob, MobEntity},
        player::Player,
    };
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};

    struct Mount(MobEntity, AtomicBool);
    impl Mob for Mount {
        fn get_mob_entity(&self) -> &MobEntity {
            &self.0
        }

        fn can_shear_equipment(&self, _: &Player) -> bool {
            let entity = self.get_entity();
            let world = entity.world.load();
            self.1.store(
                matches!(
                    world.riding_link_commits.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ),
                Ordering::Relaxed,
            );
            !entity.has_passengers()
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Shearer")?;
    let mount = Arc::new(Mount(
        MobEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE)),
        AtomicBool::new(false),
    ));
    mount.0.read_legacy_saddle(true);
    assert!(world.spawn_entity(mount.clone()));
    let mut shears = ItemStack::new(1, &Item::SHEARS);
    assert_eq!(
        mount.attempt_to_shear_equipment(&player, &mut shears, pumpkin_util::Hand::Right),
        Some(true)
    );
    assert!(mount.0.is_slot_empty(&EquipmentSlot::SADDLE));
    assert!(mount.1.load(Ordering::Relaxed));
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
    let (viewer, mut packets) = bedrock_rider(&server, &world, "Viewer").await?;
    mark_origin_chunk_sent(&viewer);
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
    let mounted = queued_riding_flags(&mut packets, rider.entity_id());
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
        None,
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
    let flags = queued_riding_flags(&mut packets, rider.entity_id());
    let latest = *flags.last().ok_or("missing Bedrock riding flags")?;
    assert_eq!(latest & riding != 0, remount != PortalRemount::Never);
    shutdown_vehicle_world(&world).await;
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
async fn configured_cart_consumption_saves_remainder_on_departure() -> TestResult {
    check_cart_use_departure(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_cart_swap_saves_displaced_equipment_on_departure() -> TestResult {
    check_cart_use_departure(true).await
}

async fn check_cart_use_departure(equip: bool) -> TestResult {
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
    use pumpkin_data::{
        data_component_impl::{
            ConsumableImpl, ConsumeAnimation, EquipmentSlot, EquippableImpl, IdOr,
            MaxStackSizeImpl, UseRemainderImpl,
        },
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_protocol::java::server::play::SUseItem;
    use std::borrow::Cow;

    struct LeaveOnUse;
    impl EventRwHandler<PlayerStatisticIncrementEvent> for LeaveOnUse {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.statistic_id.starts_with("Used:") && !event.player.is_disconnecting() {
                    event.player.disconnect_and_save(server).await;
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    let mut cart = ItemStack::new(if equip { 2 } else { 1 }, &Item::MINECART);
    let expected = if equip {
        let mut data = NbtCompound::new();
        data.put_string("slot", "head".to_owned());
        cart.set_data_component(MaxStackSizeImpl { size: 2 });
        cart.set_data_component(
            EquippableImpl::read_data(&NbtTag::Compound(data)).ok_or("equippable cart")?,
        );
        let head = player
            .inventory()
            .equipment_slot_index(&EquipmentSlot::HEAD)
            .ok_or("head slot")?;
        player
            .inventory()
            .set_slot(head, ItemStack::new(1, &Item::IRON_HELMET));
        &Item::IRON_HELMET
    } else {
        cart.set_data_component(ConsumableImpl::new(
            0.05,
            ConsumeAnimation::Eat,
            Some(IdOr::Id(Sound::EntityGenericEat)),
            false,
            Cow::Borrowed(&[]),
        ));
        cart.set_data_component(UseRemainderImpl {
            remainder: Some(ItemStack::new(1, &Item::STICK)),
        });
        &Item::STICK
    };
    player.inventory().set_held_item(cart);
    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            Arc::new(LeaveOnUse),
            EventPriority::Normal,
            None,
        );
    player.client.java().ok_or("Java player")?.handle_use_item(
        &player,
        &SUseItem {
            hand: 0.into(),
            sequence: 1.into(),
            yaw: 0.0,
            pitch: 0.0,
        },
        &server,
    );
    if !equip {
        player.living_entity.tick(player.as_ref(), &server);
    }
    assert!(player.is_disconnecting());
    let saved = server
        .player_data_storage
        .load_data(&player.gameprofile.id)?
        .ok_or("departure snapshot")?;
    let count = saved
        .get_list("Inventory")
        .ok_or("inventory")?
        .iter()
        .filter_map(NbtTag::extract_compound)
        .filter_map(ItemStack::read_item_stack)
        .filter(|stack| stack.item == expected)
        .map(|stack| usize::from(stack.item_count))
        .sum::<usize>();
    assert_eq!(count, 1);
    world.level.shutdown().await;
    Ok(())
}

// These fixtures have no running chunk loader or world tick to publish the
// source membership and load the exit before dispatch.
async fn prepare_portal_regions(source: &World, target: &World) -> TestResult {
    for world in [source, target] {
        let pos = Vector2::new(0, 0);
        if !world.level.is_chunk_loaded(&pos) {
            world
                .level
                .insert_loaded_chunk(pos, ChunkData::empty_sync(0, 0));
        }
        world.maintain_regions().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_cart_retries_portal_during_temporary_unload() -> TestResult {
    use super::portal::{PortalDestination, TeleportTransition};
    use pumpkin_data::dimension::Dimension;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let other = tempfile::tempdir()?;
    let target = test_support::world_in_dimension(&other, Dimension::THE_NETHER);
    let cart = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    assert!(world.spawn_entity(cart.clone()));
    server
        .plugin_manager
        .register_blocking::<EntityTeleportEvent, _>(
            Arc::new(ShiftExit),
            EventPriority::Normal,
            None,
        );
    let entity = cart.get_entity();
    prepare_portal_regions(&world, &target).await?;
    world
        .queue_portal_teleport(
            entity.entity_id,
            entity.teleport_revision(),
            super::TeleportCause::NetherPortal,
            PortalDestination::Ready(TeleportTransition::absolute(
                target.clone(),
                CENTER,
                None,
                None,
            )),
        )
        .await;
    let closing = target.transfers_open.try_write().unwrap();
    world.drain_pending_portal_teleports().await?;
    assert!(!entity.is_removed());
    assert_eq!(world.pending_portal_teleports.len(), 1);
    drop(closing);
    world.drain_pending_portal_teleports().await?;
    let moved = target
        .get_entity_by_uuid(entity.entity_uuid)
        .ok_or("missing empty cart")?;
    assert_eq!(moved.get_entity().pos.load(), CENTER.add_raw(1.0, 0.0, 0.0));
    assert!(world.pending_portal_teleports.is_empty());
    target.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_bedrock_rider_rejects_unloaded_destination() -> TestResult {
    check_delayed_rider(DelayedRider::Closed).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_java_rider_resumes_after_failed_unload() -> TestResult {
    check_delayed_rider(DelayedRider::Java).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_bedrock_rider_resumes_after_failed_unload() -> TestResult {
    check_delayed_rider(DelayedRider::Bedrock).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_portal_yields_to_newer_teleport_or_disconnect() -> TestResult {
    check_delayed_rider(DelayedRider::Superseded).await?;
    check_delayed_rider(DelayedRider::Disconnected).await
}

enum DelayedRider {
    Closed,
    Java,
    Bedrock,
    Superseded,
    Disconnected,
}

#[derive(Default)]
struct CountTransferEvent(std::sync::atomic::AtomicUsize);
impl<E: Payload> EventRwHandler<E> for CountTransferEvent {
    fn handle<'a>(&'a self, _: &'a Arc<Server>, _: &'a mut E) -> BoxFuture<'a, ()> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Box::pin(async {})
    }
}

async fn finish_delayed_transfer(
    mut transfer: impl Future<Output = ()> + Unpin,
    java_peer: Option<tokio::io::DuplexStream>,
) {
    if let Some(mut peer) = java_peer {
        let mut sink = tokio::io::sink();
        tokio::select! {
            () = &mut transfer => {}
            result = tokio::io::copy(&mut peer, &mut sink) => panic!("Java transport closed: {result:?}"),
        }
    } else {
        transfer.await;
    }
}

fn count_transfer_events(server: &Server) -> (Arc<CountTransferEvent>, Arc<CountTransferEvent>) {
    use crate::plugin::api::events::player::{
        player_change_world::PlayerChangeWorldEvent, player_teleport::PlayerTeleportEvent,
    };
    let change = Arc::new(CountTransferEvent::default());
    let teleport = Arc::new(CountTransferEvent::default());
    server
        .plugin_manager
        .register_blocking::<PlayerChangeWorldEvent, _>(
            change.clone(),
            EventPriority::Normal,
            None,
        );
    server
        .plugin_manager
        .register_blocking::<PlayerTeleportEvent, _>(teleport.clone(), EventPriority::Normal, None);
    (change, teleport)
}

async fn check_delayed_rider(case: DelayedRider) -> TestResult {
    use crate::entity::player::VehicleTransfer;
    use pumpkin_data::dimension::Dimension;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let target = server.create_world("other".to_owned(), Dimension::THE_NETHER);
    activate_origin_chunk(&target);
    let (player, java_peer, _bedrock_peer) = if matches!(case, DelayedRider::Java) {
        let (rider, peer) = java_rider(&server, &world, "LateJava")?;
        rider
            .client
            .java()
            .ok_or("missing client")?
            .set_player(rider.clone());
        (rider, Some(peer), None)
    } else {
        let (rider, packets) = bedrock_rider(&server, &world, "LateRider").await?;
        (rider, None, Some(packets))
    };
    let (change, teleport) = count_transfer_events(&server);
    let cart = Arc::new(AbstractMinecart::new(
        target.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    assert!(target.spawn_entity(cart.clone()));
    let transfer = player
        .transfer_with_vehicle(
            super::portal::TeleportTransition::absolute(target.clone(), CENTER, None, None),
            super::TeleportCause::NetherPortal,
            matches!(
                case,
                DelayedRider::Java | DelayedRider::Bedrock | DelayedRider::Closed
            )
            .then_some(crate::entity::TransferredSeat::capture(
                cart.get_entity(),
                Arc::default(),
            )),
            VehicleTransfer::capture(&player, &world, player.get_entity().riding_revision()),
        )
        .ok_or("missing source rider")?;
    if matches!(case, DelayedRider::Closed) {
        server.unload_world("other").await?;
        transfer.await;
        assert!(Arc::ptr_eq(&player.world(), &world));
        assert!(
            world
                .get_online_player_by_uuid(player.gameprofile.id)
                .is_some_and(|registered| Arc::ptr_eq(&registered, &player))
        );
        assert!(target.get_player_by_uuid(player.gameprofile.id).is_none());
    } else {
        let closing = target.transfers_open.write().await;
        let mut transfer = std::pin::pin!(transfer);
        assert!(futures::poll!(&mut transfer).is_pending());
        assert!(Arc::ptr_eq(&player.world(), &world));
        assert_eq!(change.0.load(Ordering::Relaxed), 1);
        assert_eq!(teleport.0.load(Ordering::Relaxed), 1);
        match case {
            DelayedRider::Superseded => {
                player.request_teleport(CENTER.add_raw(4.0, 0.0, 0.0), 0.0, 0.0);
            }
            DelayedRider::Disconnected => player.remove().await,
            _ => {}
        }
        drop(closing);
        finish_delayed_transfer(transfer, java_peer).await;
        if matches!(case, DelayedRider::Java | DelayedRider::Bedrock) {
            assert!(Arc::ptr_eq(&player.world(), &target));
            assert!(world.get_player_by_uuid(player.gameprofile.id).is_none());
            assert_eq!(change.0.load(Ordering::Relaxed), 1);
            assert_eq!(teleport.0.load(Ordering::Relaxed), 1);
            target.maintain_regions().await?;
            target.drain_pending_portal_teleports().await?;
            assert_mounted(cart.get_entity(), player.get_entity());
        } else {
            assert!(target.get_player_by_uuid(player.gameprofile.id).is_none());
            assert!(Arc::ptr_eq(&player.world(), &world));
        }
        target.level.shutdown().await;
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passenger_retries_cargo_opened_by_teleport_listener() -> TestResult {
    for (boat, delayed_first) in [
        (false, None),
        (false, Some(false)),
        (false, Some(true)),
        (true, Some(false)),
        (true, Some(true)),
    ] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let other = tempfile::tempdir()?;
        let (_target_server, target) = vehicle_world(&other).await?;
        let donkey = cargo_donkey(&world);
        donkey.mob_entity.read_legacy_saddle(true);
        assert!(world.spawn_entity(donkey.clone()));
        let vehicle: Arc<dyn EntityBase> = if boat {
            Arc::new(BoatEntity::new(Entity::new(
                world.clone(),
                CENTER,
                &EntityType::OAK_BOAT,
            )))
        } else {
            Arc::new(AbstractMinecart::new(
                world.clone(),
                CENTER,
                MinecartType::Rideable,
            ))
        };
        assert!(world.spawn_entity(vehicle.clone()));
        let add_donkey = || {
            assert!(
                vehicle
                    .get_entity()
                    .add_passenger_forced(vehicle.clone(), donkey.clone())
            )
        };
        if delayed_first == Some(true) {
            add_donkey();
        }
        let other_id = delayed_first.map(|_| {
            let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
            assert!(world.spawn_entity(pig.clone()));
            assert!(
                vehicle
                    .get_entity()
                    .add_passenger_forced(vehicle.clone(), pig.clone())
            );
            pig.get_entity().entity_uuid
        });
        if delayed_first != Some(true) {
            add_donkey();
        }
        let expected = rider_order(vehicle.get_entity());
        let listener = Arc::new(HoldCargo(
            donkey.clone(),
            Mutex::new(None),
            AtomicBool::new(false),
        ));
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        vehicle.get_entity().teleport_and_return(
            CENTER,
            None,
            None,
            &target,
            super::TeleportCause::Command,
        );
        assert!(!donkey.get_entity().is_removed());
        assert!(
            listener
                .1
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .is_some()
        );
        prepare_portal_regions(&world, &target).await?;
        world.drain_pending_portal_teleports().await?;
        let moved = target
            .get_entity_by_uuid(donkey.get_entity().entity_uuid)
            .ok_or("missing passenger")?;
        let carrier = target
            .get_entity_by_uuid(vehicle.get_entity().entity_uuid)
            .ok_or("missing vehicle")?;
        assert_mounted(carrier.get_entity(), moved.get_entity());
        assert_donkey_cargo(moved.as_ref())?;
        assert!(world.pending_portal_teleports.is_empty());
        assert_eq!(rider_order(carrier.get_entity()), expected);
        if let Some(id) = other_id {
            let pig = target.get_entity_by_uuid(id).ok_or("missing pig")?;
            assert_mounted(carrier.get_entity(), pig.get_entity());
            target.save().await?;
            target.level.shutdown().await;
            assert_reopened_riders(&other, carrier.get_entity().entity_uuid, &expected).await?;
        } else {
            target.level.shutdown().await;
        }
        world.level.shutdown().await;
    }
    Ok(())
}

fn rider_order(carrier: &Entity) -> Vec<uuid::Uuid> {
    carrier
        .passengers
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|rider| rider.get_entity().entity_uuid)
        .collect()
}

struct RejectTransferredMount(AtomicBool);
impl EventRwHandler<EntityMountEvent> for RejectTransferredMount {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.0.store(true, Ordering::Relaxed);
            event.cancelled = true;
        })
    }
}
impl EventRwHandler<crate::plugin::api::events::vehicle::vehicle_enter::VehicleEnterEvent>
    for RejectTransferredMount
{
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::vehicle::vehicle_enter::VehicleEnterEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.0.store(true, Ordering::Relaxed);
            event.cancelled = true;
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transferred_donkey_restores_its_link_without_new_mount_events() -> TestResult {
    use super::boat_vehicle_tests::read_vehicle_passenger_updates;
    use crate::plugin::api::events::vehicle::vehicle_enter::VehicleEnterEvent;
    use pumpkin_protocol::java::client::play::CKeepAlive;

    for deferred in [false, true] {
        let from = tempfile::tempdir()?;
        let to = tempfile::tempdir()?;
        let (server, source) = vehicle_world(&from).await?;
        let (destination, target) = vehicle_world(&to).await?;
        let cart = Arc::new(AbstractMinecart::new(
            source.clone(),
            CENTER,
            MinecartType::Rideable,
        ));
        let donkey = cargo_donkey(&source);
        assert!(source.spawn_entity(cart.clone()));
        assert!(source.spawn_entity(donkey.clone()));
        let root = cart.get_entity();
        assert!(root.add_passenger_forced(cart.clone(), donkey.clone()));
        prepare_portal_regions(&source, &target).await?;
        let reject = Arc::new(RejectTransferredMount(AtomicBool::new(false)));
        destination
            .plugin_manager
            .register_blocking::<EntityMountEvent, _>(reject.clone(), EventPriority::Normal, None);
        destination
            .plugin_manager
            .register_blocking::<VehicleEnterEvent, _>(reject.clone(), EventPriority::Normal, None);
        let (viewer, mut packets) = bedrock_rider(&destination, &target, "Notch").await?;
        mark_origin_chunk_sent(&viewer);
        let (observer, mut peer) = java_rider(&destination, &target, "jeb_")?;
        observer.get_entity().set_pos(CENTER);
        watch_vehicle_chunk(&observer)?;
        let hold = Arc::new(HoldCargo(
            donkey.clone(),
            Mutex::new(None),
            AtomicBool::new(false),
        ));
        if deferred {
            server
                .plugin_manager
                .register_blocking(hold.clone(), EventPriority::Normal, None);
        }
        root.teleport_and_return(CENTER, None, None, &target, super::TeleportCause::Command);
        if deferred {
            assert!(
                hold.1
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
                    .is_some()
            );
            server.tick_players_and_network().await?;
        }
        assert!(!reject.0.load(Ordering::Relaxed));
        let id = donkey.get_entity().entity_uuid;
        let carrier = target
            .get_entity_by_uuid(root.entity_uuid)
            .ok_or("lost cart")?;
        let moved = target.get_entity_by_uuid(id).ok_or("lost donkey")?;
        assert_mounted(carrier.get_entity(), moved.get_entity());
        let vehicle_id = carrier.get_entity().entity_id;
        let rider_id = moved.get_entity().entity_id;
        assert_eq!(
            bedrock_links(&mut packets, vehicle_id)?,
            [(i64::from(rider_id), 1)]
        );
        let client = observer.client.java().ok_or("missing Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let (lists, _) = read_vehicle_passenger_updates(&mut peer, vehicle_id).await?;
        assert_eq!(lists.last(), Some(&vec![rider_id]));
        let client = viewer.client.bedrock().ok_or("missing Bedrock client")?;
        client.clear_player();
        client.close().await;
        target.save().await?;
        source.level.shutdown().await;
        target.level.shutdown().await;
        assert_reopened_riders(&to, root.entity_uuid, &[id]).await?;
    }
    Ok(())
}

struct HoldCargo(
    Arc<crate::entity::passive::donkey::DonkeyEntity>,
    Mutex<Option<Arc<pumpkin_inventory::inventory::SimpleInventory>>>,
    AtomicBool,
);
impl EventRwHandler<EntityTeleportEvent> for HoldCargo {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityTeleportEvent,
    ) -> BoxFuture<'a, ()> {
        use crate::entity::passive::abstract_horse::AbstractHorse;
        Box::pin(async move {
            if event.entity_id == self.0.get_entity().entity_id {
                assert!(!self.2.swap(true, Ordering::SeqCst));
                *self.1.lock().unwrap_or_else(PoisonError::into_inner) = Some(self.0.inventory());
            }
        })
    }
}

#[tokio::test]
async fn command_moves_donkey_with_open_mount_menus() -> TestResult {
    check_donkey_menu_transfer(false, DonkeyRide::Alone).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn portal_moves_donkey_with_open_mount_menus() -> TestResult {
    check_donkey_menu_transfer(true, DonkeyRide::Alone).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cart_moves_donkey_with_open_mount_menus() -> TestResult {
    for portal in [true, false] {
        check_donkey_menu_transfer(portal, DonkeyRide::Passenger).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cart_waits_for_donkey_cargo_before_detachment() -> TestResult {
    for portal in [true, false] {
        check_donkey_menu_transfer(portal, DonkeyRide::BusyPassenger).await?;
    }
    Ok(())
}

fn has_mount_menu(player: &crate::entity::player::Player) -> bool {
    let active = player
        .current_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let handler = active.lock().unwrap_or_else(PoisonError::into_inner);
    handler.sync_id() != 0
}

enum DonkeyRide {
    Alone,
    Passenger,
    BusyPassenger,
}

fn assert_donkey_cargo(moved: &dyn EntityBase) -> TestResult {
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item};
    use pumpkin_inventory::Inventory;
    assert!(
        !moved
            .get_mob()
            .ok_or("missing mob")?
            .get_mob_entity()
            .is_slot_empty(&EquipmentSlot::SADDLE)
    );
    let horse = moved
        .get_mob()
        .and_then(|mob| mob.as_abstract_horse())
        .ok_or("missing mount")?;
    let cargo = horse.inventory().get_stack(0);
    assert_eq!((cargo.item, cargo.item_count), (&Item::DIAMOND, 1));
    Ok(())
}

async fn check_donkey_menu_transfer(portal: bool, ride: DonkeyRide) -> TestResult {
    use super::portal::{PortalDestination, TeleportTransition};
    use crate::entity::{
        ai::test_support::world_in_dimension, passive::abstract_horse::AbstractHorse,
    };
    use pumpkin_data::dimension::Dimension;
    let seated = !matches!(ride, DonkeyRide::Alone);
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let other = tempfile::tempdir()?;
    let destination = world_in_dimension(&other, Dimension::THE_NETHER);
    let (java, _peer) = java_rider(&server, &world, "HorseJava")?;
    let (bedrock, _packets) = bedrock_rider(&server, &world, "HorseBedrock").await?;
    let donkey = cargo_donkey(&world);
    donkey.mob_entity.read_legacy_saddle(true);
    assert!(world.spawn_entity(donkey.clone()));
    let root: Arc<dyn EntityBase> = if seated {
        let cart: Arc<dyn EntityBase> = Arc::new(AbstractMinecart::new(
            world.clone(),
            CENTER,
            MinecartType::Rideable,
        ));
        assert!(world.spawn_entity(cart.clone()));
        assert!(
            cart.get_entity()
                .add_passenger_forced(cart.clone(), donkey.clone())
        );
        cart
    } else {
        donkey.clone()
    };
    for viewer in [&java, &bedrock] {
        viewer.get_entity().set_pos(CENTER);
        donkey.open_custom_inventory_screen(viewer);
        assert!(has_mount_menu(viewer));
    }
    let base = root.get_entity();
    let direct = || {
        base.teleport_and_return(
            CENTER,
            None,
            None,
            &destination,
            super::TeleportCause::Command,
        )
    };
    prepare_portal_regions(&world, &destination).await?;
    if portal {
        world
            .queue_portal_teleport(
                base.entity_id,
                base.teleport_revision(),
                super::TeleportCause::NetherPortal,
                PortalDestination::Ready(TeleportTransition::absolute(
                    destination.clone(),
                    CENTER,
                    None,
                    None,
                )),
            )
            .await;
    }
    if matches!(ride, DonkeyRide::BusyPassenger) {
        let blocked = async || -> TestResult {
            if portal {
                world.drain_pending_portal_teleports().await?;
            } else {
                assert!(direct().is_none());
            }
            assert!(!base.is_removed());
            assert_mounted(base, donkey.get_entity());
            Ok(())
        };
        let handle = donkey.inventory();
        blocked().await?;
        drop(handle);
        let _reservation = destination
            .try_claim_entity_uuid(donkey.get_entity().entity_uuid)
            .unwrap();
        blocked().await?;
    }
    if portal {
        world.drain_pending_portal_teleports().await?;
    } else {
        assert!(direct().is_some());
    }
    let moved = destination
        .get_entity_by_uuid(donkey.get_entity().entity_uuid)
        .ok_or("missing donkey")?;
    if seated {
        let vehicle = destination
            .get_entity_by_uuid(base.entity_uuid)
            .ok_or("missing cart")?;
        assert_mounted(vehicle.get_entity(), moved.get_entity());
    }
    assert!(!has_mount_menu(&java) && !has_mount_menu(&bedrock));
    assert!(donkey.get_entity().is_removed());
    assert_donkey_cargo(moved.as_ref())?;
    destination.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

struct SupersedeCargoPortal {
    events: Mutex<Vec<i32>>,
    trigger: i32,
    rider: i32,
    exit: Vector3<f64>,
    requested: AtomicBool,
}
impl EventRwHandler<EntityTeleportEvent> for SupersedeCargoPortal {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut EntityTeleportEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.events
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(event.entity_id);
            if event.entity_id == self.trigger && !self.requested.swap(true, Ordering::SeqCst) {
                let source =
                    server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
                let entity = source.get_entity_by_id(self.rider).unwrap();
                source
                    .request_plugin_teleport(entity, self.exit, None, None)
                    .unwrap();
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_world_command_does_not_transfer_a_replaced_seat() -> TestResult {
    use pumpkin_data::dimension::Dimension;

    struct Remount(Arc<dyn EntityBase>, Arc<dyn EntityBase>);
    impl EventRwHandler<EntityTeleportEvent> for Remount {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let carrier = self.0.get_entity();
                assert_eq!(event.entity_id, carrier.entity_id);
                let rider = self.1.get_entity();
                let request = rider.teleport_revision();
                carrier.remove_passenger_sync(rider.entity_id);
                assert!(carrier.add_passenger_forced(self.0.clone(), self.1.clone()));
                assert_eq!(rider.teleport_revision(), request);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let target = server.create_world("remount".into(), Dimension::OVERWORLD);
    let (rider, cart) = portal_rider_fixture(&source, true, false);
    let nested = cargo_donkey(&source);
    assert!(source.spawn_entity(nested.clone()));
    assert!(
        rider
            .get_entity()
            .add_passenger_forced(rider.clone(), nested.clone())
    );
    let rider_claim = target
        .reserve_vehicle_transfer(rider.get_entity().entity_uuid)
        .ok_or("busy pig")?;
    let nested_claim = target
        .reserve_vehicle_transfer(nested.get_entity().entity_uuid)
        .ok_or("busy donkey")?;
    prepare_portal_regions(&source, &target).await?;
    server
        .plugin_manager
        .register_blocking::<EntityTeleportEvent, _>(
            Arc::new(Remount(cart.clone(), rider.clone())),
            EventPriority::Normal,
            None,
        );
    run_rider_transfer(
        &source,
        &target,
        cart.clone(),
        CENTER,
        super::TeleportCause::Command,
    )
    .await?;
    let id = rider.get_entity().entity_uuid;
    assert!(!rider.get_entity().has_vehicle());
    assert!(source.get_entity_by_uuid(id).is_some());
    assert!(target.get_entity_by_uuid(id).is_none());
    assert!(source.pending_portal_teleports.is_empty());
    let moved = target
        .get_entity_by_uuid(cart.get_entity().entity_uuid)
        .ok_or("missing cart")?;
    assert!(!moved.get_entity().has_passengers());
    assert_mounted(rider.get_entity(), nested.get_entity());
    drop((rider_claim, nested_claim));
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn newer_regional_request_supersedes_portals_and_commands_for_carrier_and_rider() -> TestResult
{
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;

    use super::TeleportCause::{Command, EndPortal, NetherPortal};
    for (seated, from_carrier, cargo, cause, local) in [
        (false, false, true, Command, true),
        (false, false, true, Command, false),
        (true, true, true, Command, false),
        (false, false, true, NetherPortal, false),
        (true, false, true, NetherPortal, false),
        (true, true, true, NetherPortal, false),
        (true, true, false, NetherPortal, false),
        (true, true, false, EndPortal, false),
    ] {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (target, landing) = if local {
            (source.clone(), CENTER.add_raw(2.0, 0.0, 0.0))
        } else {
            portal_landing(&server, cause)
        };
        let exit = CENTER.add_raw(4096.0, 0.0, 0.0);
        let initial = BlockPos::floored_v(CENTER).chunk_position();
        let remote = BlockPos::floored_v(exit).chunk_position();
        for (world, pos) in [
            (&source, initial),
            (&target, BlockPos::floored_v(landing).chunk_position()),
            (&source, remote),
        ] {
            if world.level.is_chunk_loaded(&pos) {
                continue;
            }
            world
                .level
                .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        let (rider, carrier) = portal_rider_fixture(&source, seated, cargo);
        let base = rider.get_entity();
        source.maintain_regions().await?;
        target.maintain_regions().await?;
        let listener = Arc::new(SupersedeCargoPortal {
            events: Mutex::default(),
            trigger: if from_carrier {
                carrier.get_entity().entity_id
            } else {
                base.entity_id
            },
            rider: base.entity_id,
            exit,
            requested: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<EntityTeleportEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        let route = source
            .regions()
            .region_at(remote)
            .ok_or("missing remote region")?;
        let held = source.regions().owner(route)?.begin(route).await?;
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_rider_transfer(&source, &target, carrier, landing, cause),
        )
        .await??;
        assert!(listener.requested.load(Ordering::SeqCst));
        assert!(!base.is_removed());
        if local {
            assert_eq!(base.pos.load(), CENTER);
        } else {
            assert!(target.get_entity_by_uuid(base.entity_uuid).is_none());
        }
        assert!(source.pending_portal_teleports.is_empty());
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while base.pos.load() != exit {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        if cargo {
            assert_donkey_cargo(rider.as_ref())?;
        }
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gateway_keeps_newer_requests_from_carrier_and_sibling_events() -> TestResult {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;

    for (from_carrier, move_carrier) in [(true, false), (false, false), (false, true)] {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let exit = CENTER.add_raw(4096.0, 0.0, 0.0);
        let remote = BlockPos::floored_v(exit).chunk_position();
        for pos in [BlockPos::floored_v(CENTER).chunk_position(), remote] {
            world
                .level
                .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        let first = mount_pig(&world, &boat);
        let second = mount_pig(&world, &boat);
        let root = boat.get_entity();
        let front = first.get_entity();
        let back = second.get_entity();
        let before = (front.pos.load(), back.pos.load());
        let requested = if move_carrier { root } else { back };
        let listener = Arc::new(SupersedeCargoPortal {
            events: Mutex::default(),
            trigger: if from_carrier {
                root.entity_id
            } else {
                front.entity_id
            },
            rider: requested.entity_id,
            exit,
            requested: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<EntityTeleportEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        world.maintain_regions().await?;
        let route = world
            .regions()
            .region_at(remote)
            .ok_or("missing remote region")?;
        let held = world.regions().owner(route)?.begin(route).await?;
        let landing = CENTER.add_raw(2.0, 0.0, 0.0);
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_rider_transfer(
                &world,
                &world,
                boat.clone(),
                landing,
                super::TeleportCause::EndGateway,
            ),
        )
        .await??;
        assert!(listener.requested.load(Ordering::SeqCst));
        assert_eq!(root.pos.load(), landing);
        assert_eq!(back.pos.load(), before.1);
        assert_mounted(root, front);
        if move_carrier {
            assert_eq!(front.pos.load(), before.0);
            assert_mounted(root, back);
        } else {
            assert!(!back.has_vehicle());
            assert!(!root.has_passenger(back.entity_id));
        }
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while requested.pos.load() != exit {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(
            *listener
                .events
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            [root.entity_id, front.entity_id, requested.entity_id]
        );
        server.shutdown().await;
    }
    Ok(())
}

async fn run_rider_transfer(
    source: &Arc<World>,
    target: &Arc<World>,
    carrier: Arc<dyn EntityBase>,
    landing: Vector3<f64>,
    cause: super::TeleportCause,
) -> TestResult {
    use super::portal::{PortalDestination, TeleportTransition};
    use pumpkin_util::math::position::BlockPos;

    if cause == super::TeleportCause::Command {
        let destination = target.clone();
        source
            .run_entity_transition(
                carrier,
                target.clone(),
                BlockPos::floored_v(landing),
                Vec::new(),
                move |_, entity| {
                    entity.teleport_with_cause(landing, None, None, destination, cause);
                },
            )
            .await?
            .ok_or("command did not run")?;
    } else {
        let root = carrier.get_entity();
        source
            .queue_portal_teleport(
                root.entity_id,
                root.teleport_revision(),
                cause,
                PortalDestination::Ready(TeleportTransition::absolute(
                    target.clone(),
                    landing,
                    None,
                    None,
                )),
            )
            .await;
        source.drain_pending_portal_teleports().await?;
    }
    Ok(())
}

fn portal_landing(server: &Arc<Server>, cause: super::TeleportCause) -> (Arc<World>, Vector3<f64>) {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;
    if cause == super::TeleportCause::EndPortal {
        let end = server.create_world("superseded".into(), Dimension::THE_END);
        let spawn = BlockPos::new(100, 50, 0);
        let edge = spawn.add(0, 0, -2).chunk_position();
        end.level
            .insert_loaded_chunk(edge, ChunkData::empty_sync(edge.x, edge.y));
        (end, spawn.to_f64())
    } else {
        (
            server.create_world("superseded".into(), Dimension::THE_NETHER),
            CENTER,
        )
    }
}

fn portal_rider_fixture(
    source: &Arc<World>,
    seated: bool,
    cargo: bool,
) -> (Arc<dyn EntityBase>, Arc<dyn EntityBase>) {
    let rider: Arc<dyn EntityBase> = if cargo {
        let donkey = cargo_donkey(source);
        donkey.mob_entity.read_legacy_saddle(true);
        donkey
    } else {
        PigEntity::new(Entity::new(source.clone(), CENTER, &EntityType::PIG))
    };
    assert!(source.spawn_entity(rider.clone()));
    let carrier: Arc<dyn EntityBase> = if seated {
        let cart = Arc::new(AbstractMinecart::new(
            source.clone(),
            CENTER,
            MinecartType::Rideable,
        ));
        assert!(source.spawn_entity(cart.clone()));
        assert!(
            cart.get_entity()
                .add_passenger_forced(cart.clone(), rider.clone())
        );
        cart
    } else {
        rider.clone()
    };
    (rider, carrier)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reserved_ordinary_passenger_retries_with_the_whole_boat() -> TestResult {
    use super::portal::{PortalDestination, TeleportTransition};
    let from = tempfile::tempdir()?;
    let to = tempfile::tempdir()?;
    let (_source_server, source) = vehicle_world(&from).await?;
    let (_target_server, target) = vehicle_world(&to).await?;
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        source.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    assert!(source.spawn_entity(boat.clone()));
    let pig = mount_pig(&source, &boat);
    let root = boat.get_entity();
    let id = pig.get_entity().entity_uuid;
    let pos = root.chunk_pos.load();
    prepare_portal_regions(&source, &target).await?;
    source.save().await?;
    source
        .queue_portal_teleport(
            root.entity_id,
            root.teleport_revision(),
            super::TeleportCause::NetherPortal,
            PortalDestination::Ready(TeleportTransition::absolute(
                target.clone(),
                CENTER,
                None,
                None,
            )),
        )
        .await;
    {
        let _busy = target
            .try_claim_entity_uuid(id)
            .ok_or("reservation failed")?;
        source.drain_pending_portal_teleports().await?;
        assert_mounted(root, pig.get_entity());
        assert!(!root.is_removed() && !pig.get_entity().is_removed());
        assert_eq!(source.pending_portal_teleports.len(), 1);
        assert!(target.get_entity_by_uuid(id).is_none());
    }
    source.drain_pending_portal_teleports().await?;
    assert!(source.pending_portal_teleports.is_empty());
    assert!(source.get_entity_by_uuid(id).is_none());
    let moved = target.get_entity_by_uuid(id).ok_or("missing rider")?;
    let hull = target
        .get_entity_by_uuid(root.entity_uuid)
        .ok_or("missing boat")?;
    assert_mounted(hull.get_entity(), moved.get_entity());
    target.save().await?;
    source.save().await?;
    source.level.shutdown().await;
    target.level.shutdown().await;
    for (folder, arrived) in [(&from, false), (&to, true)] {
        let (_reader, reopened) = vehicle_world(folder).await?;
        let chunk = reopened.level.load_entity_chunk(pos).await?;
        let loaded = reopened
            .activate_entity_chunk(&chunk)
            .ok_or("activation failed")?;
        assert_eq!(
            loaded
                .iter()
                .filter(|entity| entity.get_entity().entity_uuid == id)
                .count(),
            usize::from(arrived)
        );
        if arrived {
            let boat = reopened
                .get_entity_by_uuid(root.entity_uuid)
                .ok_or("lost boat")?;
            let rider = reopened.get_entity_by_uuid(id).ok_or("lost rider")?;
            assert_mounted(boat.get_entity(), rider.get_entity());
        }
        reopened.level.shutdown().await;
    }
    Ok(())
}

async fn assert_reopened_riders(
    folder: &tempfile::TempDir,
    vehicle: uuid::Uuid,
    riders: &[uuid::Uuid],
) -> TestResult {
    let (_reader, reopened) = vehicle_world(folder).await?;
    let chunk = reopened.level.load_entity_chunk(Vector2::new(0, 0)).await?;
    let loaded = reopened
        .activate_entity_chunk(&chunk)
        .ok_or("activation failed")?;
    assert_eq!(loaded.len(), riders.len() + 1);
    let carrier = reopened
        .get_entity_by_uuid(vehicle)
        .ok_or("missing carrier")?;
    assert_eq!(rider_order(carrier.get_entity()), riders);
    for id in riders {
        let rider = reopened
            .get_entity_by_uuid(*id)
            .ok_or("missing passenger")?;
        assert_mounted(carrier.get_entity(), rider.get_entity());
    }
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_passenger_does_not_follow_a_second_vehicle_teleport() -> TestResult {
    use pumpkin_data::dimension::Dimension;

    let from = tempfile::tempdir()?;
    let to = tempfile::tempdir()?;
    let (source_server, source) = vehicle_world(&from).await?;
    let server = test_support::regional_server(&to).await?;
    let target = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        source.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(source.spawn_entity(boat.clone()));
    let pig = mount_pig(&source, &boat);
    prepare_portal_regions(&source, &target).await?;
    let root = boat.get_entity();
    let landing = pig.get_entity().pos.load() - root.pos.load() + CENTER;
    assert!(
        root.teleport_and_return(CENTER, None, None, &target, super::TeleportCause::Command)
            .is_some()
    );
    assert_eq!(source.pending_portal_teleports.len(), 1);
    let moved = target
        .get_entity_by_uuid(root.entity_uuid)
        .ok_or("lost boat")?;
    let exit = CENTER.add_raw(5.0, 0.0, 0.0);
    assert!(
        moved
            .get_entity()
            .teleport_and_return(exit, None, None, &target, super::TeleportCause::Command)
            .is_some()
    );
    source_server.tick_players_and_network().await?;
    assert!(source.pending_portal_teleports.is_empty());
    let rider = target
        .get_entity_by_uuid(pig.get_entity().entity_uuid)
        .ok_or("lost passenger")?;
    crate::entity::ride_tick_riders(moved.as_ref());
    assert_eq!(moved.get_entity().pos.load(), exit);
    assert_eq!(rider.get_entity().pos.load(), landing);
    assert!(!rider.get_entity().has_vehicle());
    assert!(!moved.get_entity().has_passengers());
    server.shutdown().await;
    source_server.shutdown().await;
    Ok(())
}

fn spawn_diamonds(
    world: &Arc<World>,
    position: Vector3<f64>,
    count: u8,
) -> Arc<crate::entity::item::ItemEntity> {
    use crate::entity::item::ItemEntity;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    let item = Arc::new(ItemEntity::new(
        Entity::new(world.clone(), position, &EntityType::ITEM),
        ItemStack::new(count, &Item::DIAMOND),
    ));
    assert!(world.spawn_entity(item.clone()));
    item
}

struct MoveOnMerge {
    exit: Vector3<f64>,
    cancel: bool,
    fired: AtomicBool,
}
impl EventRwHandler<crate::plugin::api::events::entity::item_merge::ItemMergeEvent>
    for MoveOnMerge
{
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::entity::item_merge::ItemMergeEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.fired.swap(true, Ordering::SeqCst) {
                return;
            }
            let world =
                server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
            // The smaller incoming stack is the source of the merge.
            let rider = world.get_entity_by_id(event.target_id).unwrap();
            assert_eq!(
                rider.teleport_with_cause(
                    self.exit,
                    None,
                    None,
                    world,
                    super::TeleportCause::Plugin
                ),
                Some(self.exit)
            );
            event.cancelled = self.cancel;
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn teleported_item_abandons_its_old_merge_neighbors() -> TestResult {
    use crate::plugin::api::events::entity::item_merge::ItemMergeEvent;
    use pumpkin_data::dimension::Dimension;

    for (deferred, cancel) in [(false, false), (false, true), (true, false), (true, true)] {
        let from = tempfile::tempdir()?;
        let to = tempfile::tempdir()?;
        let (source_server, source) = vehicle_world(&from).await?;
        let server =
            test_support::server_with(&to, |config| config.world.region_tick_scheduler = deferred)
                .await?;
        let target = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let cart = Arc::new(AbstractMinecart::new(
            source.clone(),
            CENTER,
            MinecartType::Rideable,
        ));
        assert!(source.spawn_entity(cart.clone()));
        let rider = spawn_diamonds(&source, CENTER, 1);
        let root = cart.get_entity();
        assert!(root.add_passenger_forced(cart.clone(), rider.clone()));
        let landing = CENTER + (rider.get_entity().pos.load() - root.pos.load());
        let neighbors = [
            spawn_diamonds(&target, landing, 2),
            spawn_diamonds(&target, landing, 2),
        ];
        prepare_portal_regions(&source, &target).await?;
        let listener = Arc::new(MoveOnMerge {
            exit: landing.add_raw(4.0, 0.0, 0.0),
            cancel,
            fired: AtomicBool::new(false),
        });
        let destination = spawn_diamonds(&target, listener.exit, 3);
        server
            .plugin_manager
            .register_blocking::<ItemMergeEvent, _>(listener.clone(), EventPriority::Normal, None);
        assert!(
            root.teleport_and_return(CENTER, None, None, &target, super::TeleportCause::Command)
                .is_some()
        );
        assert_eq!(source.pending_portal_teleports.len(), usize::from(deferred));
        source.drain_command_transfers().await?;
        assert!(listener.fired.load(Ordering::SeqCst));
        assert!(
            target
                .get_entity_by_uuid(rider.get_entity().entity_uuid)
                .is_none()
        );
        assert_eq!(
            destination
                .get_item_stack()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .item_count,
            4
        );
        assert!(!destination.get_entity().has_vehicle());
        assert!(
            !target
                .get_entity_by_uuid(root.entity_uuid)
                .ok_or("missing cart")?
                .get_entity()
                .has_passengers()
        );
        for neighbor in neighbors {
            assert_eq!(
                neighbor
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .item_count,
                2
            );
        }
        server.shutdown().await;
        source_server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transferred_item_merges_before_restoring_its_seat() -> TestResult {
    use pumpkin_data::dimension::Dimension;

    for (deferred, survives) in [(false, false), (false, true), (true, false), (true, true)] {
        let from = tempfile::tempdir()?;
        let to = tempfile::tempdir()?;
        let (source_server, source) = vehicle_world(&from).await?;
        let server =
            test_support::server_with(&to, |config| config.world.region_tick_scheduler = deferred)
                .await?;
        let target = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let cart = Arc::new(AbstractMinecart::new(
            source.clone(),
            CENTER,
            MinecartType::Rideable,
        ));
        assert!(source.spawn_entity(cart.clone()));
        let rider = spawn_diamonds(&source, CENTER, if survives { 2 } else { 1 });
        let root = cart.get_entity();
        assert!(root.add_passenger_forced(cart.clone(), rider.clone()));
        let landing = CENTER + (rider.get_entity().pos.load() - root.pos.load());
        let neighbor = spawn_diamonds(&target, landing, if survives { 1 } else { 2 });
        prepare_portal_regions(&source, &target).await?;
        assert!(
            root.teleport_and_return(CENTER, None, None, &target, super::TeleportCause::Command)
                .is_some()
        );
        let moved = target
            .get_entity_by_uuid(root.entity_uuid)
            .ok_or("missing cart")?;
        if deferred {
            assert_eq!(source.pending_portal_teleports.len(), 1);
            assert!(target.discard_entity(moved.as_ref()));
            source.drain_command_transfers().await?;
        }
        assert!(source.pending_portal_teleports.is_empty());
        let id = rider.get_entity().entity_uuid;
        assert!(source.get_entity_by_uuid(id).is_none());
        let survivor = if survives {
            id
        } else {
            neighbor.get_entity().entity_uuid
        };
        let merged = target
            .get_entity_by_uuid(survivor)
            .ok_or("missing merged stack")?;
        let item = merged.get_item_entity().ok_or("expected item")?;
        assert_eq!(
            item.get_item_stack()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .item_count,
            3
        );
        assert_eq!(neighbor.get_entity().is_removed(), survives);
        assert_eq!(target.get_entity_by_uuid(id).is_some(), survives);
        if survives && !deferred {
            assert_mounted(moved.get_entity(), merged.get_entity());
        } else {
            assert!(!moved.get_entity().has_passengers());
            assert!(!merged.get_entity().has_vehicle());
        }
        server.shutdown().await;
        source_server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_passenger_arrives_on_foot_without_its_vehicle() -> TestResult {
    use pumpkin_data::dimension::Dimension;

    for duplicate in [false, true] {
        let from = tempfile::tempdir()?;
        let to = tempfile::tempdir()?;
        let (source_server, source) = vehicle_world(&from).await?;
        let server = test_support::regional_server(&to).await?;
        let target = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            source.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(source.spawn_entity(boat.clone()));
        let pig = mount_pig(&source, &boat);
        prepare_portal_regions(&source, &target).await?;
        let root = boat.get_entity();
        let id = pig.get_entity().entity_uuid;
        let landing = CENTER + (pig.get_entity().pos.load() - root.pos.load());
        if duplicate {
            let other = crate::entity::r#type::from_type(
                &EntityType::OAK_BOAT,
                CENTER,
                &target,
                root.entity_uuid,
            );
            assert!(target.add_entity_silent(other));
        }
        source.save().await?;
        let result =
            root.teleport_and_return(CENTER, None, None, &target, super::TeleportCause::Command);
        assert_eq!(result.is_none(), duplicate);
        assert_eq!(source.pending_portal_teleports.len(), 1);
        let carrier = target
            .get_entity_by_uuid(root.entity_uuid)
            .ok_or("missing boat")?;
        if !duplicate {
            assert!(target.discard_entity(carrier.as_ref()));
        }
        let pos = pig.get_entity().chunk_pos.load();
        source.remove_entities_in_chunks([pos]).await;
        assert!(source.get_entity_by_uuid(id).is_some());
        source_server.tick_players_and_network().await?;
        assert!(source.pending_portal_teleports.is_empty());
        assert!(source.get_entity_by_uuid(id).is_none());
        let rider = target
            .get_entity_by_uuid(id)
            .ok_or("passenger did not arrive")?;
        assert!(!carrier.get_entity().has_passengers());
        assert!(!rider.get_entity().has_vehicle());
        assert_eq!(rider.get_entity().pos.load(), landing);
        target.save().await?;
        source.save().await?;
        source.level.shutdown().await;
        target.level.shutdown().await;

        let pos = Vector2::new(0, 0);
        let (_reader, reopened) = vehicle_world(&from).await?;
        let chunk = reopened.level.load_entity_chunk(pos).await?;
        assert!(
            reopened
                .activate_entity_chunk(&chunk)
                .ok_or("source activation failed")?
                .is_empty()
        );
        reopened.level.shutdown().await;
        let reader = test_support::server(&to).await?;
        let reopened = reader.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunk = reopened.level.load_entity_chunk(pos).await?;
        assert_eq!(
            reopened
                .activate_entity_chunk(&chunk)
                .ok_or("destination activation failed")?
                .len(),
            1 + usize::from(duplicate)
        );
        let saved = reopened
            .get_entity_by_uuid(id)
            .ok_or("missing saved passenger")?;
        assert!(!saved.get_entity().has_vehicle());
        assert_eq!(saved.get_entity().pos.load(), landing);
        assert_eq!(
            reopened.get_entity_by_uuid(root.entity_uuid).is_some(),
            duplicate
        );
        reopened.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_passenger_retries_without_portal_entry_requirements() -> TestResult {
    use crate::entity::boss::wither::WitherEntity;
    use pumpkin_data::dimension::Dimension;

    for deferred in [false, true] {
        let from = tempfile::tempdir()?;
        let to = tempfile::tempdir()?;
        let (source_server, source) = vehicle_world(&from).await?;
        // Outside a regional turn the direct move runs immediately, but the
        // passenger must wait for the destination owner when scheduling is on.
        let server =
            test_support::server_with(&to, |config| config.world.region_tick_scheduler = deferred)
                .await?;
        let target = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let boat = Arc::new(BoatEntity::new(Entity::new(
            source.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        let rider = WitherEntity::new(Entity::new(source.clone(), CENTER, &EntityType::WITHER));
        assert!(!rider.can_use_portal());
        assert!(source.spawn_entity(boat.clone()));
        assert!(source.spawn_entity(rider.clone()));
        let root = boat.get_entity();
        let id = rider.get_entity().entity_uuid;
        assert!(root.add_passenger_forced(boat.clone(), rider.clone()));
        prepare_portal_regions(&source, &target).await?;
        source.save().await?;
        assert!(
            root.teleport_and_return(CENTER, None, None, &target, super::TeleportCause::Command)
                .is_some()
        );
        assert_eq!(source.pending_portal_teleports.len(), usize::from(deferred));
        assert_eq!(source.get_entity_by_uuid(id).is_some(), deferred);
        source_server.tick_players_and_network().await?;
        assert!(source.pending_portal_teleports.is_empty());
        assert!(source.entities.load().is_empty());
        let carrier = target
            .get_entity_by_uuid(root.entity_uuid)
            .ok_or("lost boat")?;
        let moved = target.get_entity_by_uuid(id).ok_or("lost Wither")?;
        assert_mounted(carrier.get_entity(), moved.get_entity());
        target.save().await?;
        source.save().await?;
        source.level.shutdown().await;
        target.level.shutdown().await;

        let (_reader, reopened) = vehicle_world(&from).await?;
        let pos = Vector2::new(0, 0);
        let chunk = reopened.level.load_entity_chunk(pos).await?;
        assert!(
            reopened
                .activate_entity_chunk(&chunk)
                .ok_or("activation failed")?
                .is_empty()
        );
        reopened.level.shutdown().await;
        let reader = test_support::server(&to).await?;
        let reopened = reader.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunk = reopened.level.load_entity_chunk(pos).await?;
        assert_eq!(
            reopened
                .activate_entity_chunk(&chunk)
                .ok_or("activation failed")?
                .len(),
            2
        );
        let carrier = reopened
            .get_entity_by_uuid(root.entity_uuid)
            .ok_or("lost saved boat")?;
        let moved = reopened.get_entity_by_uuid(id).ok_or("lost saved Wither")?;
        assert_mounted(carrier.get_entity(), moved.get_entity());
        reopened.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_living_mount_survives_a_busy_destination_uuid() -> TestResult {
    let from = tempfile::tempdir()?;
    let to = tempfile::tempdir()?;
    let (_source_server, source) = vehicle_world(&from).await?;
    let (_target_server, target) = vehicle_world(&to).await?;
    let mount = PigEntity::new(Entity::new(source.clone(), CENTER, &EntityType::PIG));
    let rider = PigEntity::new(Entity::new(source.clone(), CENTER, &EntityType::PIG));
    assert!(source.spawn_entity(mount.clone()));
    assert!(source.spawn_entity(rider.clone()));
    let root = mount.get_entity();
    assert!(root.add_passenger_forced(mount.clone(), rider.clone()));
    prepare_portal_regions(&source, &target).await?;
    source.save().await?;
    let transfer =
        || root.teleport_and_return(CENTER, None, None, &target, super::TeleportCause::Command);
    with_reserved_uuid(&target, root.entity_uuid, || {
        assert!(transfer().is_none());
        assert_mounted(root, rider.get_entity());
        assert!(!root.is_removed() && !rider.get_entity().is_removed());
        assert!(target.entities.load().is_empty());
    });
    assert!(transfer().is_some());
    assert!(source.entities.load().is_empty());
    target.save().await?;
    source.save().await?;
    source.level.shutdown().await;
    target.level.shutdown().await;
    let (_reader, reopened) = vehicle_world(&from).await?;
    let chunk = reopened
        .level
        .load_entity_chunk(root.chunk_pos.load())
        .await?;
    assert!(
        reopened
            .activate_entity_chunk(&chunk)
            .ok_or("activation failed")?
            .is_empty()
    );
    reopened.level.shutdown().await;
    assert_reopened_riders(&to, root.entity_uuid, &[rider.get_entity().entity_uuid]).await
}

struct RedirectCargo(AtomicBool, Vector3<f64>);
impl EventRwHandler<EntityTeleportEvent> for RedirectCargo {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityTeleportEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            assert!(!self.0.swap(true, Ordering::SeqCst));
            event.to_position = self.1;
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirected_cargo_resumes_in_the_approved_region_without_replaying_the_event() -> TestResult
{
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;

    for (cause, local) in [
        (super::TeleportCause::NetherPortal, false),
        (super::TeleportCause::Command, false),
        (super::TeleportCause::Command, true),
    ] {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let target = if local {
            source.clone()
        } else {
            server.create_world("redirect".into(), Dimension::OVERWORLD)
        };
        let exit = CENTER.add_raw(4096.0, 0.0, 0.0);
        let initial = BlockPos::floored_v(CENTER).chunk_position();
        let redirected = BlockPos::floored_v(exit).chunk_position();
        for (world, pos) in [
            (&source, initial),
            (&target, initial),
            (&target, redirected),
        ] {
            if world.level.is_chunk_loaded(&pos) {
                continue;
            }
            world
                .level
                .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        let cart = Arc::new(AbstractMinecart::new(
            source.clone(),
            CENTER,
            MinecartType::Chest,
        ));
        assert!(source.spawn_entity(cart.clone()));
        let entity = cart.get_entity();
        source.maintain_regions().await?;
        target.maintain_regions().await?;
        assert_ne!(
            target
                .regions()
                .region_at(initial)
                .ok_or("missing original region")?,
            target
                .regions()
                .region_at(redirected)
                .ok_or("missing redirected region")?
        );
        let listener = Arc::new(RedirectCargo(AtomicBool::new(false), exit));
        server
            .plugin_manager
            .register_blocking::<EntityTeleportEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        let route = target
            .regions()
            .region_at(redirected)
            .ok_or("missing redirected region")?;
        let held = target.regions().owner(route)?.begin(route).await?;
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_rider_transfer(&source, &target, cart.clone(), CENTER, cause),
        )
        .await??;
        assert_eq!(entity.pos.load(), CENTER);
        drop(held);
        assert!(listener.0.load(Ordering::SeqCst));
        assert!(!entity.is_removed());
        assert_eq!(source.pending_portal_teleports.len(), 1);
        if !local && cause == super::TeleportCause::Command {
            let reservation = target
                .reserve_vehicle_transfer(entity.entity_uuid)
                .ok_or("UUID already reserved")?;
            server.tick_players_and_network().await?;
            assert!(!entity.is_removed());
            assert_eq!(source.pending_portal_teleports.len(), 1);
            drop(reservation);
        }
        server.tick_players_and_network().await?;
        if cause == super::TeleportCause::NetherPortal {
            assert!(!entity.is_removed());
            assert_eq!(source.pending_portal_teleports.len(), 1);
            source.drain_pending_portal_teleports().await?;
        }
        assert_eq!(entity.is_removed(), !local);
        assert!(source.pending_portal_teleports.is_empty());
        let moved = target
            .get_entity_by_uuid(entity.entity_uuid)
            .ok_or("missing redirected cart")?;
        assert_eq!(moved.get_entity().pos.load(), exit);
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirected_command_keeps_its_rider_seated_until_admission() -> TestResult {
    use crate::entity::chested_mount;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;

    for kind in [
        &EntityType::PIG,
        &EntityType::DONKEY,
        &EntityType::HOPPER_MINECART,
    ] {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let target = server.create_world("redirect".into(), Dimension::OVERWORLD);
        let exit = CENTER.add_raw(4096.0, 0.0, 0.0);
        let chunk = BlockPos::floored_v(exit).chunk_position();
        target
            .level
            .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        let (rider, cart) = if kind == &EntityType::HOPPER_MINECART {
            let spawn_cart = |kind| -> Arc<dyn EntityBase> {
                let cart = Arc::new(AbstractMinecart::new(source.clone(), CENTER, kind));
                assert!(source.spawn_entity(cart.clone()));
                cart
            };
            let cart = spawn_cart(MinecartType::Rideable);
            let hopper = spawn_cart(MinecartType::Hopper);
            assert!(
                cart.get_entity()
                    .add_passenger_forced(cart.clone(), hopper.clone())
            );
            (hopper, cart)
        } else {
            portal_rider_fixture(&source, true, kind == &EntityType::DONKEY)
        };
        let entity = rider.get_entity();
        let id = entity.entity_uuid;
        prepare_portal_regions(&source, &target).await?;
        let listener = Arc::new(RedirectCargo(AtomicBool::new(false), exit));
        server
            .plugin_manager
            .register_blocking::<EntityTeleportEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        run_rider_transfer(
            &source,
            &target,
            rider.clone(),
            CENTER,
            super::TeleportCause::Command,
        )
        .await?;
        assert!(listener.0.load(Ordering::SeqCst));
        assert_eq!(source.pending_portal_teleports.len(), 1);
        {
            let _reservation = if kind != &EntityType::PIG {
                None
            } else {
                Some(
                    target
                        .reserve_vehicle_transfer(id)
                        .ok_or("UUID already reserved")?,
                )
            };
            let inventory = chested_mount(rider.as_ref()).map(|horse| horse.inventory());
            assert_eq!(inventory.is_some(), kind == &EntityType::DONKEY);
            let edit = rider
                .cast_any()
                .downcast_ref::<AbstractMinecart>()
                .and_then(AbstractMinecart::container)
                .and_then(|inventory| inventory.begin_transfer());
            assert_eq!(edit.is_some(), kind == &EntityType::HOPPER_MINECART);
            source.drain_command_transfers().await?;
            assert_mounted(cart.get_entity(), entity);
            assert!(!entity.is_removed());
            assert!(source.get_entity_by_uuid(id).is_some());
            assert!(target.get_entity_by_uuid(id).is_none());
            assert_eq!(source.pending_portal_teleports.len(), 1);
        }
        source.drain_command_transfers().await?;
        assert!(source.pending_portal_teleports.is_empty());
        assert!(!cart.get_entity().has_passengers());
        assert!(source.get_entity_by_uuid(id).is_none());
        let moved = target.get_entity_by_uuid(id).ok_or("missing rider")?;
        assert_eq!(moved.get_entity().pos.load(), exit);
        assert!(!moved.get_entity().has_vehicle());
        assert_eq!(moved.get_entity().entity_type, kind);
        if kind == &EntityType::DONKEY {
            assert_donkey_cargo(moved.as_ref())?;
        }
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_rider_command_survives_departure_but_not_a_new_seat() -> TestResult {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;

    struct RedirectPair(i32, Vector3<f64>, Vector3<f64>);
    impl EventRwHandler<EntityTeleportEvent> for RedirectPair {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.to_position = if event.entity_id == self.0 {
                    self.1
                } else {
                    self.2
                };
            })
        }
    }

    for remount in [false, true] {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let target = server.create_world("redirect".into(), Dimension::OVERWORLD);
        let cart_exit = CENTER.add_raw(4096.0, 0.0, 0.0);
        let rider_exit = cart_exit.add_raw(2.0, 0.0, 0.0);
        let chunk = BlockPos::floored_v(cart_exit).chunk_position();
        target
            .level
            .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        let (rider, cart) = portal_rider_fixture(&source, true, true);
        let other = Arc::new(AbstractMinecart::new(
            source.clone(),
            CENTER,
            MinecartType::Rideable,
        ));
        assert!(source.spawn_entity(other.clone()));
        prepare_portal_regions(&source, &target).await?;
        server
            .plugin_manager
            .register_blocking::<EntityTeleportEvent, _>(
                Arc::new(RedirectPair(
                    cart.get_entity().entity_id,
                    cart_exit,
                    rider_exit,
                )),
                EventPriority::Normal,
                None,
            );
        for entity in [&cart, &rider] {
            run_rider_transfer(
                &source,
                &target,
                entity.clone(),
                CENTER,
                super::TeleportCause::Command,
            )
            .await?;
        }
        assert_eq!(source.pending_portal_teleports.len(), 2);
        let base = rider.get_entity();
        if remount {
            cart.get_entity().remove_passenger_sync(base.entity_id);
            assert!(
                other
                    .get_entity()
                    .add_passenger_forced(other.clone(), rider.clone())
            );
        }
        source.drain_command_transfers().await?;
        assert!(source.pending_portal_teleports.is_empty());
        let cart_id = cart.get_entity().entity_uuid;
        assert!(source.get_entity_by_uuid(cart_id).is_none());
        let moved = target.get_entity_by_uuid(cart_id).ok_or("missing cart")?;
        assert_eq!(moved.get_entity().pos.load(), cart_exit);
        assert!(!moved.get_entity().has_passengers());
        let id = base.entity_uuid;
        if remount {
            assert!(target.get_entity_by_uuid(id).is_none());
            assert!(source.get_entity_by_uuid(id).is_some());
            assert_mounted(other.get_entity(), base);
            assert_donkey_cargo(rider.as_ref())?;
        } else {
            assert!(source.get_entity_by_uuid(id).is_none());
            let arrived = target.get_entity_by_uuid(id).ok_or("missing donkey")?;
            assert_eq!(arrived.get_entity().pos.load(), rider_exit);
            assert!(!arrived.get_entity().has_vehicle());
            assert_donkey_cargo(arrived.as_ref())?;
        }
        server.shutdown().await;
    }
    Ok(())
}

struct TemporarySeat {
    rider: Arc<dyn EntityBase>,
    original: Arc<dyn EntityBase>,
    other: Arc<dyn EntityBase>,
    fired: AtomicBool,
}

impl TemporarySeat {
    fn replace_and_release(&self) {
        assert!(!self.fired.swap(true, Ordering::SeqCst));
        let rider = self.rider.get_entity();
        let request = rider.teleport_revision();
        self.original
            .get_entity()
            .remove_passenger_sync(rider.entity_id);
        let other = self.other.get_entity();
        assert!(other.add_passenger_forced(self.other.clone(), self.rider.clone()));
        other.remove_passenger_sync(rider.entity_id);
        assert_eq!(rider.teleport_revision(), request);
    }
}

impl EventRwHandler<EntityTeleportEvent> for TemporarySeat {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        _: &'a mut EntityTeleportEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.replace_and_release() })
    }
}

impl EventRwHandler<EntityDismountEvent> for TemporarySeat {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        _: &'a mut EntityDismountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.replace_and_release() })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn releasing_a_new_seat_during_a_callback_does_not_restore_the_old_command() -> TestResult {
    use pumpkin_data::dimension::Dimension;

    for during_exit in [false, true] {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let target = server.create_world("temporary_seat".into(), Dimension::OVERWORLD);
        let (rider, original) = portal_rider_fixture(&source, true, true);
        let other = Arc::new(AbstractMinecart::new(
            source.clone(),
            CENTER,
            MinecartType::Rideable,
        ));
        assert!(source.spawn_entity(other.clone()));
        prepare_portal_regions(&source, &target).await?;
        let listener = Arc::new(TemporarySeat {
            rider: rider.clone(),
            original,
            other,
            fired: AtomicBool::new(false),
        });
        if during_exit {
            server
                .plugin_manager
                .register_blocking::<EntityDismountEvent, _>(
                    listener.clone(),
                    EventPriority::Normal,
                    None,
                );
        } else {
            server
                .plugin_manager
                .register_blocking::<EntityTeleportEvent, _>(
                    listener.clone(),
                    EventPriority::Normal,
                    None,
                );
        }
        run_rider_transfer(
            &source,
            &target,
            rider.clone(),
            CENTER,
            super::TeleportCause::Command,
        )
        .await?;
        assert!(listener.fired.load(Ordering::SeqCst));
        assert!(source.pending_portal_teleports.is_empty());
        let base = rider.get_entity();
        assert!(!base.has_vehicle());
        assert!(!listener.original.get_entity().has_passengers());
        assert!(!listener.other.get_entity().has_passengers());
        assert!(source.get_entity_by_uuid(base.entity_uuid).is_some());
        assert!(target.get_entity_by_uuid(base.entity_uuid).is_none());
        assert_donkey_cargo(rider.as_ref())?;
        server.shutdown().await;
    }
    Ok(())
}

struct ChangeTransferOnExit {
    rider: Arc<dyn EntityBase>,
    replacement: Option<Arc<World>>,
    inventory: Mutex<Option<Arc<pumpkin_inventory::inventory::SimpleInventory>>>,
    fired: AtomicBool,
}
impl EventRwHandler<EntityDismountEvent> for ChangeTransferOnExit {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityDismountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let entity = self.rider.get_entity();
            assert_eq!(event.entity_id, entity.entity_id);
            if self.fired.swap(true, Ordering::SeqCst) {
                return;
            }
            if let Some(target) = &self.replacement {
                assert!(
                    entity
                        .teleport_and_return(
                            CENTER,
                            None,
                            None,
                            target,
                            super::TeleportCause::Command
                        )
                        .is_none()
                );
            } else {
                let horse = crate::entity::chested_mount(self.rider.as_ref()).unwrap();
                *self
                    .inventory
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(horse.inventory());
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirected_command_rechecks_the_request_and_cargo_after_exit_events() -> TestResult {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;

    for replace in [false, true] {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let target = server.create_world("redirect".into(), Dimension::OVERWORLD);
        let exit = CENTER.add_raw(4096.0, 0.0, 0.0);
        let chunk = BlockPos::floored_v(exit).chunk_position();
        target
            .level
            .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        let (rider, cart) = portal_rider_fixture(&source, true, true);
        prepare_portal_regions(&source, &target).await?;
        let listener = Arc::new(ChangeTransferOnExit {
            rider: rider.clone(),
            replacement: replace.then(|| target.clone()),
            inventory: Mutex::default(),
            fired: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<EntityDismountEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .plugin_manager
            .register_blocking::<EntityTeleportEvent, _>(
                Arc::new(RedirectCargo(AtomicBool::new(false), exit)),
                EventPriority::Normal,
                None,
            );
        run_rider_transfer(
            &source,
            &target,
            rider.clone(),
            CENTER,
            super::TeleportCause::Command,
        )
        .await?;
        source.drain_command_transfers().await?;
        assert!(listener.fired.load(Ordering::SeqCst));
        assert_mounted(cart.get_entity(), rider.get_entity());
        assert_eq!(source.pending_portal_teleports.len(), 1);
        drop(
            listener
                .inventory
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        source.drain_command_transfers().await?;
        assert!(source.pending_portal_teleports.is_empty());
        let moved = target
            .get_entity_by_uuid(rider.get_entity().entity_uuid)
            .ok_or("missing donkey")?;
        assert_eq!(
            moved.get_entity().pos.load(),
            if replace { CENTER } else { exit }
        );
        assert_donkey_cargo(moved.as_ref())?;
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reserved_donkey_portal_transfer_preserves_saddle_and_cargo() -> TestResult {
    use super::portal::{PortalDestination, TeleportTransition};
    use crate::entity::{
        ai::test_support::world_in_dimension, passive::abstract_horse::AbstractHorse,
    };
    use pumpkin_data::{data_component_impl::EquipmentSlot, dimension::Dimension, item::Item};
    use pumpkin_inventory::Inventory;
    let folder = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&folder).await?;
    let other = tempfile::tempdir()?;
    let destination = world_in_dimension(&other, Dimension::THE_NETHER);
    let donkey = cargo_donkey(&world);
    donkey.mob_entity.read_legacy_saddle(true);
    assert!(world.spawn_entity(donkey.clone()));
    let entity = donkey.get_entity();
    entity.portal_cooldown.store(300, Ordering::Relaxed);
    prepare_portal_regions(&world, &destination).await?;
    world
        .queue_portal_teleport(
            entity.entity_id,
            entity.teleport_revision(),
            super::TeleportCause::NetherPortal,
            PortalDestination::Ready(TeleportTransition::absolute(
                destination.clone(),
                CENTER,
                None,
                None,
            )),
        )
        .await;
    let pending = world
        .pending_portal_teleports
        .pop()
        .ok_or("missing portal request")?;
    let ticket = Arc::downgrade(pending.destination.as_ref().ok_or("missing exit ticket")?);
    world.pending_portal_teleports.push(pending);
    {
        let _reservation = destination
            .try_claim_entity_uuid(entity.entity_uuid)
            .unwrap();
        world.drain_pending_portal_teleports().await?;
        assert!(!entity.is_removed());
        assert_eq!(donkey.inventory().get_stack(0).item, &Item::DIAMOND);
        assert!(!donkey.mob_entity.is_slot_empty(&EquipmentSlot::SADDLE));
        assert_eq!(world.pending_portal_teleports.len(), 1);
        assert!(ticket.upgrade().is_some());
    }
    world.drain_pending_portal_teleports().await?;
    assert!(entity.is_removed());
    assert!(world.pending_portal_teleports.is_empty());
    assert!(ticket.upgrade().is_none());
    let moved = destination
        .get_entity_by_uuid(entity.entity_uuid)
        .ok_or("missing transferred donkey")?;
    let mob = moved.get_mob().ok_or("missing mob")?;
    assert!(!mob.get_mob_entity().is_slot_empty(&EquipmentSlot::SADDLE));
    let stack = mob
        .as_abstract_horse()
        .ok_or("missing mount")?
        .inventory()
        .get_stack(0);
    assert_eq!((stack.item, stack.item_count), (&Item::DIAMOND, 1));
    destination.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_donkey_cargo_prevents_dimension_transfer() -> TestResult {
    check_donkey_portal_motion(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_world_teleport_cancels_the_busy_donkey_retry() -> TestResult {
    check_donkey_portal_motion(true).await
}

async fn check_donkey_portal_motion(leave: bool) -> TestResult {
    use super::portal::NetherPortal;
    use crate::entity::{
        ai::test_support::world_in_dimension, passive::abstract_horse::AbstractHorse,
    };
    use crate::plugin::api::events::player::player_teleport::TeleportCause;
    use pumpkin_data::{block_properties::HorizontalAxis, data_component_impl::EquipmentSlot};
    use pumpkin_data::{dimension::Dimension, item::Item};
    use pumpkin_inventory::Inventory;
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&folder).await?;
    let other = tempfile::tempdir()?;
    let destination = world_in_dimension(&other, Dimension::THE_NETHER);
    activate_origin_chunk(&world);
    let origin = BlockPos::floored_v(CENTER);
    NetherPortal::build_portal_frame(&world, origin, HorizontalAxis::X);
    assert!(
        NetherPortal::get_on_axis(&world, &origin, HorizontalAxis::X)
            .is_some_and(|portal| portal.was_already_valid())
    );
    let donkey = cargo_donkey(&world);
    donkey.mob_entity.read_legacy_saddle(true);
    assert!(world.spawn_entity(donkey.clone()));
    let inventory = donkey.inventory();
    let entity = donkey.get_entity();
    entity.portal_cooldown.store(300, Ordering::Relaxed);
    prepare_portal_regions(&world, &destination).await?;
    world
        .queue_portal_teleport(
            entity.entity_id,
            entity.teleport_revision(),
            TeleportCause::NetherPortal,
            super::portal::PortalDestination::Ready(super::portal::TeleportTransition::absolute(
                destination.clone(),
                CENTER,
                None,
                None,
            )),
        )
        .await;
    world.drain_pending_portal_teleports().await?;
    assert!(!entity.is_removed());
    assert_eq!(inventory.get_stack(0).item, &Item::DIAMOND);
    assert_eq!(world.pending_portal_teleports.len(), 1);
    if leave {
        assert!(
            entity
                .teleport_and_return(
                    CENTER.add_raw(0.2, 0.0, 0.0),
                    None,
                    None,
                    &world,
                    TeleportCause::Command
                )
                .is_some()
        );
    } else {
        entity.set_pos(CENTER.add_raw(1.0, 0.0, 0.0));
    }
    drop(inventory);
    if leave {
        world.drain_pending_portal_teleports().await?;
        assert!(!entity.is_removed());
        assert!(world.pending_portal_teleports.is_empty());
        assert!(destination.get_entity_by_uuid(entity.entity_uuid).is_none());
        assert_eq!(donkey.inventory().get_stack(0).item, &Item::DIAMOND);
        destination.level.shutdown().await;
        world.level.shutdown().await;
        return Ok(());
    }
    let equipment = donkey
        .get_living_entity()
        .ok_or("missing donkey equipment")?
        .entity_equipment
        .clone();
    world.drain_pending_portal_teleports().await?;
    assert!(!entity.is_removed());
    assert_eq!(world.pending_portal_teleports.len(), 1);
    drop(equipment);
    world.drain_pending_portal_teleports().await?;
    assert!(entity.is_removed());
    assert!(world.pending_portal_teleports.is_empty());
    let moved = destination
        .get_entity_by_uuid(entity.entity_uuid)
        .ok_or("missing transferred donkey")?;
    assert!(
        !moved
            .get_mob()
            .ok_or("missing mob")?
            .get_mob_entity()
            .is_slot_empty(&EquipmentSlot::SADDLE)
    );
    let horse = moved
        .get_mob()
        .and_then(|mob| mob.as_abstract_horse())
        .ok_or("missing mount")?;
    let stack = horse.inventory().get_stack(0);
    assert_eq!((stack.item, stack.item_count), (&Item::DIAMOND, 1));
    destination.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_animal_input_does_not_survive_a_lock_during_the_first_frame() -> TestResult {
    use crate::plugin::player::player_input::PlayerInputEvent;

    struct Lock;
    impl EventRwHandler<PlayerInputEvent> for Lock {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInputEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.player.set_movement_locked(true);
                event.player.set_movement_locked(false);
            })
        }
    }
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (driver, _packets) = bedrock_rider(&server, &world, "Driver").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    let mount = pig.get_entity();
    mount.add_passenger_silently(pig.clone(), driver.clone());
    assert_mounted(mount, driver.get_entity());

    server
        .plugin_manager
        .register_blocking::<PlayerInputEvent, _>(Arc::new(Lock), EventPriority::Normal, None);
    client.handle_player_auth_input(&driver, animal_input(mount, 10, 90.0, true), &server);
    assert_eq!(driver.mount_input(), None);
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_players_reset_fall_distance_on_both_editions() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (driver, _peer) = java_rider(&server, &world, "Driver")?;
    let (rider, _packets) = bedrock_rider(&server, &world, "Rider").await?;
    let boat = mounted_java_boat(&world, &driver, CENTER);
    boat.get_entity()
        .add_passenger_silently(boat.clone(), rider.clone());
    assert!(
        driver
            .get_entity()
            .get_controlled_vehicle()
            .is_some_and(|vehicle| std::ptr::eq(vehicle.get_entity(), boat.get_entity()))
    );
    assert!(rider.get_entity().get_controlled_vehicle().is_none());
    for player in [&driver, &rider] {
        assert_mounted(boat.get_entity(), player.get_entity());
        player.get_entity().fall_distance.store(9.0);
    }
    crate::entity::ride_tick_riders(boat.as_ref());
    let distances = [&driver, &rider].map(|player| {
        assert_mounted(boat.get_entity(), player.get_entity());
        player.get_entity().fall_distance.load()
    });
    assert_eq!(distances, [0.0, 0.0]);
    let client = rider.client.bedrock().ok_or("missing Bedrock client")?;
    client.clear_player();
    client.close().await;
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cushion_cannot_bypass_the_boarding_cooldown() -> TestResult {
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
    assert!(!player.get_entity().has_vehicle());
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
    let (bedrock, _packets) = bedrock_rider(&server, &world, "BedrockRider").await?;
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
    bedrock
        .client
        .bedrock()
        .ok_or("missing Bedrock client")?
        .handle_interaction(
            &bedrock,
            &SInteract {
                action: InteractAction::StopRiding,
                target_runtime_id: VarULong(boat.get_entity().entity_id as u64),
                position: None,
            },
        );
    assert!(!bedrock.get_entity().has_vehicle());
    assert!(!boat.get_entity().has_passengers());
    world.level.shutdown().await;
    Ok(())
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
    let mut consumed = Vec::new();
    for legacy in [false, true] {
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
        consumed.push(if legacy {
            boat.vehicle.damage_with_context(5.0, None)
        } else {
            boat.damage(boat.as_ref(), 5.0, DamageType::GENERIC)
        });
        assert!(boat.get_entity().is_removed());
        assert_eq!(boat.vehicle.get_hurt_time(), 0);
    }
    assert_eq!(consumed, [true, true]);
    shutdown_vehicle_world(&world).await;
    Ok(())
}

struct PreventVehicleDamage;

impl EventRwHandler<VehicleDamageEvent> for PreventVehicleDamage {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut VehicleDamageEvent,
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
        crate::entity::vehicle::minecart::MinecartType::Rideable,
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

#[tokio::test]
async fn chunk_activation_keeps_rejected_marker_passengers_as_separate_roots() -> TestResult {
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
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
        let pos = Vector2::new(0, 0);
        world.level.spawn_entity_generation(pos);
        let chunk = world
            .level
            .get_entity_chunk_sync(&pos)
            .ok_or("missing entity chunk")?;
        *chunk.data.lock().unwrap_or_else(PoisonError::into_inner) = records;
        world.activate_entity_chunk(&chunk).ok_or("already active")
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
    let live = std::iter::once(pos).collect();
    world.begin_cargo_capture();
    let (mut groups, busy) = world.capture_entity_chunks(&entities, &live, None, false);
    assert!(busy.is_empty());
    let destinations = world
        .prepare_entity_destinations(&mut groups, &mut rustc_hash::FxHashSet::default())
        .await;
    world.save_entities_by_chunk(destinations, groups, &live, false);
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
    shutdown_vehicle_world(&world).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callback_remount_keeps_both_editions_linked() -> TestResult {
    use pumpkin_protocol::java::{
        client::play::{CKeepAlive, CSetPassengers},
        packet_decoder::TCPNetworkDecoder,
    };
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (java, peer) = java_rider(&server, &world, "Notch")?;
    let (bedrock, mut packets) = bedrock_rider(&server, &world, "Steve").await?;
    for player in [&java, &bedrock] {
        watch_vehicle_chunk(player)?;
    }
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let rider = mount_pig(&world, &(boat.clone() as Arc<dyn EntityBase>));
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
    let mut passengers = Vec::new();
    for raw in
        outbound_packets_before_marker(&mut decoder, CSetPassengers::to_id(CURRENT_MC_VERSION))
            .await?
    {
        let mut data = raw.payload.as_ref();
        if data.get_var_int()?.0 == boat.get_entity().entity_id {
            assert_eq!(data.get_var_int()?.0, 1);
            passengers.push(data.get_var_int()?.0);
            assert!(data.is_empty());
        }
    }
    let links = bedrock_links(&mut packets, boat.get_entity().entity_id)?;
    let link = (i64::from(rider.get_entity().entity_id), 1);
    assert_eq!(passengers, [rider.get_entity().entity_id; 2]);
    assert_eq!(links, [link, link]);
    shutdown_vehicle_world(&world).await;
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
        crate::entity::vehicle::minecart::MinecartType::Rideable,
    ));
    cart.get_entity().set_rotation(-90.0, 0.0);
    world.spawn_entity(cart.clone());
    let rider = mount_pig(&world, &cart);
    rider.get_entity().set_pose(EntityPose::Crouching);
    server
        .plugin_manager
        .register_blocking::<EntityPoseChangeEvent, _>(
            Arc::new(LowerFloor(world)),
            EventPriority::Normal,
            None,
        );
    assert!(rider.get_entity().stop_riding());
    assert_eq!(rider.get_entity().pos.load(), CENTER.add_raw(0.0, 0.0, 1.0));
    Ok(())
}

pub async fn shutdown_vehicle_world(world: &World) {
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

fn riding_flags_of(payload: &[u8], id: i32) -> Option<i64> {
    flag_word_of(
        payload,
        id,
        pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key::FLAGS,
    )
}

pub fn flag_word_of(payload: &[u8], id: i32, key: u32) -> Option<i64> {
    use pumpkin_protocol::{bedrock::client::CSetActorData, codec::var_ulong::VarULong};
    CSetActorData::long_field(
        payload,
        VarULong(id as u64),
        pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
        key,
    )
    .ok()?
}

pub fn queued_riding_flags(packets: &mut BedrockQueue, id: i32) -> Vec<i64> {
    queued_flag_words(packets, id)
        .into_iter()
        .map(|(primary, _)| primary)
        .collect()
}

pub fn queued_flag_words(packets: &mut BedrockQueue, id: i32) -> Vec<(i64, Option<i64>)> {
    use pumpkin_protocol::{
        Packet,
        bedrock::client::{CSetActorData, set_actor_data::entity_data_key},
    };
    let mut flags = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((kind, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(kind) == CSetActorData::PACKET_ID
            && let Some(primary) = riding_flags_of(&payload, id)
        {
            flags.push((
                primary,
                flag_word_of(&payload, id, entity_data_key::FLAGS_TWO),
            ));
        }
    }
    flags
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_saddle_survives_leash_and_sprint_updates() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (viewer, mut packets) = bedrock_rider(&server, &world, "Handler").await?;
    mark_origin_chunk_sent(&viewer);
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    pig.mob_entity.read_legacy_saddle(true);
    assert!(world.spawn_entity(pig.clone()));
    let entity = pig.get_entity();
    let saddle = 1i64 << entity_data_flag::SADDLED;
    let leash = 1i64 << entity_data_flag::LEASHED;
    let sprint = 1i64 << entity_data_flag::SPRINTING;
    world.entity_tracker.update_all(&world);
    while packets.try_recv().is_ok() {}
    for (flag, expected) in [(leash, saddle | leash), (sprint, saddle | leash | sprint)] {
        if flag == leash {
            assert!(entity.leash_to(viewer.clone()));
        } else {
            entity.set_sprinting(true);
        }
        world.entity_tracker.update_all(&world);
        let flags = queued_riding_flags(&mut packets, entity.entity_id);
        assert!(flags.first().is_some_and(|word| word & flag != 0));
        assert_eq!(
            flags.last().map(|word| word & (saddle | leash | sprint)),
            Some(expected)
        );
        world.entity_tracker.update_all(&world);
        assert!(queued_riding_flags(&mut packets, entity.entity_id).is_empty());
    }
    shutdown_vehicle_world(&world).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_dismount_retries_interrupted_flags_on_a_clean_player_tracker_tick() -> TestResult {
    use crate::{entity::player::Player, plugin::server::packet::PacketSentEvent};
    use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key;
    use pumpkin_protocol::{Packet, bedrock::client::CSetActorData};

    use pumpkin_protocol::bedrock::client::set_actor_data::{MetadataValue, SyncedActorDataList};
    use std::sync::atomic::AtomicUsize;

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
    let (player, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    mark_origin_chunk_sent(&player);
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
    while packets.try_recv().is_ok() {}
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
    let before = queued_riding_flags(&mut packets, player.entity_id());
    player.get_entity().synched_data.clear_dirty();
    world.entity_tracker.update_all(&world);
    let repair = queued_riding_flags(&mut packets, player.entity_id());
    world.entity_tracker.update_all(&world);
    let subsequent = queued_riding_flags(&mut packets, player.entity_id());
    // Both obsolete flags were rejected at enqueue. Only the nested sender got through.
    assert_eq!(before, [flags]);
    assert_eq!(repair, [flags]);
    assert!(subsequent.is_empty());
    shutdown_vehicle_world(&world).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_switch_does_not_wait_for_a_java_seat_teleport() -> TestResult {
    use pumpkin_data::item_stack::ItemStack;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    mark_origin_chunk_sent(&player);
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
        bedrock_link_sequence(&mut packets)?,
        [(first, rider, 1), (first, rider, 0), (second, rider, 1)]
    );
    assert!(!boats[0].get_entity().has_passengers());
    assert!(boats[1].get_entity().remove_passenger(player.entity_id()));
    assert!(pending().is_some_and(|(_, pos)| pos == player.get_entity().pos.load()));
    shutdown_vehicle_world(&world).await;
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
    shutdown_vehicle_world(&world).await;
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
    let boat = || {
        Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )))
    };
    let legacy = boat();
    let vehicles: [Arc<dyn EntityBase>; 3] = [
        boat(),
        Arc::new(AbstractMinecart::new(
            world.clone(),
            CENTER,
            MinecartType::Rideable,
        )),
        legacy.clone(),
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
        let absorbed = if vehicle.get_entity().entity_id == legacy.get_entity().entity_id {
            legacy.vehicle.damage_with_context(5.0, None)
        } else {
            vehicle.damage(vehicle.as_ref(), 5.0, DamageType::GENERIC)
        };
        assert!(vehicle.get_entity().is_removed());
        assert!(absorbed);
    }
    assert!(vehicle_drops(&world).is_empty());
    shutdown_vehicle_world(&world).await;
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
    shutdown_vehicle_world(&world).await;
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
        shutdown_vehicle_world(level).await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_platform_callback_supersedes_cargo_teleport() -> TestResult {
    use crate::world::{BlockFlags, portal::PortalType};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;

    struct Redirect(Arc<dyn EntityBase>, Arc<World>);
    impl EventRwHandler<BlockBreakEvent> for Redirect {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut BlockBreakEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert!(
                    self.0
                        .get_entity()
                        .teleport_and_return(
                            CENTER.add_raw(4.0, 0.0, 0.0),
                            None,
                            None,
                            &self.1,
                            super::TeleportCause::Command
                        )
                        .is_some()
                );
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = portal_server(&folder, true).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let end = server.get_world_from_dimension(&Dimension::THE_END);
    let cart: Arc<dyn EntityBase> = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Chest,
    ));
    assert!(world.spawn_entity(cart.clone()));
    let spawn = BlockPos::new(100, 50, 0);
    for pos in [spawn, spawn.add(0, 0, -2)] {
        let chunk = pos.chunk_position();
        end.level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    }
    end.set_block_state(&spawn, Block::STONE.default_state.id, BlockFlags::empty());
    let transition = PortalType::end_destination(&world, end.clone(), cart.as_ref())
        .await
        .ok_or("missing End destination")?;
    server.plugin_manager.register_blocking(
        Arc::new(Redirect(cart.clone(), world.clone())),
        EventPriority::Normal,
        None,
    );
    Entity::complete_portal_teleport(
        &world,
        &cart,
        super::TeleportCause::EndPortal,
        transition,
        None,
    );
    let base = cart.get_entity();
    assert_eq!(base.pos.load(), CENTER.add_raw(4.0, 0.0, 0.0));
    assert!(world.get_entity_by_uuid(base.entity_uuid).is_some());
    assert!(end.get_entity_by_uuid(base.entity_uuid).is_none());
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_cart_rejects_replaced_portal_world() -> TestResult {
    use super::portal::TeleportTransition;
    use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let nether = || {
        let server = server.clone();
        tokio::task::spawn_blocking(move || {
            server.try_create_world_with_seed("other".into(), Dimension::THE_NETHER, Some(12))
        })
    };
    let other = nether().await??;
    let cart: Arc<dyn EntityBase> = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Chest,
    ));
    assert!(world.spawn_entity(cart.clone()));
    let base = cart.get_entity();
    let id = base.entity_uuid;
    let handle = cart.get_container_inventory().ok_or("missing inventory")?;
    handle.set_stack(0, ItemStack::new(2, &Item::EMERALD));
    let transition = TeleportTransition::absolute(other.clone(), CENTER, None, None);
    assert!(handle.update_stack(0, &mut |_| {
        Entity::complete_portal_teleport(
            &world,
            &cart,
            super::TeleportCause::NetherPortal,
            transition.clone(),
            None,
        );
        true
    }));
    drop(handle);
    assert_eq!(world.pending_portal_teleports.len(), 1);
    prepare_portal_regions(&world, &other).await?;
    let closing = other.transfers_open.try_write().unwrap();
    world.drain_pending_portal_teleports().await?;
    assert_eq!(world.pending_portal_teleports.len(), 1);
    drop(closing);
    let admission = other.transfers_open.read().await;
    assert!(server.unload_world("other").await.is_err());
    drop(admission);
    server.unload_world("other").await?;
    let new_world = nether().await??;
    world.drain_pending_portal_teleports().await?;
    assert!(world.pending_portal_teleports.is_empty());
    assert!(world.get_entity_by_uuid(id).is_some());
    assert!(other.get_entity_by_uuid(id).is_none());
    assert!(new_world.get_entity_by_uuid(id).is_none());
    world.save().await?;
    new_world.level.shutdown().await;
    world.level.shutdown().await;
    let (_reader, reopened) = vehicle_world(&folder).await?;
    let chunk = reopened.level.get_entity_chunk(base.chunk_pos.load()).await;
    reopened
        .activate_entity_chunk(&chunk)
        .ok_or("already active")?;
    let saved = reopened
        .get_entity_by_uuid(id)
        .ok_or("missing source cart")?;
    let cargo = saved.get_container_inventory().unwrap().get_stack(0);
    assert_eq!((cargo.item, cargo.item_count), (&Item::EMERALD, 2));
    reopened.level.shutdown().await;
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
    Entity::complete_portal_teleport(&world, &pig, TeleportCause::EndPortal, transition, None);
    assert!(listener.2.load(Ordering::Relaxed));
    assert_eq!(end.get_block(&spawn), &Block::AIR);
    for x in -2..=2 {
        for z in -2..=2 {
            assert_eq!(end.get_block(&spawn.add(x, -2, z)), &Block::OBSIDIAN);
        }
    }
    let source = world
        .get_entity_by_id(pig.get_entity().entity_id)
        .ok_or("pig left source world")?;
    assert!(Arc::ptr_eq(&source, &pig));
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
async fn sibling_teleport_keeps_an_arrived_passenger_at_its_new_destination() -> TestResult {
    use pumpkin_data::dimension::Dimension;

    struct MoveFirstPassenger {
        target: Arc<World>,
        first: uuid::Uuid,
        second: i32,
        exit: Vector3<f64>,
    }

    impl EventRwHandler<EntityTeleportEvent> for MoveFirstPassenger {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_id == self.second {
                    let first = self.target.get_entity_by_uuid(self.first).unwrap();
                    self.target
                        .request_plugin_teleport(first, self.exit, None, None)
                        .unwrap();
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server =
        test_support::server_with(&folder, |config| config.world.region_tick_scheduler = false)
            .await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let target = server.create_world("arrival".into(), Dimension::OVERWORLD);
    prepare_portal_regions(&source, &target).await?;
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        source.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(source.spawn_entity(boat.clone()));
    let first = mount_pig(&source, &boat);
    let second = mount_pig(&source, &boat);
    let exit = CENTER.add_raw(5.0, 0.0, 0.0);
    server.plugin_manager.register_blocking(
        Arc::new(MoveFirstPassenger {
            target: target.clone(),
            first: first.get_entity().entity_uuid,
            second: second.get_entity().entity_id,
            exit,
        }),
        EventPriority::Normal,
        None,
    );
    assert!(
        boat.get_entity()
            .teleport_and_return(CENTER, None, None, &target, super::TeleportCause::Command)
            .is_some()
    );
    let carrier = target
        .get_entity_by_uuid(boat.get_entity().entity_uuid)
        .ok_or("lost boat")?;
    let front = target
        .get_entity_by_uuid(first.get_entity().entity_uuid)
        .ok_or("lost first passenger")?;
    let back = target
        .get_entity_by_uuid(second.get_entity().entity_uuid)
        .ok_or("lost second passenger")?;
    crate::entity::ride_tick_riders(carrier.as_ref());
    assert_eq!(front.get_entity().pos.load(), exit);
    assert!(!front.get_entity().has_vehicle());
    assert!(
        !carrier
            .get_entity()
            .has_passenger(front.get_entity().entity_id)
    );
    assert_mounted(carrier.get_entity(), back.get_entity());
    assert_eq!(carrier.get_entity().get_indirect_passengers().count(), 1);
    server.shutdown().await;
    Ok(())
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
            None,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_link_observer_cannot_publish_a_superseded_mount_or_exit() -> TestResult {
    use crate::plugin::server::packet::PacketSentEvent;
    use pumpkin_protocol::{Packet, bedrock::client::CSetActorLink};
    struct Reverse(Arc<PigEntity>, Arc<BoatEntity>, AtomicBool);
    impl EventRwHandler<PacketSentEvent> for Reverse {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetActorLink::PACKET_ID
                    && self.2.swap(false, Ordering::Relaxed)
                {
                    if self.0.get_entity().has_vehicle() {
                        self.1
                            .get_entity()
                            .remove_passenger_sync(self.0.get_entity().entity_id);
                    } else {
                        assert!(Entity::start_riding(self.0.clone(), self.1.clone(), true));
                    }
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (viewer, mut packets) = bedrock_rider(&server, &world, "Viewer").await?;
    mark_origin_chunk_sent(&viewer);

    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(boat.clone()));
    assert!(world.spawn_entity(pig.clone()));
    let listener = Arc::new(Reverse(pig.clone(), boat.clone(), AtomicBool::new(true)));
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    let carrier = i64::from(boat.get_entity().entity_id);
    let id = pig.get_entity().entity_id;
    assert!(!Entity::start_riding(pig.clone(), boat.clone(), true));
    assert_eq!(
        bedrock_link_sequence(&mut packets)?,
        [(carrier, i64::from(id), 0)]
    );
    assert!(Entity::start_riding(pig.clone(), boat.clone(), true));
    assert_eq!(
        bedrock_link_sequence(&mut packets)?,
        [(carrier, i64::from(id), 1)]
    );
    listener.2.store(true, Ordering::Relaxed);
    boat.get_entity().remove_passenger_sync(id);
    assert_mounted(boat.get_entity(), pig.get_entity());
    assert_eq!(
        bedrock_link_sequence(&mut packets)?,
        [(carrier, i64::from(id), 1)]
    );
    // Promoting a second rider during its link callback must replace role 2 with 1.
    let rear = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(rear.clone()));
    listener.2.store(true, Ordering::Relaxed);
    assert!(Entity::start_riding(rear.clone(), boat.clone(), true));
    assert_eq!(
        bedrock_link_sequence(&mut packets)?,
        [
            (carrier, i64::from(id), 0),
            (carrier, i64::from(rear.get_entity().entity_id), 1),
        ]
    );
    shutdown_vehicle_world(&world).await;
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

fn confirm_login_destination(
    player: &crate::entity::player::Player,
    destination: Vector3<f64>,
) -> TestResult {
    use pumpkin_protocol::java::server::play::SConfirmTeleport;
    let (teleport_id, position) = player
        .awaiting_teleport
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .copied()
        .ok_or("missing teleport")?;
    assert_eq!(position, destination);
    let client = player.client.java().ok_or("missing Java client")?;
    client.handle_confirm_teleport(
        player,
        &SConfirmTeleport {
            teleport_id,
            position,
            yaw: player.get_entity().yaw.load(),
            pitch: player.get_entity().pitch.load(),
        },
    );
    assert!(
        player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    assert_eq!(player.position(), destination);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_placement_yields_to_a_local_teleport_after_spawn_selection() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Traveler")?;
    let entity = player.get_entity();
    let visit = player.world_visit();
    let epoch = player.chunk_send_epoch.load(Ordering::Acquire);
    let destination = CENTER.add_raw(3.0, 5.0, 0.0);
    // Complete a plugin teleport after selecting the spawn but before placing it.
    assert!(player.request_teleport_to(
        destination,
        Some(77.0),
        Some(15.0),
        super::TeleportCause::Plugin
    ));
    let last = entity.last_pos.load();
    assert!(!world.place_login_player(&player, visit, epoch, CENTER, 0.0, 0.0));
    assert_eq!(player.position(), destination);
    assert_eq!((entity.yaw.load(), entity.pitch.load()), (77.0, 15.0));
    assert_eq!(entity.last_pos.load(), last);
    confirm_login_destination(&player, destination)?;
    player.client.java().ok_or("missing Java client")?.close();
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_java_position_preserves_a_world_change_requested_by_its_listener() -> TestResult {
    use crate::plugin::api::events::player::player_teleport::{PlayerTeleportEvent, TeleportCause};
    use pumpkin_data::dimension::Dimension;
    use std::time::Duration;

    struct MoveOnLogin(Arc<World>, AtomicBool);
    impl EventRwHandler<PlayerTeleportEvent> for MoveOnLogin {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.cause == TeleportCause::Unknown && !self.1.swap(true, Ordering::SeqCst) {
                    assert!(
                        event
                            .player
                            .teleport_with_cause(
                                CENTER,
                                None,
                                None,
                                self.0.clone(),
                                TeleportCause::Plugin
                            )
                            .is_some()
                    );
                }
            })
        }
    }

    for before_login_packet in [false, true] {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let target = server.create_world("login".into(), Dimension::OVERWORLD);
        let (player, _peer) = java_rider(&server, &source, "Traveler")?;
        player.get_entity().set_pos(CENTER);
        prepare_portal_regions(&source, &target).await?;
        let listener = Arc::new(MoveOnLogin(target.clone(), AtomicBool::new(false)));
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        let route = source
            .regions()
            .region_at(Vector2::new(0, 0))
            .ok_or("missing source region")?;
        let held = source.regions().owner(route)?.begin(route).await?;
        let wire_id = player.teleport_id_count.load(Ordering::Acquire);
        let generation = player.position_teleport_generation();
        let revision = player.get_entity().teleport_revision();
        if before_login_packet {
            assert!(
                player
                    .teleport_with_cause(CENTER, None, None, target.clone(), TeleportCause::Plugin)
                    .is_some()
            );
            // The earlier callback already queued the request; do not queue it twice.
            listener.1.store(true, Ordering::SeqCst);
        }
        player.send_initial_teleport(
            CENTER,
            0.0,
            0.0,
            revision,
            player.chunk_send_epoch.load(Ordering::Acquire),
        );
        assert!(listener.1.load(Ordering::SeqCst));
        assert_ne!(player.teleport_id_count.load(Ordering::Acquire), wire_id);
        assert_eq!(player.position_teleport_generation(), generation);
        assert_eq!(
            player.get_entity().teleport_revision(),
            revision.wrapping_add(1)
        );
        drop(held);
        tokio::time::timeout(Duration::from_secs(5), async {
            while target.get_player_by_uuid(player.gameprofile.id).is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(Arc::ptr_eq(&player.world(), &target));
        player.client.java().ok_or("missing Java client")?.close();
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_packet_during_dismount_preserves_the_world_change_generation() -> TestResult {
    use pumpkin_data::dimension::Dimension;

    struct LoginOnExit {
        player: std::sync::Weak<crate::entity::player::Player>,
        request: u64,
        epoch: u32,
        sent: AtomicBool,
    }
    impl EventRwHandler<EntityDismountEvent> for LoginOnExit {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntityDismountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                // The transfer has captured the source generation and will
                // validate it again after this callback returns.
                let player = self.player.upgrade().unwrap();
                let wire_id = player.teleport_id_count.load(Ordering::Acquire);
                player.send_initial_teleport(player.position(), 0.0, 0.0, self.request, self.epoch);
                assert_ne!(player.teleport_id_count.load(Ordering::Acquire), wire_id);
                self.sent.store(true, Ordering::Release);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let target = server.create_world("arrival".into(), Dimension::OVERWORLD);
    let (player, _peer) = java_rider(&server, &source, "Traveler")?;
    player.get_entity().set_pos(CENTER);
    prepare_portal_regions(&source, &target).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        source.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(source.spawn_entity(boat.clone()));
    assert!(
        boat.get_entity()
            .add_passenger_forced(boat.clone(), player.clone())
    );
    let listener = Arc::new(LoginOnExit {
        player: Arc::downgrade(&player),
        request: player.get_entity().teleport_revision(),
        epoch: player.chunk_send_epoch.load(Ordering::Acquire),
        sent: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    let destination = CENTER.add_raw(3.0, 5.0, 0.0);
    assert!(
        player
            .teleport_world_with_cause(
                target.clone(),
                destination,
                None,
                None,
                super::TeleportCause::Plugin
            )
            .await
    );
    assert!(listener.sent.load(Ordering::Acquire));
    assert!(Arc::ptr_eq(&player.world(), &target));
    assert_eq!(player.position(), destination);
    assert!(!source.entity_tracker.has_entity_with_id(player.entity_id()));
    assert!(target.entity_tracker.has_entity_with_id(player.entity_id()));
    confirm_login_destination(&player, destination)?;
    player.client.java().ok_or("missing Java client")?.close();
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_teleports_preserve_the_arrival_and_mount_while_source_chunks_unload() -> TestResult {
    use crate::entity::player::VehicleTransfer;
    use pumpkin_data::dimension::Dimension;
    use std::time::Duration;
    use tokio::sync::oneshot;

    let folder = tempfile::tempdir()?;
    let server =
        test_support::server_with(&folder, |config| config.world.region_tick_scheduler = false)
            .await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let target = server.create_world("arrival".into(), Dimension::OVERWORLD);
    let (player, _peer) = java_rider(&server, &source, "Traveler")?;
    player.get_entity().set_pos(CENTER);
    prepare_portal_regions(&source, &target).await?;
    let destination = CENTER.add_raw(3.0, 5.0, 0.0);
    let request = player.get_entity().teleport_revision();
    let epoch = player.chunk_send_epoch.load(Ordering::Acquire);
    // unload_watched_chunks takes this lock after reserving the arrival ID.
    let (ready, locked) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    let held = player.clone();
    let barrier = tokio::task::spawn_blocking(move || {
        let _sender = held
            .chunk_sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _ = ready.send(());
        let _ = resume.blocking_recv();
    });
    locked.await?;
    let cart = Arc::new(AbstractMinecart::new(
        target.clone(),
        destination,
        MinecartType::Rideable,
    ));
    assert!(target.spawn_entity(cart.clone()));
    let transfer = player
        .transfer_with_vehicle(
            super::portal::TeleportTransition::absolute(target.clone(), destination, None, None),
            super::TeleportCause::NetherPortal,
            Some(crate::entity::TransferredSeat::capture(
                cart.get_entity(),
                Arc::default(),
            )),
            VehicleTransfer::capture(&player, &source, player.get_entity().riding_revision()),
        )
        .ok_or("missing source rider")?;
    let transfer = tokio::spawn(transfer);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !player.is_changing_dimension.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    let arrival = player.teleport_id_count.load(Ordering::Acquire);
    assert!(source.get_player_by_uuid(player.gameprofile.id).is_none());
    assert_eq!(player.chunk_send_epoch.load(Ordering::Acquire), epoch);
    let revision = player.get_entity().teleport_revision();
    player.send_initial_teleport(CENTER, 0.0, 0.0, request, epoch);
    let stale = CENTER.add_raw(-2.0, 1.0, 0.0);
    assert!(!player.request_teleport_to(stale, None, None, super::TeleportCause::Plugin));
    source.request_plugin_teleport(player.clone(), stale, None, None)?;
    assert_eq!(player.position(), CENTER);
    assert_eq!(player.get_entity().teleport_revision(), revision);
    assert_eq!(player.teleport_id_count.load(Ordering::Acquire), arrival);
    let _ = release.send(());
    barrier.await?;
    transfer.await?;
    assert!(Arc::ptr_eq(&player.world(), &target));
    assert!(
        target
            .get_player_by_uuid(player.gameprofile.id)
            .is_some_and(|registered| Arc::ptr_eq(&registered, &player))
    );
    assert!(target.entity_tracker.has_entity_with_id(player.entity_id()));
    assert_eq!(player.position(), destination);
    confirm_login_destination(&player, destination)?;
    target.maintain_regions().await?;
    target.drain_pending_portal_teleports().await?;
    assert_mounted(cart.get_entity(), player.get_entity());
    player.client.java().ok_or("missing Java client")?.close();
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_does_not_republish_a_player_after_a_completed_world_change() -> TestResult {
    use crate::plugin::api::events::player::player_teleport::{PlayerTeleportEvent, TeleportCause};
    use pumpkin_data::dimension::Dimension;

    struct MoveDuringLogin(Arc<World>, AtomicBool);
    impl EventRwHandler<PlayerTeleportEvent> for MoveDuringLogin {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.cause == TeleportCause::Unknown && !self.1.swap(true, Ordering::SeqCst) {
                    assert!(
                        event
                            .player
                            .teleport_world_with_cause(
                                self.0.clone(),
                                CENTER,
                                None,
                                None,
                                TeleportCause::Plugin,
                            )
                            .await
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server =
        test_support::server_with(&folder, |config| config.world.region_tick_scheduler = false)
            .await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let target = server.create_world("login".into(), Dimension::OVERWORLD);
    let (player, mut peer) = java_rider(&server, &source, "Traveler")?;
    let drain =
        tokio::spawn(async move { tokio::io::copy(&mut peer, &mut tokio::io::sink()).await });
    player.get_entity().set_pos(CENTER);
    player.has_played_before.store(true, Ordering::Relaxed);
    prepare_portal_regions(&source, &target).await?;
    let listener = Arc::new(MoveDuringLogin(target.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    assert!(
        source
            .spawn_java_player(&server.basic_config, &player, &server)
            .await
    );
    assert!(listener.1.load(Ordering::SeqCst));
    assert!(Arc::ptr_eq(&player.world(), &target));
    assert!(!source.entity_tracker.has_entity_with_id(player.entity_id()));
    assert!(target.entity_tracker.has_entity_with_id(player.entity_id()));
    player.client.java().ok_or("missing Java client")?.close();
    drain.abort();
    server.shutdown().await;
    Ok(())
}

async fn read_login_packets(
    peer: tokio::io::DuplexStream,
    expected: [i32; 3],
) -> Result<Vec<i32>, pumpkin_protocol::PacketDecodeError> {
    use pumpkin_protocol::java::client::play::CKeepAlive;
    let mut decoder = pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder::new(
        tokio::io::BufReader::new(peer),
    );
    let mut packets = Vec::new();
    loop {
        let raw = decoder.get_raw_packet().await?;
        if raw.id == CKeepAlive::to_id(CURRENT_MC_VERSION)
            && raw.payload.as_ref().get_i64_be()? == 73
        {
            return Ok(packets);
        }
        if expected.contains(&raw.id) {
            packets.push(raw.id);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_chunk_callback_preserves_the_new_world_position_and_packet_order() -> TestResult {
    use crate::{
        net::java::CChunkData,
        plugin::{
            api::events::player::player_teleport::TeleportCause, world::chunk_send::ChunkSend,
        },
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::java::client::play::{CKeepAlive, CPlayerPosition, CRespawn};

    struct ChangeOnChunk {
        player: std::sync::Weak<crate::entity::player::Player>,
        target: Arc<World>,
        destination: Vector3<f64>,
        moved: AtomicBool,
    }
    impl EventRwHandler<ChunkSend> for ChangeOnChunk {
        fn handle<'a>(&'a self, _: &'a Arc<Server>, _: &'a mut ChunkSend) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if !self.moved.swap(true, Ordering::SeqCst) {
                    let player = self.player.upgrade().unwrap();
                    assert!(
                        player
                            .teleport_world_with_cause(
                                self.target.clone(),
                                self.destination,
                                None,
                                None,
                                TeleportCause::Plugin
                            )
                            .await
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server =
        test_support::server_with(&folder, |config| config.world.region_tick_scheduler = false)
            .await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let target = server.create_world("chunk_login".into(), Dimension::OVERWORLD);
    let (player, peer) = java_rider(&server, &source, "Traveler")?;
    let client = player.client.java().ok_or("missing Java client")?;
    client.set_player(player.clone());
    player.get_entity().set_pos(CENTER);
    player.has_played_before.store(true, Ordering::Relaxed);
    prepare_portal_regions(&source, &target).await?;
    let destination = CENTER.add_raw(3.0, 5.0, 0.0);
    let listener = Arc::new(ChangeOnChunk {
        player: Arc::downgrade(&player),
        target: target.clone(),
        destination,
        moved: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    let revision = player.get_entity().teleport_revision();
    let respawn = CRespawn::to_id(CURRENT_MC_VERSION);
    let data = CChunkData::to_id(CURRENT_MC_VERSION);
    let position = CPlayerPosition::to_id(CURRENT_MC_VERSION);
    let read = read_login_packets(peer, [respawn, data, position]);
    let login = async {
        assert!(
            source
                .spawn_java_player(&server.basic_config, &player, &server)
                .await
        );
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
    };
    let ((), packets) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(login, read)
    })
    .await?;
    assert_eq!(packets?, [respawn, data, position]);
    assert!(listener.moved.load(Ordering::SeqCst));
    assert_eq!(player.position(), destination);
    assert_eq!(
        player.get_entity().teleport_revision(),
        revision.wrapping_add(1)
    );
    assert!(Arc::ptr_eq(&player.world(), &target));
    assert!(!source.entity_tracker.has_entity_with_id(player.entity_id()));
    assert!(target.entity_tracker.has_entity_with_id(player.entity_id()));
    client.clear_player();
    client.close();
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn world_change_listener_can_replace_an_in_progress_request() -> TestResult {
    use crate::plugin::api::events::player::player_teleport::{PlayerTeleportEvent, TeleportCause};
    use pumpkin_data::dimension::Dimension;

    struct ReplaceWorld(Arc<World>);
    impl EventRwHandler<PlayerTeleportEvent> for ReplaceWorld {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.cause == TeleportCause::Command {
                    // Enter the second request before the first releases its reservation.
                    assert!(
                        event
                            .player
                            .teleport_world_with_cause(
                                self.0.clone(),
                                CENTER,
                                None,
                                None,
                                TeleportCause::Plugin,
                            )
                            .await
                    );
                    tokio::task::yield_now().await;
                }
            })
        }
    }

    for (regional, bedrock) in [(false, false), (false, true), (true, false), (true, true)] {
        let folder = tempfile::tempdir()?;
        let server = test_support::server_with(&folder, |config| {
            config.world.region_tick_scheduler = regional
        })
        .await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let first = server.create_world("first".into(), Dimension::OVERWORLD);
        let target = server.create_world("second".into(), Dimension::OVERWORLD);
        let (player, _drain, _packets) = if bedrock {
            let (player, packets) = bedrock_rider(&server, &source, "Notch").await?;
            (player, None, Some(packets))
        } else {
            let (player, mut peer) = java_rider(&server, &source, "Notch")?;
            let drain =
                tokio::spawn(
                    async move { tokio::io::copy(&mut peer, &mut tokio::io::sink()).await },
                );
            (player, Some(drain), None)
        };
        player.get_entity().set_pos(CENTER);
        prepare_portal_regions(&source, &first).await?;
        prepare_portal_regions(&source, &target).await?;
        server.plugin_manager.register_blocking(
            Arc::new(ReplaceWorld(target.clone())),
            EventPriority::Normal,
            None,
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            assert!(
                !player
                    .teleport_world_with_cause(
                        first.clone(),
                        CENTER,
                        None,
                        None,
                        TeleportCause::Command
                    )
                    .await
            );
            while !target.entity_tracker.has_entity_with_id(player.entity_id()) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(Arc::ptr_eq(&player.world(), &target));
        assert!(source.get_player_by_uuid(player.gameprofile.id).is_none());
        assert!(first.get_player_by_uuid(player.gameprofile.id).is_none());
        if let Some(client) = player.client.bedrock() {
            client.clear_player();
            client.close().await;
        } else if let Some(client) = player.client.java() {
            client.close();
        }
        server.shutdown().await;
    }
    Ok(())
}

struct ReplacePendingMount {
    target: std::sync::Weak<dyn EntityBase>,
    exit: Vector3<f64>,
    entered: AtomicBool,
    dismounted: AtomicBool,
}

impl ReplacePendingMount {
    fn register(server: &Server, target: &Arc<dyn EntityBase>, exit: Vector3<f64>) -> Arc<Self> {
        use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;
        let listener = Arc::new(ReplacePendingMount {
            target: Arc::downgrade(target),
            exit,
            entered: AtomicBool::new(false),
            dismounted: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<EntityMountEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .plugin_manager
            .register_blocking::<EntityDismountEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        listener
    }
}

impl EventRwHandler<crate::plugin::api::events::entity::entity_mount::EntityMountEvent>
    for ReplacePendingMount
{
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        _: &'a mut crate::plugin::api::events::entity::entity_mount::EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.entered.store(true, Ordering::SeqCst);
            let target = self.target.upgrade().unwrap();
            let world = target.get_entity().world.load_full();
            world
                .request_plugin_teleport(target, self.exit, None, None)
                .unwrap();
        })
    }
}

impl EventRwHandler<EntityDismountEvent> for ReplacePendingMount {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityDismountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.dismounted.store(true, Ordering::SeqCst);
            event.cancelled = true;
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_teleport_of_rider_or_vehicle_supersedes_a_pending_mount() -> TestResult {
    for bedrock in [false, true] {
        for before_mount in [false, true] {
            for move_vehicle in [false, true] {
                check_superseded_mount(bedrock, before_mount, move_vehicle).await?;
            }
        }
    }
    Ok(())
}

async fn check_superseded_mount(
    bedrock: bool,
    before_mount: bool,
    move_vehicle: bool,
) -> TestResult {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let exit = CENTER.add_raw(4096.0, 0.0, 0.0);
    let remote = BlockPos::floored_v(exit).chunk_position();
    for pos in [BlockPos::floored_v(CENTER).chunk_position(), remote] {
        world
            .level
            .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
    }
    let (player, _peer, _packets) = if bedrock {
        let (player, packets) = bedrock_rider(&server, &world, "Traveler").await?;
        (player, None, Some(packets))
    } else {
        let (player, peer) = java_rider(&server, &world, "Traveler")?;
        (player, Some(peer), None)
    };
    let rider = player.get_entity();
    rider.set_pos(CENTER);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    let target: Arc<dyn EntityBase> = if move_vehicle {
        boat.clone()
    } else {
        player.clone()
    };
    let listener = ReplacePendingMount::register(&server, &target, exit);
    world.maintain_regions().await?;
    let route = world
        .regions()
        .region_at(remote)
        .ok_or("missing remote region")?;
    let held = world.regions().owner(route)?.begin(route).await?;
    let seat = rider.riding_revision();
    world.queue_pending_mount(
        crate::entity::TransferredSeat::capture(boat.get_entity(), Arc::default()),
        &player,
        player.position_teleport_generation(),
        rider.passenger_revision(),
        super::TeleportCause::Command,
    );
    if before_mount {
        world
            .run_entity_transition(
                target.clone(),
                world.clone(),
                BlockPos::floored_v(CENTER),
                Vec::new(),
                move |world, entity| {
                    world.request_plugin_teleport(entity.clone(), exit, None, None)
                },
            )
            .await?
            .ok_or("missing player turn")??;
    }
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        world.drain_command_transfers(),
    )
    .await??;
    assert_eq!(listener.entered.load(Ordering::SeqCst), !before_mount);
    assert_eq!(rider.riding_revision(), seat);
    assert!(!boat.get_entity().has_passengers());
    assert!(!rider.has_vehicle());
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while target.get_entity().pos.load() != exit {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(!listener.dismounted.load(Ordering::SeqCst));
    if move_vehicle {
        assert_eq!(rider.pos.load(), CENTER);
    }
    if let Some(client) = player.client.bedrock() {
        client.clear_player();
        client.close().await;
    } else if let Some(client) = player.client.java() {
        client.close();
    }
    server.shutdown().await;
    Ok(())
}

struct ReplacePlayerCommand {
    player: std::sync::Weak<crate::entity::player::Player>,
    exit: Vector3<f64>,
    on_dismount: bool,
    causes: Mutex<Vec<super::TeleportCause>>,
    dismounted: AtomicBool,
}

impl ReplacePlayerCommand {
    fn request(&self) {
        let player = self.player.upgrade().unwrap();
        let world = player.get_entity().world.load_full();
        world
            .request_plugin_teleport(player, self.exit, None, None)
            .unwrap();
    }
}

impl EventRwHandler<crate::plugin::api::events::player::player_teleport::PlayerTeleportEvent>
    for ReplacePlayerCommand
{
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::player::player_teleport::PlayerTeleportEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.causes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(event.cause);
            if !self.on_dismount && event.cause == super::TeleportCause::Command {
                self.request();
            }
        })
    }
}

impl EventRwHandler<EntityDismountEvent> for ReplacePlayerCommand {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        _: &'a mut EntityDismountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            assert!(!self.dismounted.swap(true, Ordering::SeqCst));
            if self.on_dismount {
                self.request();
            }
        })
    }
}

async fn run_mounted_player_teleport(
    world: &Arc<World>,
    player: &Arc<crate::entity::player::Player>,
    correction: bool,
) -> TestResult {
    use pumpkin_util::math::position::BlockPos;

    let destination = CENTER.add_raw(2.0, 0.0, 0.0);
    let target = player.clone();
    world
        .run_entity_transition(
            player.clone(),
            world.clone(),
            BlockPos::floored_v(destination),
            Vec::new(),
            move |world, _| {
                let cause = super::TeleportCause::Command;
                if correction {
                    assert!(!target.request_teleport_to(destination, None, None, cause));
                } else {
                    assert!(
                        target
                            .teleport_with_cause(destination, None, None, world.clone(), cause)
                            .is_none()
                    );
                }
            },
        )
        .await?
        .ok_or("player transfer did not run")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_player_teleport_yields_to_a_newer_regional_request() -> TestResult {
    use crate::plugin::api::events::player::player_teleport::{PlayerTeleportEvent, TeleportCause};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;

    for (bedrock, on_dismount, correction) in [
        (false, false, false),
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
        (true, false, true),
        (true, true, true),
    ] {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let exit = CENTER.add_raw(4096.0, 0.0, 0.0);
        let remote = BlockPos::floored_v(exit).chunk_position();
        for pos in [BlockPos::floored_v(CENTER).chunk_position(), remote] {
            world
                .level
                .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        let (player, _java_peer, _bedrock_packets) = if bedrock {
            let (player, packets) = bedrock_rider(&server, &world, "Notch").await?;
            (player, None, Some(packets))
        } else {
            let (player, peer) = java_rider(&server, &world, "Notch")?;
            (player, Some(peer), None)
        };
        let rider = player.get_entity();
        rider.set_pos(CENTER);
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), player.clone())
        );
        let before = rider.pos.load();
        let listener = Arc::new(ReplacePlayerCommand {
            player: Arc::downgrade(&player),
            exit,
            on_dismount,
            causes: Mutex::default(),
            dismounted: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<PlayerTeleportEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .plugin_manager
            .register_blocking::<EntityDismountEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        world.maintain_regions().await?;
        let route = world
            .regions()
            .region_at(remote)
            .ok_or("missing remote region")?;
        let held = world.regions().owner(route)?.begin(route).await?;
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_mounted_player_teleport(&world, &player, correction),
        )
        .await??;
        assert_eq!(rider.pos.load(), before);
        assert_eq!(rider.has_vehicle(), !on_dismount);
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while rider.pos.load() != exit {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(!rider.has_vehicle());
        assert!(listener.dismounted.load(Ordering::SeqCst));
        assert_eq!(
            *listener
                .causes
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            [TeleportCause::Command, TeleportCause::Plugin]
        );
        if let Some(client) = player.client.bedrock() {
            client.clear_player();
            client.close().await;
        }
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn player_command_teleport_keeps_a_new_seat() -> TestResult {
    check_player_teleport_seat(false, PortalRemount::Allowed, true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_world_player_command_yields_to_a_listener_seat() -> TestResult {
    use crate::plugin::api::events::player::player_teleport::PlayerTeleportEvent;
    use pumpkin_data::dimension::Dimension;

    struct Board(Arc<dyn EntityBase>, bool, AtomicBool);
    impl EventRwHandler<PlayerTeleportEvent> for Board {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert!(!self.2.swap(true, Ordering::SeqCst));
                let boat = self.0.get_entity();
                assert!(boat.add_passenger_forced(self.0.clone(), event.player.clone()));
                if self.1 {
                    boat.remove_passenger_sync(event.player.get_entity().entity_id);
                }
            })
        }
    }

    for (bedrock, temporary) in [(false, false), (true, false), (false, true), (true, true)] {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let target = server.create_world("command".into(), Dimension::OVERWORLD);
        let (player, _peer, _packets) = if bedrock {
            let (player, packets) = bedrock_rider(&server, &source, "Notch").await?;
            (player, None, Some(packets))
        } else {
            let (player, peer) = java_rider(&server, &source, "Notch")?;
            (player, Some(peer), None)
        };
        player.get_entity().set_pos(CENTER);
        let boat = Arc::new(BoatEntity::new(Entity::new(
            source.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(source.spawn_entity(boat.clone()));
        prepare_portal_regions(&source, &target).await?;
        let listener = Arc::new(Board(boat.clone(), temporary, AtomicBool::new(false)));
        server
            .plugin_manager
            .register_blocking::<PlayerTeleportEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        assert!(
            !player
                .teleport_world_with_cause(
                    target.clone(),
                    CENTER,
                    None,
                    None,
                    super::TeleportCause::Command
                )
                .await
        );
        assert!(listener.2.load(Ordering::SeqCst));
        assert!(Arc::ptr_eq(&player.world(), &source));
        assert!(target.get_player_by_uuid(player.gameprofile.id).is_none());
        if temporary {
            assert!(!player.get_entity().has_vehicle());
            assert!(!boat.get_entity().has_passengers());
        } else {
            assert_mounted(boat.get_entity(), player.get_entity());
        }
        if let Some(client) = player.client.bedrock() {
            client.clear_player();
            client.close().await;
        }
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_item_command_yields_to_a_newer_local_teleport() -> TestResult {
    use crate::entity::item::ItemEntity;
    use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};

    struct MoveItem(Arc<ItemEntity>, Arc<World>, Vector3<f64>);
    impl EventRwHandler<EntityTeleportEvent> for MoveItem {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntityTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.get_entity().teleport(self.2, None, None, &self.1);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let target = server.create_world("item".into(), Dimension::OVERWORLD);
    let cart = Arc::new(AbstractMinecart::new(
        source.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    let item = Arc::new(ItemEntity::new(
        Entity::new(source.clone(), CENTER, &EntityType::ITEM),
        ItemStack::new(1, &Item::DIAMOND),
    ));
    assert!(source.spawn_entity(cart.clone()));
    assert!(source.spawn_entity(item.clone()));
    assert!(
        cart.get_entity()
            .add_passenger_forced(cart.clone(), item.clone())
    );
    prepare_portal_regions(&source, &target).await?;
    let exit = CENTER.add_raw(2.0, 0.0, 0.0);
    server
        .plugin_manager
        .register_blocking::<EntityTeleportEvent, _>(
            Arc::new(MoveItem(item.clone(), source.clone(), exit)),
            EventPriority::Normal,
            None,
        );
    run_rider_transfer(
        &source,
        &target,
        item.clone(),
        CENTER,
        super::TeleportCause::Command,
    )
    .await?;
    let base = item.get_entity();
    assert_mounted(cart.get_entity(), base);
    assert_eq!(base.pos.load(), exit);
    assert!(source.get_entity_by_uuid(base.entity_uuid).is_some());
    assert!(target.get_entity_by_uuid(base.entity_uuid).is_none());
    server.shutdown().await;
    Ok(())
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
            None,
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
        None,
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
    check_link_retry(LinkRetry::LeaveRange).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkRetry {
    Repair,
    Cancel,
    Remount,
    LeaveRange,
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

struct ShuffleSeats {
    boat: Arc<dyn EntityBase>,
    front: i32,
    rear: Arc<PigEntity>,
    shuffling: AtomicBool,
    attempts: std::sync::atomic::AtomicUsize,
    action: LinkRetry,
}
impl EventRwHandler<PacketSentEvent> for ShuffleSeats {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{
            Packet, bedrock::client::CSetActorLink, codec::var_long::VarLong, serial::PacketRead,
        };
        Box::pin(async move {
            if event.packet_id != CSetActorLink::PACKET_ID {
                return;
            }
            let rear = self.rear.get_entity().entity_id;
            let mut data = event.payload.as_ref();
            if VarLong::read(&mut data).is_err()
                || VarLong::read(&mut data).ok().map(|id| id.0) != Some(i64::from(rear))
            {
                return;
            }
            // Ignore independent seat promotions while provoking a stale repair.
            if self.shuffling.load(Ordering::Relaxed) {
                event.cancelled = true;
                return;
            }
            let board = |rider: Arc<dyn EntityBase>| {
                assert!(Entity::start_riding(rider, self.boat.clone(), true));
            };
            let attempt = self.attempts.fetch_add(1, Ordering::Relaxed);
            self.shuffling.store(attempt < 2, Ordering::Relaxed);
            match attempt {
                0 => self.boat.get_entity().remove_passenger_sync(self.front),
                1 => {
                    event.cancelled = self.action == LinkRetry::Cancel;
                    board(event.player.clone());
                }
                2 if self.action == LinkRetry::Remount => {
                    self.boat.get_entity().remove_passenger_sync(rear);
                    board(self.rear.clone());
                }
                // Suppress the new ride's own link so a stale repair is observable.
                4 if self.action == LinkRetry::Remount => event.cancelled = true,
                2 if self.action == LinkRetry::LeaveRange => {
                    leave_range_with_extra_links(event, self.boat.get_entity());
                }
                _ => {}
            }
            self.shuffling.store(false, Ordering::Relaxed);
        })
    }
}

async fn check_link_retry(action: LinkRetry) -> TestResult {
    use std::sync::atomic::AtomicUsize;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (viewer, mut packets) = bedrock_rider(&server, &world, "Watcher").await?;
    mark_origin_chunk_sent(&viewer);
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
    let listener = Arc::new(ShuffleSeats {
        boat: boat.clone(),
        front: front.get_entity().entity_id,
        rear: rear.clone(),
        shuffling: AtomicBool::new(false),
        attempts: AtomicUsize::new(0),
        action,
    });
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    assert!(Entity::start_riding(rear, boat.clone(), true));
    assert_eq!(listener.attempts.load(Ordering::Relaxed), 2);
    let rear_link = |link: &(i64, i64, u8)| link.1 == id;
    assert!(!bedrock_link_sequence(&mut packets)?.iter().any(rear_link));
    world.entity_tracker.update_all(&world);
    let links = bedrock_link_sequence(&mut packets)?;
    if action == LinkRetry::LeaveRange {
        assert_eq!(links, [(-42, i64::from(viewer.entity_id()), 1)]);
    }
    let links = links.into_iter().filter(rear_link).collect::<Vec<_>>();
    let (attempts, role) = match action {
        LinkRetry::Repair => (3, Some(2)),
        LinkRetry::Cancel => (2, None),
        LinkRetry::Remount => (5, Some(0)), // Only the dismount may reach the viewer.
        LinkRetry::LeaveRange => (3, None),
    };
    assert_eq!(listener.attempts.load(Ordering::Relaxed), attempts);
    let expected = role.map(|role| (i64::from(boat.get_entity().entity_id), id, role));
    assert_eq!(links, expected.as_slice());
    world.entity_tracker.update_all(&world);
    assert!(!bedrock_link_sequence(&mut packets)?.iter().any(rear_link));
    shutdown_vehicle_world(&world).await;
    Ok(())
}

pub async fn return_boat_after_capture(world: &World, boat: Arc<dyn EntityBase>) -> TestResult {
    let source = Vector2::new(0, 0);
    let refused_pos = boat.get_entity().chunk_pos.load();
    let live = std::iter::once(source).collect();
    world.begin_cargo_capture();
    let (mut groups, busy) =
        world.capture_entity_chunks(&world.entities.load_full(), &live, None, false);
    assert!(busy.is_empty());
    assert_eq!(groups[&refused_pos].len(), 1);
    let mut refused = rustc_hash::FxHashSet::default();
    let destinations = world
        .prepare_entity_destinations(&mut groups, &mut refused)
        .await;
    assert!(refused.contains(&refused_pos));
    boat.get_entity().set_pos(CENTER);
    world.save_entities_by_chunk(destinations, groups, &live, false);
    world
        .level
        .sync_entity_snapshots(&[source])
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn with_reserved_uuid(world: &World, id: uuid::Uuid, check: impl FnOnce()) {
    let _reservation = world.try_claim_entity_uuid(id).unwrap();
    check();
}

struct ShiftExit;
impl EventRwHandler<EntityTeleportEvent> for ShiftExit {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityTeleportEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.to_position.x += 1.0;
        })
    }
}

pub async fn transfer_cart_through_portal(
    source: &Arc<World>,
    target: &Arc<World>,
    cart: &Arc<dyn EntityBase>,
    editing: bool,
) -> TestResult {
    use super::portal::{PortalDestination, TeleportTransition};
    if editing {
        source
            .server
            .upgrade()
            .ok_or("missing server")?
            .plugin_manager
            .register_blocking::<EntityTeleportEvent, _>(
                Arc::new(ShiftExit),
                EventPriority::Normal,
                None,
            );
    }
    let entity = cart.get_entity();
    let handle = cart.get_container_inventory().ok_or("missing menu")?;
    entity.portal_cooldown.store(300, Ordering::Relaxed);
    prepare_portal_regions(source, target).await?;
    let transition = TeleportTransition::absolute(target.clone(), CENTER, None, None);
    if editing {
        assert!(handle.update_stack(0, &mut |_| {
            Entity::complete_portal_teleport(
                source,
                cart,
                super::TeleportCause::NetherPortal,
                transition.clone(),
                None,
            );
            assert!(!entity.is_removed());
            true
        }));
        entity.set_pos(CENTER.add_raw(1.0, 0.0, 0.0));
        assert_eq!(source.pending_portal_teleports.len(), 1);
    } else {
        source
            .queue_portal_teleport(
                entity.entity_id,
                entity.teleport_revision(),
                super::TeleportCause::NetherPortal,
                PortalDestination::Ready(transition),
            )
            .await;
    }
    source.drain_pending_portal_teleports().await?;
    assert!(entity.is_removed());
    if editing {
        let arrived = target
            .get_entity_by_uuid(entity.entity_uuid)
            .ok_or("missing transferred cart")?;
        assert_eq!(
            arrived.get_entity().pos.load(),
            CENTER.add_raw(1.0, 0.0, 0.0)
        );
    }
    assert!(handle.is_empty());
    assert!(source.pending_portal_teleports.is_empty());
    Ok(())
}
