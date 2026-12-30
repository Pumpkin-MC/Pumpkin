use std::sync::Arc;

use crate::block::entities::end_gateway::{EndGatewayBlockEntity, GatewayExit};
use pumpkin_data::block_properties::HorizontalAxis;
use pumpkin_data::dimension::Dimension;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use super::World;

pub mod end;
pub mod nether;
pub mod poi;

pub use nether::{NetherPortal, PortalSearchResult};
pub use poi::PortalPoiStorage;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PortalType {
    Nether,
    End,
    EndGateway,
}

pub(crate) enum PortalDestination {
    Ready(TeleportTransition),
    Retry {
        transition: TeleportTransition,
        revision: u64,
        epoch: u64,
        stage: RetryStage,
    },
    Gateway(Arc<()>, Option<GatewayExit>),
}

#[derive(Clone)]
pub(crate) enum RetryStage {
    // Wait before platform creation and the entity-specific teleport hook.
    AwaitAdmission,
    // These absolute destinations have already passed the teleport event.
    // Only cross-world commands detach and transfer the riders.
    Command(Option<crate::entity::PassengerTeleports>),
    Cargo {
        passengers: crate::entity::PassengerTeleports,
        role: crate::entity::TransferRole,
    },
}

impl PortalType {
    pub fn get_portal_transition_time(
        &self,
        current_world: &World,
        entity: &dyn crate::entity::EntityBase,
    ) -> u32 {
        match self {
            Self::End | Self::EndGateway => 0,
            Self::Nether => {
                let Some(player) = entity.get_player() else {
                    return 0;
                };
                let invulnerable = player
                    .abilities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .invulnerable;
                let game_rules = &current_world.level_info.load().game_rules;
                let delay = if invulnerable {
                    game_rules.players_nether_portal_creative_delay
                } else {
                    game_rules.players_nether_portal_default_delay
                };
                delay.max(0) as u32
            }
        }
    }

    pub(crate) async fn end_destination(
        current_level: &World,
        dest_world: Arc<World>,
        caller: &dyn crate::entity::EntityBase,
    ) -> Option<TeleportTransition> {
        if current_level.dimension != Dimension::THE_END {
            let spawn = end::EndPortal::END_SPAWN_POINT;
            for chunk in [spawn.chunk_position(), spawn.add(0, 0, -2).chunk_position()] {
                dest_world
                    .level
                    .try_get_or_fetch_chunk(chunk, |_| ())
                    .await?;
            }
            let mut position = spawn.to_f64();
            if caller.get_player().is_some() {
                position.y -= 1.;
            }
            return Some(TeleportTransition::absolute(
                dest_world,
                position,
                Some(90.),
                None,
            ));
        }
        let player = caller.get_player();
        let mut missing_respawn_block = false;
        // Vanilla `findRespawnPositionAndUseSpawnBlock(false)`: the respawn
        // point while its block is valid, without using up an anchor charge.
        // One in a world that is not loaded counts as none.
        if let Some(player) = player
            && let Some(server) = current_level.server.upgrade()
        {
            let respawn_dimension = player
                .respawn_point
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .map(|point| point.dimension.clone());
            if let Some(dimension) = respawn_dimension
                && server.get_loaded_world(&dimension).is_some()
            {
                if let Some(respawn) = player.calculate_respawn_point(false).await
                    && let Some(respawn_world) = server.get_loaded_world(&respawn.dimension)
                {
                    return Some(TeleportTransition {
                        new_world: respawn_world,
                        position: respawn.position,
                        yaw: Some(respawn.yaw),
                        pitch: Some(respawn.pitch),
                        relative_rotation: false,
                        missing_respawn_block: false,
                        portal_ticket: None,
                    });
                }
                missing_respawn_block = true;
            }
        }

        let (mut spawn, yaw, pitch) = dest_world.get_spawn_location();
        if player.is_some() {
            spawn = end::EndPortal::find_player_spawn(&dest_world, spawn).await?;
        } else {
            spawn.0.y = dest_world
                .level
                .try_get_or_fetch_chunk(spawn.chunk_position(), |chunk| {
                    chunk
                        .heightmap
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(
                            pumpkin_world::chunk::ChunkHeightmapType::MotionBlockingNoLeaves,
                            spawn.0.x,
                            spawn.0.z,
                            dest_world.dimension.min_y,
                        )
                        + 1
                })
                .await?;
        }
        Some(TeleportTransition {
            new_world: dest_world,
            position: spawn.to_f64(),
            yaw: Some(yaw),
            pitch: Some(pitch),
            relative_rotation: player.is_none(),
            missing_respawn_block,
            portal_ticket: None,
        })
    }

    pub(crate) async fn get_portal_destination(
        &self,
        current_level: &World,
        dest_world: Arc<World>,
        caller: &dyn crate::entity::EntityBase,
        entry_pos: BlockPos,
        gateway_request: Option<Arc<()>>,
    ) -> Option<PortalDestination> {
        match self {
            Self::End => Self::end_destination(current_level, dest_world, caller)
                .await
                .map(PortalDestination::Ready),
            Self::EndGateway => Some(PortalDestination::Gateway(
                gateway_request?,
                EndGatewayBlockEntity::prepare_exit(&dest_world, entry_pos).await,
            )),
            Self::Nether => {
                let pos = caller.get_entity().pos.load();
                let dimensions = caller.get_entity().entity_dimension.load();
                let scale_factor_new = dest_world.dimension.coordinate_scale;
                let scale_factor_current = current_level.dimension.coordinate_scale;

                let teleportation_scale = scale_factor_current / scale_factor_new;
                let (x, z) = dest_world
                    .worldborder
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clamp_to_bound(pos.x * teleportation_scale, pos.z * teleportation_scale);
                let approximate_exit_pos = BlockPos::floored(x, pos.y, z);

                // Vanilla `getExitPortal`: the axis of the block the entity entered by,
                // as it is now, or X if that is no longer a portal.
                let source_portal = PortalSearchResult::load_around(current_level, entry_pos)
                    .await
                    .inspect_err(|chunk| {
                        tracing::warn!(
                            "Could not load chunk {chunk:?} for the Nether portal at {entry_pos:?}"
                        );
                    })
                    .ok()?;
                let source_portal_axis = source_portal
                    .as_ref()
                    .map_or(HorizontalAxis::X, |portal| portal.axis);

                let to_nether = dest_world.dimension == Dimension::THE_NETHER;
                let (exit_portal, portal_ticket) = {
                    // Entities entering together must share one new portal.
                    let mut checked_chunks = dest_world.portal_checked_chunks.lock().await;
                    match NetherPortal::find_closest_portal(
                        &dest_world,
                        approximate_exit_pos,
                        to_nether,
                        &mut checked_chunks,
                    )
                    .await
                    {
                        Ok(Some((pos, portal))) => (portal, Some(pos)),
                        Err(chunk) => {
                            tracing::warn!(
                                "Could not load chunk {chunk:?} for a Nether portal near {approximate_exit_pos:?}"
                            );
                            return None;
                        }
                        Ok(None) if caller.is_spectator() => return None,
                        Ok(None) => {
                            let created = NetherPortal::create_portal(
                                &dest_world,
                                approximate_exit_pos,
                                source_portal_axis,
                            )
                            .await;
                            if created.is_none() {
                                tracing::error!(
                                    "Unable to create a portal at {approximate_exit_pos:?}"
                                );
                            }
                            (created?, None)
                        }
                    }
                };

                let mut relative_offset = source_portal.map_or_else(
                    || Vector3::new(0.5, 0.0, 0.0),
                    |source| source.entity_pos_in_portal(pos, &dimensions),
                );
                // LivingEntity, AbstractBoat and AbstractMinecart reset the forward offset.
                if caller.is_living_or_vehicle() {
                    relative_offset.z = 0.0;
                }
                let target_pos = exit_portal.calculate_exit_position(relative_offset, &dimensions);
                let final_pos = PortalSearchResult::find_collision_free_position(
                    &dest_world,
                    caller,
                    target_pos,
                    &dimensions,
                )
                .await?;
                let yaw = Some(exit_portal.teleport_yaw_turn(source_portal_axis));

                Some(PortalDestination::Ready(TeleportTransition {
                    new_world: dest_world,
                    position: final_pos,
                    yaw,
                    pitch: None,
                    relative_rotation: true,
                    missing_respawn_block: false,
                    portal_ticket,
                }))
            }
        }
    }
}

#[derive(Clone)]
pub struct TeleportTransition {
    pub new_world: Arc<World>,
    pub position: Vector3<f64>,
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
    /// Vanilla `Relative.ROTATION`: `yaw` and `pitch` turn the rotation the entity has at teleport.
    pub relative_rotation: bool,
    pub missing_respawn_block: bool,
    /// Where to keep chunks loaded after the teleport, or `None` for the entity's new position.
    pub portal_ticket: Option<BlockPos>,
}

impl TeleportTransition {
    pub(crate) const fn absolute(
        new_world: Arc<World>,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
    ) -> Self {
        Self {
            new_world,
            position,
            yaw,
            pitch,
            relative_rotation: false,
            missing_respawn_block: false,
            portal_ticket: None,
        }
    }
}

pub struct PortalProcessor {
    pub portal_type: PortalType,
    pub entry_position: BlockPos,
    pub portal_time: u32,
    pub inside_portal_this_tick: bool,
    pub destination_world: Arc<World>,
    // Each lookup owns a distinct allocation, even for repeated use of the same gateway.
    pub(crate) gateway_request: Option<Arc<()>>,
}

impl PortalProcessor {
    pub const fn new(
        portal_type: PortalType,
        entry_position: BlockPos,
        destination_world: Arc<World>,
    ) -> Self {
        Self {
            portal_type,
            entry_position,
            portal_time: 0,
            inside_portal_this_tick: true,
            destination_world,
            gateway_request: None,
        }
    }

    pub fn process_portal_teleportation(
        &mut self,
        current_world: &World,
        entity: &dyn crate::entity::EntityBase,
        allowed_to_teleport: bool,
    ) -> bool {
        if self.inside_portal_this_tick {
            self.inside_portal_this_tick = false;
            if allowed_to_teleport {
                let transition_time = self
                    .portal_type
                    .get_portal_transition_time(current_world, entity);
                let elapsed = self.portal_time;
                self.portal_time += 1;
                elapsed >= transition_time
            } else {
                false
            }
        } else {
            self.decay_tick();
            false
        }
    }

    pub const fn decay_tick(&mut self) {
        self.portal_time = self.portal_time.saturating_sub(4);
    }

    #[must_use]
    pub const fn has_expired(&self) -> bool {
        self.portal_time == 0
    }
}
