pub mod behavior;
pub mod brain;
pub mod control;
pub mod goal;
pub mod pathfinder;
pub mod random_pos;
pub mod sensing;
pub mod target_match;
pub mod target_predicate;
pub mod util;

#[cfg(test)]
pub(crate) mod test_support {
    use crate::entity::Entity;
    use crate::entity::living::LivingEntity;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::{Arc, Weak};

    use arc_swap::ArcSwap;
    use pumpkin_config::{
        AdvancedConfiguration, BasicConfiguration, TelemetryConfig, world::LevelConfig,
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_util::world_seed::Seed;
    use pumpkin_world::{level::Level, world_info::LevelData};

    use crate::{
        block::registry::default_registry, data::VanillaData, server::Server, world::World,
    };

    pub async fn server(
        folder: &tempfile::TempDir,
    ) -> Result<Arc<Server>, pumpkin_world::world_info::WorldInfoError> {
        server_with(folder, |_| {}).await
    }

    pub async fn regional_server(
        folder: &tempfile::TempDir,
    ) -> Result<Arc<Server>, pumpkin_world::world_info::WorldInfoError> {
        server_with(folder, |config| config.world.region_tick_scheduler = true).await
    }

    /// [`server`] with `configure` applied to the advanced config.
    pub async fn server_with(
        folder: &tempfile::TempDir,
        configure: impl FnOnce(&mut AdvancedConfiguration),
    ) -> Result<Arc<Server>, pumpkin_world::world_info::WorldInfoError> {
        let basic_config = BasicConfiguration {
            default_level_name: folder.path().to_string_lossy().into_owned(),
            allow_nether: false,
            allow_end: false,
            allow_chat_reports: false,
            ..Default::default()
        };
        let mut advanced_config = AdvancedConfiguration::default();
        advanced_config.update_checker.enabled = false;
        advanced_config.networking.java.online_mode = false;
        advanced_config.networking.bedrock.enabled = false;
        advanced_config.networking.bedrock.authentication.enabled = false;
        configure(&mut advanced_config);
        Server::new(
            basic_config,
            advanced_config,
            TelemetryConfig::default(),
            VanillaData::default(),
            Vec::new(),
        )
        .await
    }

    /// A living entity of `entity_type` at the spawn, not added to the world.
    pub fn living(world: &Arc<World>, entity_type: &'static EntityType) -> LivingEntity {
        crate::entity::living::LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            entity_type,
        ))
    }

    pub fn java_sound_recipient(
        server: &Arc<Server>,
        world: &Arc<World>,
        name: &str,
    ) -> Result<
        (Arc<crate::entity::player::Player>, tokio::io::DuplexStream),
        Box<dyn std::error::Error>,
    > {
        use crate::entity::player::Player;
        use crate::net::{
            ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig,
            java::{JavaClient, pending::PendingConnection},
        };
        use pumpkin_protocol::ConnectionState;
        use pumpkin_util::GameMode;

        let (transport, peer) = tokio::io::duplex(65536);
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
        let mut client =
            JavaClient::from_pending(pending, profile.clone(), PlayerConfig::default());
        client.connection_state.store(ConnectionState::Play);
        client.start_outgoing_packet_task();
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Java(client)),
            profile,
            PlayerConfig::default(),
            world,
            GameMode::Survival,
        ));
        player
            .client
            .java()
            .ok_or("Expected Java client")?
            .set_player(player.clone());
        world.add_player(&player)?;

        Ok((player, peer))
    }

    pub async fn read_java_packets_through_marker(
        decoder: &mut pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder<
            tokio::io::BufReader<tokio::io::DuplexStream>,
        >,
        version: pumpkin_util::version::JavaMinecraftVersion,
        marker: i64,
    ) -> Result<Vec<pumpkin_protocol::RawPacket>, Box<dyn std::error::Error>> {
        use pumpkin_protocol::{
            MultiVersionJavaPacket, java::client::play::CKeepAlive, ser::NetworkReadExt,
        };

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut packets = Vec::new();
            loop {
                let packet = decoder.get_raw_packet().await?;
                if packet.id == CKeepAlive::to_id(version) {
                    assert_eq!(packet.payload.as_ref().get_i64_be()?, marker);
                    return Ok(packets);
                }
                packets.push(packet);
            }
        })
        .await?
    }

    pub async fn wait_for_java_packets(
        player: &crate::entity::player::Player,
        peer: &mut tokio::io::DuplexStream,
    ) -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::packet::clientbound::play::KEEP_ALIVE;
        use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};

        const MARKER_ID: i64 = i64::MIN;

        let client = player.client.java().ok_or("Expected Java client")?;
        let marker = client.serialize_packet(&CKeepAlive::new(MARKER_ID))?;
        if !client.try_enqueue_packet_data_unobserved(marker) {
            return Err("Could not queue the packet marker".into());
        }
        let mut decoder = TCPNetworkDecoder::new(peer);
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let packet = decoder.get_raw_packet().await?;
                if packet.id == KEEP_ALIVE.0 && packet.payload.as_ref() == MARKER_ID.to_be_bytes() {
                    return Ok(());
                }
            }
        })
        .await?
    }

    /// Makes a chunk's entities live, so its scheduled ticks run (vanilla `areEntitiesLoaded`).
    /// Tests that insert chunks directly skip the async activation of the real loading path.
    pub fn load_entities(world: &Arc<World>, pos: Vector2<i32>) {
        world.level.spawn_entity_generation(pos);
        if let Some(chunk) = world.level.get_entity_chunk_sync(&pos) {
            world.activate_entity_chunk(&chunk);
        }
    }

    pub fn world(folder: &tempfile::TempDir) -> Arc<World> {
        world_in_dimension(folder, Dimension::OVERWORLD.clone())
    }

    pub fn world_in_dimension(folder: &tempfile::TempDir, dimension: Dimension) -> Arc<World> {
        let world = Arc::new(World::load(
            Level::from_root_folder(
                &LevelConfig::default(),
                folder.path().to_path_buf(),
                0,
                dimension.clone(),
            )
            .expect("open test level"),
            Arc::new(ArcSwap::from_pointee(LevelData::default(Seed(0)))),
            dimension,
            default_registry(),
            Weak::new(),
        ));
        world.attach_level_hooks();
        world
    }
}
