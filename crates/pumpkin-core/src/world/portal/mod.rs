use std::sync::Arc;

use crate::block::entities::end_gateway::{EndGatewayBlockEntity, GatewayExit};
use pumpkin_data::Block;
use pumpkin_data::block_properties::{HorizontalAxis, NetherPortalLikeProperties};
use pumpkin_data::dimension::Dimension;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;

use super::World;

pub mod end;
pub mod nether;
pub mod poi;

pub use nether::{NetherPortal, PortalSearchResult};
pub use poi::PortalPoiStorage;

#[derive(Clone)]
pub struct SourcePortalInfo {
    pub lower_corner: BlockPos,
    pub axis: HorizontalAxis,
    pub width: u32,
    pub height: u32,
}

impl From<&PortalSearchResult> for SourcePortalInfo {
    fn from(result: &PortalSearchResult) -> Self {
        Self {
            lower_corner: result.lower_corner,
            axis: result.axis,
            width: result.width,
            height: result.height,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PortalType {
    Nether,
    End,
    EndGateway,
}

pub(crate) enum PortalDestination {
    Ready(TeleportTransition),
    // Wait before platform creation and the entity-specific teleport hook.
    AwaitAdmission {
        transition: TeleportTransition,
        revision: u64,
        epoch: u64,
    },
    // The teleport event has already approved the absolute destination.
    RetryCargo {
        vehicle: Option<i32>,
        transition: TeleportTransition,
        revision: u64,
        epoch: u64,
    },
    Gateway(Arc<()>, Option<GatewayExit>),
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
                let entity_type = entity.get_entity().entity_type;
                let level_info = current_world.level_info.load();
                match entity_type.id {
                    id if id == pumpkin_data::entity::EntityType::PLAYER.id => (current_world
                        .get_player_by_id(entity.get_entity().entity_id))
                    .map_or(80, |player| match player.gamemode.load() {
                        pumpkin_util::GameMode::Creative => {
                            level_info.game_rules.players_nether_portal_creative_delay as u32
                        }
                        _ => level_info.game_rules.players_nether_portal_default_delay as u32,
                    }),
                    _ => 0,
                }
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
        })
    }

    pub(crate) async fn get_portal_destination(
        &self,
        current_level: &World,
        dest_world: Arc<World>,
        caller: &dyn crate::entity::EntityBase,
        entry_pos: BlockPos,
        source_portal: Option<&SourcePortalInfo>,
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
                let (clamped_x, clamped_z) = {
                    let worldborder = dest_world
                        .worldborder
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    worldborder.clamp_block(
                        (pos.x * teleportation_scale).floor() as i32,
                        (pos.z * teleportation_scale).floor() as i32,
                    )
                };

                let approximate_exit_pos =
                    BlockPos::new(clamped_x, pos.y.floor() as i32, clamped_z);
                // Vanilla `getExitPortal`: the axis of the block the entity entered by,
                // as it is now, or X if that is no longer a portal.
                let (entry_block, entry_state) = current_level.get_block_and_state_id(&entry_pos);
                let source_portal_axis = if entry_block == &Block::NETHER_PORTAL {
                    NetherPortalLikeProperties::from_state_id(entry_state).axis
                } else {
                    HorizontalAxis::X
                };

                let mut exit_portal =
                    NetherPortal::search_for_portal(&dest_world, approximate_exit_pos).await;

                if exit_portal.is_none() {
                    let center_chunk =
                        Vector2::new(approximate_exit_pos.0.x >> 4, approximate_exit_pos.0.z >> 4);
                    for dx in -1..=1 {
                        for dz in -1..=1 {
                            let chunk_pos = Vector2::new(center_chunk.x + dx, center_chunk.y + dz);
                            dest_world
                                .level
                                .try_get_or_fetch_chunk(chunk_pos, |_| ())
                                .await?;
                        }
                    }

                    if let Some((build_pos, axis, is_fallback)) = NetherPortal::find_safe_location(
                        &dest_world,
                        approximate_exit_pos,
                        source_portal_axis,
                    ) {
                        NetherPortal::build_portal_frame(&dest_world, build_pos, axis, is_fallback);
                        exit_portal = Some(PortalSearchResult {
                            lower_corner: build_pos,
                            axis,
                            width: 2,
                            height: 3,
                        });
                    }
                }

                let (final_pos, yaw) = exit_portal.map_or_else(
                    || (approximate_exit_pos.0.to_f64(), None),
                    |exit_portal| {
                        let relative_offset = source_portal.map_or_else(
                            || Vector3::new(0.5, 0.0, 0.0),
                            |source| {
                                let source_result = PortalSearchResult {
                                    lower_corner: source.lower_corner,
                                    axis: source.axis,
                                    width: source.width,
                                    height: source.height,
                                };
                                source_result.entity_pos_in_portal(pos, &dimensions)
                            },
                        );
                        let target_pos =
                            exit_portal.calculate_exit_position(relative_offset, &dimensions);
                        let collision_free_pos =
                            exit_portal.find_open_position(&dest_world, target_pos, &dimensions);
                        let yaw = exit_portal.teleport_yaw_turn(source_portal_axis);
                        (collision_free_pos, Some(yaw))
                    },
                );

                Some(PortalDestination::Ready(TeleportTransition {
                    new_world: dest_world,
                    position: final_pos,
                    yaw,
                    pitch: None,
                    relative_rotation: true,
                    missing_respawn_block: false,
                }))
            }
        }
    }
}

pub struct TeleportTransition {
    pub new_world: Arc<World>,
    pub position: Vector3<f64>,
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
    /// Vanilla `Relative.ROTATION`: `yaw` and `pitch` turn the rotation the entity has at teleport.
    pub relative_rotation: bool,
    pub missing_respawn_block: bool,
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
        }
    }
}

pub struct PortalProcessor {
    pub portal_type: PortalType,
    pub entry_position: BlockPos,
    pub portal_time: u32,
    pub inside_portal_this_tick: bool,
    pub destination_world: Arc<World>,
    pub source_portal: Option<SourcePortalInfo>,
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
            source_portal: None,
            gateway_request: None,
        }
    }

    pub const fn set_source_portal(&mut self, info: SourcePortalInfo) {
        self.source_portal = Some(info);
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
                self.portal_time += 1;
                let transition_time = self
                    .portal_type
                    .get_portal_transition_time(current_world, entity);
                self.portal_time >= transition_time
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
