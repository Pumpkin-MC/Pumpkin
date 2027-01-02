//! Player respawn (vanilla `PlayerList.respawn`).

use crate::entity::player::{CalculatedRespawnPoint, Player};
use crate::entity::{Entity, EntityBase};
use crate::net::ClientPlatform;
use crate::plugin::api::events::player::player_spawn_location::PlayerSpawnLocationEvent;
use crate::plugin::player::player_change_world::PlayerChangeWorldEvent;
use crate::plugin::player::player_respawn::PlayerRespawnEvent;
use crate::server::Server;
use crate::world::World;
use crate::world::chunker;
use crate::world::entities::entity_tracker;
use crate::world::players::bedrock_dimension_id;
use pumpkin_inventory::Clearable;
use pumpkin_protocol::bedrock::client::player_list::CPlayerList;
use pumpkin_protocol::bedrock::client::remove_actor::CRemoveActor;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::codec::var_long::VarLong;
use pumpkin_protocol::java::client::play::{
    CGameEvent, CPlayerSpawnPosition, CRespawn, GameEvent, PlayerSpawnData,
};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::resource_location::ResourceLocation;
use pumpkin_world::biome;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio_util::task::task_tracker::TaskTrackerToken;
use tracing::{debug, warn};

impl World {
    pub(crate) fn despawn_dead_java_player_for_bedrock(&self, subject: &Entity) {
        let Some(player) = self.get_player_by_id(subject.entity_id) else {
            return;
        };
        if matches!(player.client.as_ref(), ClientPlatform::Java(_)) {
            self.broadcast_to_chunk_bedrock(
                subject.chunk_pos.load(),
                &CRemoveActor::new(VarLong(subject.entity_id.into())),
            );
        }
    }

    async fn refresh_java_player_for_bedrock(&self, subject: &Player) {
        if !matches!(subject.client.as_ref(), ClientPlatform::Java(_)) {
            return;
        }

        let Some(tracked) = self.entity_tracker.get_tracked_entity(subject.entity_id()) else {
            return;
        };
        if !tracked.has_bedrock_watchers() {
            return;
        }

        let (player_list, add_player) = subject.bedrock_spawn_packets();
        let remove = CRemoveActor::new(VarLong(subject.entity_id().into()));
        for recipient in self.players.load().iter() {
            if tracked.is_seen_by(&recipient.gameprofile.id)
                && let ClientPlatform::Bedrock(client) = recipient.client.as_ref()
            {
                client.send_packet(&remove).await;
                client.send_packet(&player_list).await;
                client.send_packet(&add_player).await;
                if !subject.tab_list_listed.load(Ordering::Relaxed)
                    && let Ok(data) =
                        client.serialize_packet(&subject.bedrock_player_list_removal())
                {
                    let id = subject.gameprofile.id;
                    client.try_enqueue_packet_data_filtering(
                        data,
                        |_| {
                            let visibility = subject
                                .tab_list_visibility
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            (!subject.tab_list_listed.load(Ordering::Relaxed)).then_some(visibility)
                        },
                        |extra| {
                            entity_tracker::TrackedEntity::without_list_entry(
                                extra,
                                id,
                                CPlayerList::ACTION_REMOVE,
                            )
                        },
                    );
                }
            }
        }
    }
}

struct RespawnGuard(Arc<Player>);

impl Drop for RespawnGuard {
    fn drop(&mut self) {
        self.0.respawning.store(false, Ordering::Release);
    }
}

struct RespawnDestination {
    world: Arc<World>,
    position: Vector3<f64>,
    yaw: f32,
    pitch: f32,
    visit: u32,
    terrain: Option<TaskTrackerToken>,
}

impl World {
    // Claim the respawn before another command can arrive. The guard also releases the claim
    // if the task is cancelled before its first poll.
    pub(crate) fn prepare_respawn(
        self: &Arc<Self>,
        player: &Arc<Player>,
        alive: bool,
    ) -> Option<impl Future<Output = ()> + Send + 'static> {
        player
            .respawning
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        let request = RespawnGuard(player.clone());
        let source = self.clone();
        let visit = player.world_visit();
        Some(async move { request.complete(&source, visit, alive).await })
    }

    pub async fn respawn_player(self: &Arc<Self>, player: &Arc<Player>, alive: bool) {
        if let Some(respawn) = self.prepare_respawn(player, alive) {
            respawn.await;
        }
    }

    async fn respawn_point(&self, player: &Player) -> (CalculatedRespawnPoint, bool) {
        let (spawn_x, spawn_y, spawn_z, spawn_yaw, spawn_pitch, keep_inventory) = {
            let info = self.level_info.load();
            (
                info.spawn_x,
                info.spawn_y,
                info.spawn_z,
                info.spawn_yaw,
                info.spawn_pitch,
                info.game_rules.keep_inventory,
            )
        };
        if let Some(point) = player.calculate_respawn_point(true).await {
            return (point, keep_inventory);
        }
        if player
            .respawn_point
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            player
                .send_client_packet(&CGameEvent::new(GameEvent::NoRespawnBlockAvailable, 0.0))
                .await;
            let mut guard = player
                .respawn_point
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(point) = guard.as_ref()
                && !point.force
            {
                *guard = None;
            }
        }

        // The fallback still needs a safe position within the spawn radius (see #1381).
        let chunk_pos = Vector2::new(spawn_x >> 4, spawn_z >> 4);
        self.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
        let pos_y = self.spawn_y_at(Vector2::new(spawn_x, spawn_z), spawn_y);

        (
            CalculatedRespawnPoint {
                position: Vector3::new(
                    f64::from(spawn_x) + 0.5,
                    f64::from(pos_y),
                    f64::from(spawn_z) + 0.5,
                ),
                yaw: spawn_yaw,
                pitch: spawn_pitch,
                dimension: self.dimension.clone(),
            },
            keep_inventory,
        )
    }
}

impl RespawnGuard {
    async fn complete(self, source: &Arc<World>, visit: u32, alive: bool) {
        let player = &self.0;
        let last_death = player
            .last_death_location
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let server = source.server.upgrade();
        let default_world = server
            .as_ref()
            .map_or_else(|| source.clone(), |s| s.find_respawn_dimension());
        let (point, keep_inventory) = default_world.respawn_point(player).await;
        let mut destination = RespawnDestination {
            world: source.clone(),
            position: point.position,
            yaw: point.yaw,
            pitch: point.pitch,
            visit,
            terrain: None,
        };
        if let Some(server) = &server {
            if destination.current(player) {
                let event = PlayerSpawnLocationEvent::new(player.clone(), point.position);
                destination.position = server.plugin_manager.fire(server, event).await.spawn_pos;
            }
            if destination.current(player) && point.dimension != source.dimension {
                let candidate = server
                    .worlds
                    .load()
                    .iter()
                    .find(|w| w.dimension == point.dimension)
                    .cloned();
                if let Some(world) = candidate {
                    destination.resolve_world(server, world, player).await;
                } else {
                    warn!(
                        "RespawnGuard dimension {:?} is unavailable",
                        point.dimension
                    );
                }
            }
        }
        if destination.current_in(player, source) && !destination.enter(player, source).await {
            return;
        }
        if let Some(server) = &server {
            // A spawn or world change handler may already have moved the player.
            let (world, position, yaw, pitch) = if destination.current(player) {
                (
                    destination.world.clone(),
                    destination.position,
                    destination.yaw,
                    destination.pitch,
                )
            } else {
                let entity = player.get_entity();
                (
                    player.world(),
                    entity.pos.load(),
                    entity.yaw.load(),
                    entity.pitch.load(),
                )
            };
            let event = PlayerRespawnEvent::new(
                player.clone(),
                source.clone(),
                world,
                position,
                yaw,
                pitch,
                alive,
            );
            server.plugin_manager.fire(server, event).await;
        }

        if destination.current(player) {
            destination.send_spawn(player, alive, last_death).await;
        }
        destination.restore_player(player, keep_inventory);
        destination.publish(player, source).await;
    }
}

impl RespawnDestination {
    fn current_in(&self, player: &Player, world: &Arc<World>) -> bool {
        self.visit == player.world_visit() && Arc::ptr_eq(world, &player.world())
    }

    fn current(&self, player: &Player) -> bool {
        self.current_in(player, &self.world)
    }

    async fn resolve_world(
        &mut self,
        server: &Arc<Server>,
        world: Arc<World>,
        player: &Arc<Player>,
    ) {
        let event = PlayerChangeWorldEvent {
            player: player.clone(),
            previous_world: self.world.clone(),
            new_world: world,
            position: self.position,
            yaw: self.yaw,
            pitch: self.pitch,
            cancelled: false,
        };
        let event = server.plugin_manager.fire(server, event).await;
        if !event.cancelled {
            self.world = event.new_world;
            self.position = event.position;
            self.yaw = event.yaw;
            self.pitch = event.pitch;
        }
    }

    async fn enter(&mut self, player: &Arc<Player>, source: &Arc<World>) -> bool {
        if source.uuid == self.world.uuid {
            return self.world.can_enter_chunk(player, self.position).await;
        }
        let Some(_transfer) = source.admit_transfer(&self.world) else {
            return false;
        };
        if !self.world.can_enter_chunk(player, self.position).await {
            return false;
        }
        if !self.current_in(player, source) {
            return true;
        }
        if source.remove_player(player, false).await.is_none() {
            return false;
        }

        debug!(
            "Cross-dimension respawn: {} -> {}",
            source.dimension.minecraft_name, self.world.dimension.minecraft_name
        );
        // Hold terrain packets until the client knows which dimension they belong to.
        self.terrain = player
            .client
            .java()
            .map(|client| client.world_transfers.token());
        player.unload_for_transfer(source);
        player.change_world_chunks(&source.level, &self.world);
        self.visit = player.world_visit();
        self.world
            .insert_transferred_player(player, self.position, self.yaw, self.pitch);
        true
    }

    async fn send_spawn(
        &self,
        player: &Player,
        alive: bool,
        last_death_location: Option<(ResourceLocation, BlockPos)>,
    ) {
        let target_world = &self.world;
        let Self {
            position,
            yaw,
            pitch,
            ..
        } = *self;
        player
            .send_client_packet(&CRespawn::new(
                PlayerSpawnData::new(
                    target_world.dimension.clone(),
                    biome::hash_seed(target_world.level.seed.0),
                    player.gamemode.load() as u8,
                    player.gamemode.load() as i8,
                    false,
                    target_world.is_flat(),
                    last_death_location,
                    VarInt(player.get_entity().portal_cooldown.load(Ordering::Relaxed) as i32),
                    target_world.sea_level.into(),
                ),
                u8::from(alive),
            ))
            .await;

        if !self.current(player) {
            return;
        }
        // Send the spawn position after CRespawn so the client doesn't fall back to (0, 2, 0).
        let spawn_block_pos = BlockPos(Vector3::new(
            position.x.round() as i32,
            position.y.round() as i32,
            position.z.round() as i32,
        ));
        let bedrock_dimension = bedrock_dimension_id(&target_world.dimension);
        player
            .send_packet_now_editioned(
                &CPlayerSpawnPosition::new(
                    spawn_block_pos,
                    yaw,
                    pitch,
                    target_world.dimension.minecraft_name.to_string(),
                ),
                &pumpkin_protocol::bedrock::client::CSetSpawnPosition {
                    spawn_position_type:
                        pumpkin_protocol::bedrock::client::SpawnPositionType::WorldRespawn,
                    block_position: spawn_block_pos,
                    dimension_type: bedrock_dimension.into(),
                    spawn_block_pos,
                },
            )
            .await;
    }

    fn restore_player(&self, player: &Player, keep_inventory: bool) {
        if self.current(player) {
            player.set_client_loaded(false);
        }
        player.reset_scoreboard_values_on_respawn(keep_inventory);
        if !keep_inventory {
            player.set_experience(0, 0.0, 0);
            player.inventory.clear();
        }
        if self.current(player) {
            player.get_entity().set_pos(self.position);
            player.get_entity().set_rotation(self.yaw, self.pitch);
            player.get_entity().last_pos.store(self.position);
        }
        // Restoring health enables pickups, so set the position first.
        player.living_entity.reset_state();
        player.send_permission_lvl_update();
        player.hunger_manager.restart();
    }

    async fn publish(mut self, player: &Arc<Player>, source: &World) {
        if self.current(player) {
            if self.world.uuid == source.uuid {
                // Viewers in the same dimension would otherwise keep seeing the dead player.
                self.world
                    .entity_tracker
                    .respawn_entity(&(player.clone() as Arc<dyn EntityBase>), &self.world);
            } else {
                self.world.add_arriving_player(player);
                if self.current(player) {
                    self.world
                        .entity_tracker
                        .repair_respawned_player(player, &self.world);
                }
            }
        }
        if self.current(player) {
            player
                .living_entity
                .send_current_equipment_attribute_modifiers();
            player
                .living_entity
                .apply_and_send_equipment_attribute_modifiers(&[(
                    pumpkin_data::data_component_impl::EquipmentSlot::MAIN_HAND,
                    player.inventory.held_item(),
                )]);
        }
        if !self.current(player) {
            // A later transfer may have sent world info while terrain packets were on hold.
            if self.terrain.take().is_some() {
                chunker::update_position(player);
            }
            return;
        }

        drop(self.terrain.take());
        self.world.send_world_info(player);
        if !self.current(player) || !self.world.send_center_chunk(player).await {
            return;
        }
        if self.current(player) {
            player.request_teleport(self.position, self.yaw, self.pitch);
            self.world.refresh_java_player_for_bedrock(player).await;
        }
    }
}
