use std::{
    num::NonZeroU8,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

use pumpkin_data::{
    entity::EntityType,
    packet::CURRENT_MC_VERSION,
    packet::clientbound::play::{
        ADD_ENTITY, ENTITY_POSITION_SYNC, KEEP_ALIVE, MOVE_ENTITY_POS, MOVE_ENTITY_ROT,
        PLAYER_POSITION, SET_PASSENGERS,
    },
};
use pumpkin_protocol::{
    ClientPacket, ServerPacket,
    java::{
        client::play::{CKeepAlive, CPlayerPosition, CUpdateEntityPos, CUpdateEntityRot},
        packet_decoder::TCPNetworkDecoder,
        server::play::SConfirmTeleport,
    },
    ser::NetworkReadExt,
};
use pumpkin_util::{
    math::{vector2::Vector2, vector3::Vector3},
    version::JavaMinecraftVersion,
};
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use tokio::io::DuplexStream;

use super::{
    World,
    vehicle_tests::{java_rider, vehicle_world},
};
use crate::{
    entity::{
        Entity, EntityBase,
        player::Player,
        vehicle::{
            boat::BoatEntity,
            minecart::{AbstractMinecart, MinecartType},
        },
    },
    plugin::{
        BoxFuture, EventRwHandler, api::events::EventPriority, server::packet::PacketSentEvent,
    },
    server::Server,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, PartialEq)]
enum DismountPacket {
    Unlink,
    ObserverPosition(Vector3<f64>),
    RiderPosition(i32, Vector3<f64>),
    LegacyRiderPosition(Vector3<f64>),
    RiderSpawn(Vector3<f64>),
    RiderStep(i16),
    RiderLook(u8, u8),
}

async fn read_dismount_packets(
    viewer: &Player,
    decoder: &mut TCPNetworkDecoder<DuplexStream>,
    rider: &Player,
    raft: &Entity,
) -> TestResult<Vec<DismountPacket>> {
    // The writer is concurrent. A FIFO marker proves every earlier packet was read.
    const MARKER: i64 = 123;
    viewer.try_send_client_packet(&CKeepAlive::new(MARKER));
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut packets = Vec::new();
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut data = packet.payload.as_ref();
            match packet.id {
                id if id == KEEP_ALIVE.0 && data.get_i64_be()? == MARKER => return Ok(packets),
                id if id == SET_PASSENGERS.0 && data.get_var_int()?.0 == raft.entity_id => {
                    if data.get_var_int()?.0 == 0 {
                        assert!(data.is_empty());
                        packets.push(DismountPacket::Unlink);
                    }
                }
                id if id == ENTITY_POSITION_SYNC.0
                    && data.get_var_int()?.0 == rider.entity_id() =>
                {
                    assert_eq!(data.get_var_int()?.0, 0);
                    let position =
                        Vector3::new(data.get_f64_be()?, data.get_f64_be()?, data.get_f64_be()?);
                    data.get_f32_be()?;
                    data.get_f32_be()?;
                    data.get_f32_be()?; // Head yaw
                    data.get_bool()?;
                    assert!(data.is_empty());
                    packets.push(DismountPacket::ObserverPosition(position));
                }
                id if id == PLAYER_POSITION.0 => {
                    let position = CPlayerPosition::read(&mut data, &CURRENT_MC_VERSION)?;
                    assert!(data.is_empty());
                    packets.push(DismountPacket::RiderPosition(
                        position.teleport_id.0,
                        position.position,
                    ));
                }
                id if id == MOVE_ENTITY_ROT.0 => {
                    let update = CUpdateEntityRot::read(&mut data, &CURRENT_MC_VERSION)?;
                    if update.entity_id.0 == rider.entity_id() {
                        packets.push(DismountPacket::RiderLook(update.yaw, update.pitch));
                    }
                }
                id if id == MOVE_ENTITY_POS.0 => {
                    let update = CUpdateEntityPos::read(&mut data, &CURRENT_MC_VERSION)?;
                    if update.entity_id.0 == rider.entity_id() {
                        assert!(data.is_empty());
                        packets.push(DismountPacket::RiderStep(update.delta.x));
                    }
                }
                id if id == ADD_ENTITY.0 && data.get_var_int()?.0 == rider.entity_id() => {
                    data.get_uuid()?;
                    data.get_var_int()?;
                    packets.push(DismountPacket::RiderSpawn(Vector3::new(
                        data.get_f64_be()?,
                        data.get_f64_be()?,
                        data.get_f64_be()?,
                    )));
                }
                0x08 if viewer.entity_id() == rider.entity_id()
                    && viewer.client.java().is_some_and(|client| {
                        client.version.load() == JavaMinecraftVersion::V_1_8
                    }) =>
                {
                    let position = CPlayerPosition::read(&mut data, &JavaMinecraftVersion::V_1_8)?;
                    assert!(data.is_empty());
                    packets.push(DismountPacket::LegacyRiderPosition(position.position));
                }
                _ => {}
            }
        }
    })
    .await?
}

struct SupersedeExit {
    rider: Arc<Player>,
    observer_id: i32,
    ran: Arc<AtomicBool>,
}

impl EventRwHandler<PacketSentEvent> for SupersedeExit {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.packet_id == ENTITY_POSITION_SYNC.0
                && event.player.entity_id() == self.observer_id
                && !self.ran.swap(true, Relaxed)
            {
                let position = self.rider.get_entity().pos.load();
                self.rider
                    .teleport(position, None, None, self.rider.world());
            }
        })
    }
}

fn track_rider(world: &Arc<World>, rider: &Arc<Player>, observer: &Arc<Player>) -> TestResult {
    let chunk = Vector2::new(0, 0);
    for player in [rider, observer] {
        player.get_entity().set_pos(Vector3::new(6.5, 65.0, 7.5));
        player.watched_section.store(Cylindrical::new(
            chunk,
            NonZeroU8::new(4).ok_or("View distance")?,
        ));
        player
            .chunk_sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mark_sent_out_of_band(chunk);
    }

    world
        .entity_tracker
        .add_entity(&(rider.clone() as Arc<dyn EntityBase>), world);
    let tracker = world
        .entity_tracker
        .get_tracked_entity(rider.entity_id())
        .ok_or("Missing rider tracker")?;
    assert!(tracker.is_seen_by(&observer.gameprofile.id));

    Ok(())
}

fn mount_raft(
    world: &Arc<World>,
    rider: &Arc<Player>,
    observer: &Arc<Player>,
) -> TestResult<Arc<BoatEntity>> {
    track_rider(world, rider, observer)?;
    let raft = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        Vector3::new(6.5, 65.0, 6.5),
        &EntityType::BAMBOO_RAFT,
    )));
    assert!(world.spawn_entity(raft.clone()));
    assert!(
        raft.get_entity()
            .add_passenger_forced(raft.clone(), rider.clone())
    );
    assert!(rider.get_entity().has_vehicle());
    Ok(raft)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExitScenario {
    Normal,
    Superseded,
    ReplacedPacket,
    LegacyReplacement,
    LegacyMinecartReplacement,
    CancelledPacket,
    RejectedReplacement,
}

impl ExitScenario {
    const fn is_legacy(self) -> bool {
        matches!(
            self,
            Self::LegacyReplacement | Self::LegacyMinecartReplacement
        )
    }
}

struct OverrideExitPosition {
    rider_id: i32,
    replace: bool,
    reject_delivery: Option<Arc<Player>>,
    late_viewer: Option<Arc<Player>>,
    destination: Arc<OnceLock<Vector3<f64>>>,
}

impl EventRwHandler<PacketSentEvent> for OverrideExitPosition {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.packet_id == ENTITY_POSITION_SYNC.0
                && let Some(viewer) = &self.late_viewer
                && let Some(tracked) = viewer
                    .world()
                    .entity_tracker
                    .get_tracked_entity(self.rider_id)
            {
                assert!(!tracked.is_seen_by(&viewer.gameprofile.id));
                tracked.add_pairing(viewer);
            }
            if event.packet_id == ENTITY_POSITION_SYNC.0
                && let Some(client) = self
                    .reject_delivery
                    .as_ref()
                    .and_then(|rider| rider.client.java())
            {
                client.pending_bytes.store(usize::MAX / 2, Relaxed);
                return;
            }
            if event.packet_id != PLAYER_POSITION.0 || event.player.entity_id() != self.rider_id {
                return;
            }
            event.cancelled = true;
            if self.replace
                && let Ok(mut packet) =
                    CPlayerPosition::read(&mut event.payload.as_ref(), &CURRENT_MC_VERSION)
            {
                packet.position.x += 1.0;
                let version = event
                    .player
                    .client
                    .java()
                    .map_or(CURRENT_MC_VERSION, |client| client.version.load());
                let _ = self.destination.set(packet.position);
                let mut payload = Vec::new();
                if let Some(id) = CPlayerPosition::wire_id(version)
                    && packet.write_packet_data(&mut payload, &version).is_ok()
                {
                    event.extra_packets.push((id, payload.into()));
                }
            }
        })
    }
}

fn mount_exit_vehicle(
    world: &Arc<World>,
    rider: &Arc<Player>,
    observer: &Arc<Player>,
    scenario: ExitScenario,
) -> TestResult<Arc<dyn EntityBase>> {
    if scenario != ExitScenario::LegacyMinecartReplacement {
        return Ok(mount_raft(world, rider, observer)?);
    }

    track_rider(world, rider, observer)?;
    let cart = Arc::new(AbstractMinecart::new(
        world.clone(),
        Vector3::new(6.5, 65.0, 6.5),
        MinecartType::Rideable,
    ));
    assert!(world.spawn_entity(cart.clone()));
    assert!(
        cart.get_entity()
            .add_passenger_forced(cart.clone(), rider.clone())
    );
    Ok(cart)
}

async fn player_dismount(scenario: ExitScenario) -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, rider_peer) = java_rider(&server, &world, "Rider")?;
    let (observer, observer_peer) = java_rider(&server, &world, "Observer")?;
    for player in [&rider, &observer] {
        player
            .client
            .java()
            .ok_or("Expected Java client")?
            .set_player(player.clone());
    }
    let vehicle = mount_exit_vehicle(&world, &rider, &observer, scenario)?;
    let hull = vehicle.get_entity();
    let legacy = scenario.is_legacy();
    let mut rider_decoder = TCPNetworkDecoder::new(rider_peer);
    let mut observer_decoder = TCPNetworkDecoder::new(observer_peer);
    let mounted_id = rider.teleport_id_count.load(Relaxed);
    read_dismount_packets(&rider, &mut rider_decoder, &rider, hull).await?;
    read_dismount_packets(&observer, &mut observer_decoder, &rider, hull).await?;
    let late_viewer = (scenario == ExitScenario::ReplacedPacket)
        .then(|| java_rider(&server, &world, "LateObserver"))
        .transpose()?;
    if legacy {
        rider
            .client
            .java()
            .ok_or("Expected Java client")?
            .version
            .store(JavaMinecraftVersion::V_1_8);
    }
    let destination = Arc::new(OnceLock::new());

    let ran = Arc::new(AtomicBool::new(false));
    if scenario == ExitScenario::Superseded {
        server.plugin_manager.register_blocking(
            Arc::new(SupersedeExit {
                rider: rider.clone(),
                observer_id: observer.entity_id(),
                ran: ran.clone(),
            }),
            EventPriority::Normal,
            None,
        );
    } else if scenario != ExitScenario::Normal {
        server.plugin_manager.register_blocking(
            Arc::new(OverrideExitPosition {
                rider_id: rider.entity_id(),
                replace: scenario != ExitScenario::CancelledPacket,
                reject_delivery: (scenario == ExitScenario::RejectedReplacement)
                    .then(|| rider.clone()),
                late_viewer: late_viewer.as_ref().map(|(player, _)| player.clone()),
                destination: destination.clone(),
            }),
            EventPriority::Normal,
            None,
        );
    }

    hull.remove_passenger(rider.entity_id());
    assert!(!rider.get_entity().has_vehicle());
    let position = rider.get_entity().pos.load();
    if legacy || scenario == ExitScenario::ReplacedPacket {
        assert_eq!(destination.get(), Some(&position));
    }
    check_late_viewer(late_viewer, &rider, hull, position).await?;
    let expected_id = mounted_id
        + if scenario == ExitScenario::Superseded {
            2
        } else {
            1
        };
    assert_eq!(rider.teleport_id_count.load(Relaxed), expected_id);
    assert_eq!(ran.load(Relaxed), scenario == ExitScenario::Superseded);

    let mut observer_packets = vec![DismountPacket::Unlink];
    if scenario == ExitScenario::RejectedReplacement {
        observer_packets.push(DismountPacket::ObserverPosition(
            position.add_raw(1.0, 0.0, 0.0),
        ));
    }
    observer_packets.push(DismountPacket::ObserverPosition(position));
    check_rider_exit(
        scenario,
        &rider,
        &mut rider_decoder,
        hull,
        expected_id,
        position,
    )
    .await?;
    if scenario == ExitScenario::Normal {
        observer_packets.push(DismountPacket::RiderLook(64, 32));
    }
    assert_eq!(
        read_dismount_packets(&observer, &mut observer_decoder, &rider, hull).await?,
        observer_packets
    );
    world.level.shutdown().await;
    Ok(())
}

async fn check_late_viewer(
    viewer: Option<(Arc<Player>, DuplexStream)>,
    rider: &Player,
    hull: &Entity,
    position: Vector3<f64>,
) -> TestResult {
    if let Some((viewer, peer)) = viewer {
        assert_eq!(
            read_dismount_packets(&viewer, &mut TCPNetworkDecoder::new(peer), rider, hull).await?,
            [DismountPacket::RiderSpawn(position)],
        );
    }
    Ok(())
}

async fn check_rider_exit(
    scenario: ExitScenario,
    rider: &Player,
    decoder: &mut TCPNetworkDecoder<DuplexStream>,
    hull: &Entity,
    expected_id: i32,
    position: Vector3<f64>,
) -> TestResult {
    let legacy = scenario.is_legacy();
    let rejected = scenario == ExitScenario::RejectedReplacement;
    let sent = !rejected && scenario != ExitScenario::CancelledPacket;
    let mut rider_packets = vec![DismountPacket::Unlink];
    if sent {
        rider_packets.push(if legacy {
            DismountPacket::LegacyRiderPosition(position)
        } else {
            DismountPacket::RiderPosition(expected_id, position)
        });
    }
    if rejected {
        assert!(
            rider
                .client
                .java()
                .ok_or("Expected Java client")?
                .is_closed()
        );
    } else {
        assert_eq!(
            read_dismount_packets(rider, decoder, rider, hull).await?,
            rider_packets
        );
    }
    assert_eq!(
        *rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        (sent && !legacy).then_some((expected_id.into(), position)),
    );
    if scenario == ExitScenario::Normal {
        let client = rider.client.java().ok_or("Expected Java client")?;
        client.handle_confirm_teleport(
            rider,
            &SConfirmTeleport {
                teleport_id: expected_id.into(),
                position,
                yaw: 90.0,
                pitch: 45.0,
            },
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dismount_sends_the_committed_position_to_java_observers() -> TestResult {
    player_dismount(ExitScenario::Normal).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_teleport_during_observer_sync_supersedes_the_dismount_position_packet() -> TestResult {
    player_dismount(ExitScenario::Superseded).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observers_receive_the_replacement_dismount_position_the_rider_will_confirm() -> TestResult
{
    player_dismount(ExitScenario::ReplacedPacket).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_legacy_replacement_commits_without_waiting_for_confirmation() -> TestResult {
    player_dismount(ExitScenario::LegacyReplacement).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_legacy_minecart_replacement_commits_and_repairs_observers() -> TestResult {
    player_dismount(ExitScenario::LegacyMinecartReplacement).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_observer_is_corrected_when_only_the_rider_packet_is_cancelled() -> TestResult {
    player_dismount(ExitScenario::CancelledPacket).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unqueued_replacement_restores_the_observers_authoritative_exit_position() -> TestResult
{
    player_dismount(ExitScenario::RejectedReplacement).await
}

struct DismountDuringPairingSpawn {
    rider: Arc<Player>,
    viewer_id: i32,
    raft: Arc<BoatEntity>,
    ran: AtomicBool,
    move_on_repair: AtomicBool,
}

impl EventRwHandler<PacketSentEvent> for DismountDuringPairingSpawn {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.packet_id == ADD_ENTITY.0
                && event.player.entity_id() == self.viewer_id
                && event
                    .payload
                    .as_ref()
                    .get_var_int()
                    .is_ok_and(|id| id.0 == self.rider.entity_id())
                && !self.ran.swap(true, Relaxed)
            {
                self.raft
                    .get_entity()
                    .remove_passenger(self.rider.entity_id());
                self.move_on_repair.store(true, Relaxed);
            } else if event.packet_id == ENTITY_POSITION_SYNC.0
                && event.player.entity_id() == self.viewer_id
                && self.move_on_repair.swap(false, Relaxed)
                && let Some(client) = self.rider.client.java()
            {
                use crate::entity::player::{ClientMove, ClientMoveOutcome};

                let id = self.rider.teleport_id_count.load(Relaxed).into();
                client.handle_confirm_teleport(
                    &self.rider,
                    &SConfirmTeleport {
                        teleport_id: id,
                        position: self.rider.get_entity().pos.load(),
                        yaw: 0.0,
                        pitch: 0.0,
                    },
                );
                let position = self.rider.get_entity().pos.load().add_raw(0.125, 0.0, 0.0);
                assert_eq!(
                    self.rider.apply_client_move(
                        server,
                        ClientMove {
                            position: Some(position),
                            yaw: None,
                            pitch: None,
                            head_yaw: None,
                            on_ground: false,
                            horizontal_collision: false,
                        },
                    ),
                    ClientMoveOutcome::Applied,
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairing_spawn_queued_during_a_dismount_gets_a_follow_up_position() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, _rider_peer) = java_rider(&server, &world, "Rider")?;
    let (observer, _observer_peer) = java_rider(&server, &world, "Observer")?;
    let raft = mount_raft(&world, &rider, &observer)?;
    let (late, peer) = java_rider(&server, &world, "PairingObserver")?;
    late.client
        .java()
        .ok_or("Expected Java client")?
        .set_player(late.clone());
    rider.set_client_loaded(true);
    let before = rider.get_entity().pos.load();
    let tracked = world
        .entity_tracker
        .get_tracked_entity(rider.entity_id())
        .ok_or("Missing rider tracker")?;
    assert!(!tracked.is_seen_by(&late.gameprofile.id));
    let callback = Arc::new(DismountDuringPairingSpawn {
        rider: rider.clone(),
        viewer_id: late.entity_id(),
        raft: raft.clone(),
        ran: AtomicBool::new(false),
        move_on_repair: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking(callback.clone(), EventPriority::Normal, None);
    tracked.add_pairing(&late);
    assert!(callback.ran.load(Relaxed));
    let position = rider.get_entity().pos.load();
    let exit = position.add_raw(-0.125, 0.0, 0.0);
    assert_ne!(before, exit);
    let mut decoder = TCPNetworkDecoder::new(peer);
    let mut packets = read_dismount_packets(&late, &mut decoder, &rider, raft.get_entity()).await?;
    packets.retain(|packet| *packet != DismountPacket::Unlink);
    assert_eq!(
        packets,
        [
            DismountPacket::ObserverPosition(exit),
            DismountPacket::RiderSpawn(before),
            DismountPacket::RiderStep(512),
            DismountPacket::ObserverPosition(position),
        ],
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_observers_receive_a_bedrock_riders_exit_after_unlink() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, _packets) = super::vehicle_tests::bedrock_rider(&server, &world, "Rider").await?;
    let (observer, peer) = java_rider(&server, &world, "Observer")?;
    observer
        .client
        .java()
        .ok_or("Expected Java client")?
        .set_player(observer.clone());
    let raft = mount_raft(&world, &rider, &observer)?;
    let hull = raft.get_entity();
    let mut decoder = TCPNetworkDecoder::new(peer);
    read_dismount_packets(&observer, &mut decoder, &rider, hull).await?;
    let before = rider.get_entity().pos.load();
    hull.remove_passenger(rider.entity_id());
    let exit = rider.get_entity().pos.load();
    assert_ne!(before, exit);
    assert_eq!(
        read_dismount_packets(&observer, &mut decoder, &rider, hull).await?,
        [
            DismountPacket::Unlink,
            DismountPacket::ObserverPosition(exit)
        ]
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restoring_a_saved_ride_respects_live_vehicle_capacity() -> TestResult {
    use pumpkin_nbt::compound::NbtCompound;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (occupant, _occupant_peer) = java_rider(&server, &world, "Occupant")?;
    let (returning, _returning_peer) = java_rider(&server, &world, "ReturningRider")?;
    let pos = Vector3::new(6.5, 65.0, 6.5);
    let chunk = pumpkin_world::chunk::ChunkData::empty_sync(0, 0);
    for y in 65..=67 {
        chunk.set_block_absolute_y(9, y, 6, pumpkin_data::Block::LAVA.default_state.id);
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let strider = crate::entity::passive::strider::StriderEntity::new(Entity::new(
        world.clone(),
        pos.add_raw(3.0, 0.0, 0.0),
        &EntityType::STRIDER,
    ));
    // A saved ride bypasses the lava check for ordinary boarding.
    assert!(!strider.can_add_passenger(returning.as_ref()));
    let vehicles: [Arc<dyn EntityBase>; 3] = [
        strider,
        Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            pos,
            &EntityType::OAK_CHEST_BOAT,
        ))),
        Arc::new(AbstractMinecart::new(
            world.clone(),
            pos,
            MinecartType::Rideable,
        )),
    ];
    for vehicle in vehicles {
        assert!(world.spawn_entity(vehicle.clone()));
        let carrier = vehicle.get_entity();
        assert!(carrier.add_passenger_forced(vehicle.clone(), occupant.clone()));
        let mut root = NbtCompound::new();
        root.put_uuid("Attach", carrier.entity_uuid);
        let mut saved = NbtCompound::new();
        saved.put_compound("RootVehicle", root);
        returning.read_custom_nbt(&saved);

        returning.try_restore_vehicle(&vehicle);
        assert!(!returning.get_entity().has_vehicle());
        assert!(carrier.has_passenger(occupant.entity_id()));
        assert!(!carrier.has_passenger(returning.entity_id()));

        carrier.remove_passenger(occupant.entity_id());
        returning.try_restore_vehicle(&vehicle);
        assert!(!returning.get_entity().has_vehicle());
        assert!(!carrier.has_passenger(returning.entity_id()));

        returning.read_custom_nbt(&saved);
        returning.try_restore_vehicle(&vehicle);
        assert!(carrier.has_passenger(returning.entity_id()));
        assert!(returning.get_entity().has_vehicle());
        carrier.remove_passenger(returning.entity_id());
    }
    world.level.shutdown().await;
    Ok(())
}
