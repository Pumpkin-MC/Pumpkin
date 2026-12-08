use std::sync::{Arc, PoisonError, atomic::Ordering};

use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};

use crate::{
    data::VanillaData,
    entity::{Entity, EntityBase},
    server::Server,
};

use super::World;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
pub const CENTER: Vector3<f64> = Vector3::new(8.5, 64.0, 8.5);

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
    let basic = BasicConfiguration {
        default_level_name: folder.path().join("world").to_string_lossy().into_owned(),
        spawn_protection,
        allow_nether: false,
        allow_end: false,
        allow_chat_reports: false,
        ..Default::default()
    };
    let mut advanced = AdvancedConfiguration::default();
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

pub fn java_rider(
    server: &Arc<Server>,
    world: &Arc<World>,
    name: &str,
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
        id: uuid::Uuid::new_v4(),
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

pub(super) async fn bedrock_rider(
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
) -> Result<Vec<(i64, u8)>, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        bedrock::client::CSetActorLink, codec::var_long::VarLong, packet::Packet,
        serial::PacketRead,
    };

    let mut links = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CSetActorLink::PACKET_ID
        {
            let mut data = payload.as_ref();
            if VarLong::read(&mut data)?.0 == i64::from(vehicle_id) {
                links.push((VarLong::read(&mut data)?.0, u8::read(&mut data)?));
            }
        }
    }
    Ok(links)
}
pub(super) type BedrockQueue =
    tokio::sync::mpsc::UnboundedReceiver<crate::net::bedrock::OutgoingPacket>;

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
