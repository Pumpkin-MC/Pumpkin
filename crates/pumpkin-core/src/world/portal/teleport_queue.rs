//! Portal tickets and the queue of portal crossings and mounts.
//!
//! Vanilla `TicketType.PORTAL`.

use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::plugin::api::events::player::player_teleport::TeleportCause;
use crate::world::{World, portal, region};
use pumpkin_data::dimension::Dimension;
use pumpkin_data::entity::EntityType;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use rustc_hash::FxHashSet;
use std::sync::Arc;

/// A portal crossing waiting for access to the source and destination.
///
/// The world looks up the entity by ID when it processes the crossing.
/// If the entity has left the world in the meantime, the request is discarded.
pub(in crate::world) struct PendingPortalTeleport {
    revision: u64,
    destination: Option<Arc<pumpkin_world::level::FetchTicket>>,
    entity_id: i32,
    cause: TeleportCause,
    transition: portal::PortalDestination,
}

impl World {
    /// Vanilla `ServerLevel.isAllowedToEnterPortal`.
    pub(crate) fn is_allowed_to_enter_portal(&self, to: &Self) -> bool {
        to.dimension != Dimension::THE_NETHER
            || self
                .level_info
                .load()
                .game_rules
                .allow_entering_nether_using_portals
    }

    // Java's radius 3 portal ticket keeps the central 3x3 entity-ticking for 300 ticks.
    pub(in crate::world) const PORTAL_TICKET_TIMEOUT: i64 = 300;

    const PORTAL_TICKET_LEVEL: i8 =
        pumpkin_world::chunk_system::ChunkLoading::get_level_from_simulation_distance(1);

    pub(crate) fn place_portal_ticket(&self, pos: BlockPos) {
        let center = pos.chunk_position();
        let expires = self
            .get_world_age()
            .saturating_add(Self::PORTAL_TICKET_TIMEOUT);
        let mut tickets = self
            .portal_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if tickets.insert(center, expires).is_none() {
            let mut loading = self
                .level
                .chunk_loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loading.add_ticket(center, Self::PORTAL_TICKET_LEVEL);
            loading.send_change();
        }
    }

    fn portal_chunks(center: Vector2<i32>) -> impl Iterator<Item = Vector2<i32>> {
        pumpkin_data::chunk_view_lut::get_chebyshev_square(1)
            .iter()
            .map(move |&(x, z)| center.add_raw(i32::from(x), i32::from(z)))
    }

    pub(crate) fn has_portal_ticket(&self, pos: Vector2<i32>) -> bool {
        let now = self.get_world_age();
        let tickets = self
            .portal_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::portal_chunks(pos)
            .any(|center| tickets.get(&center).is_some_and(|expires| *expires > now))
    }

    pub(in crate::world) fn collect_portal_chunks(&self, active: &mut FxHashSet<Vector2<i32>>) {
        let now = self.get_world_age();
        self.portal_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|center, expires| {
                if now >= *expires {
                    let mut loading = self
                        .level
                        .chunk_loading
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    loading.remove_ticket(*center, Self::PORTAL_TICKET_LEVEL);
                    loading.send_change();
                    return false;
                }
                active.extend(Self::portal_chunks(*center));
                true
            });
    }

    // ASYNC: Load the exit in the portal lookup task, before the world tick waits on its owners.
    pub(crate) async fn queue_portal_teleport(
        &self,
        entity_id: i32,
        revision: u64,
        cause: TeleportCause,
        transition: portal::PortalDestination,
    ) {
        let ticket = match &transition {
            portal::PortalDestination::Ready(exit) => {
                let chunk = BlockPos::floored_v(exit.position).chunk_position();
                let Some(ticket) = exit.new_world.level.retain_chunk(chunk).await else {
                    return;
                };
                if exit.new_world.regions().is_closed() {
                    return;
                }
                Some(ticket)
            }
            portal::PortalDestination::Gateway(..) => None,
        };
        if self.regions().is_closed() {
            return;
        }
        self.pending_portal_teleports.push(PendingPortalTeleport {
            revision,
            destination: ticket.map(Arc::new),
            entity_id,
            cause,
            transition,
        });
    }

    pub(crate) fn queue_pending_mount(&self, vehicle_id: i32, player: &Player) {
        // Reconnecting gives the same account a new entity ID.
        self.pending_mounts.push((vehicle_id, player.entity_id()));
    }

    fn complete_gateway(
        self: &Arc<Self>,
        target: &Arc<dyn EntityBase>,
        revision: u64,
        request: &Arc<()>,
        exit: Option<crate::block::entities::end_gateway::GatewayExit>,
    ) {
        let entity = target.get_entity();
        if !Arc::ptr_eq(&entity.world.load(), self) {
            return;
        }
        // Release a suspended pearl even when lookup failed or a newer teleport won.
        let accepted = entity
            .portal_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_if(|portal| {
                portal
                    .gateway_request
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, request))
            });
        if accepted.is_none() || entity.teleport_revision() != revision || !target.can_use_portal()
        {
            return;
        }
        let Some(position) = exit.and_then(|prepared| prepared.resolve(self)) else {
            return;
        };
        let angle = (entity.entity_type == &EntityType::ENDER_PEARL).then_some(0.0);
        Entity::complete_portal_teleport(
            self,
            target,
            TeleportCause::EndGateway,
            portal::TeleportTransition::absolute(self.clone(), position, angle, angle),
            None,
        );
    }

    // ASYNC: A portal crossing may need regions in both worlds before it can move the riders.
    pub(in crate::world) async fn drain_pending_portal_teleports(
        self: &Arc<Self>,
    ) -> Result<(), region::RegionAccessError> {
        // A region can disappear between planning and dispatch. Leave retries
        // for the next drain so one missing destination cannot stall the tick.
        for _ in 0..self.pending_portal_teleports.len() {
            let Some(pending) = self.pending_portal_teleports.pop() else {
                break;
            };
            let Some(entity) = self.get_entity_by_id(pending.entity_id) else {
                continue;
            };
            let transition = match pending.transition {
                portal::PortalDestination::Ready(ref transition) => transition,
                portal::PortalDestination::Gateway(request, exit) => {
                    // Resolving an exit can build an island before the landing region is known.
                    self.run_shared_gameplay(move |world| {
                        world.complete_gateway(&entity, pending.revision, &request, exit);
                    })
                    .await?;
                    continue;
                }
            };
            if entity.get_entity().teleport_revision() != pending.revision {
                continue;
            }
            let position = BlockPos::floored_v(transition.position);
            let crossing = transition.clone();
            let destination = pending.destination.clone();
            let result = self
                .run_entity_transition(
                    entity,
                    transition.new_world.clone(),
                    position,
                    Vec::new(),
                    move |world, entity| {
                        if entity.get_entity().teleport_revision() == pending.revision {
                            Entity::complete_portal_teleport(
                                world,
                                entity,
                                pending.cause,
                                crossing,
                                destination,
                            );
                        }
                    },
                )
                .await;
            if let Err(error) = result {
                if !error.is_owner_unavailable() {
                    return Err(error);
                }
                if !self.regions().is_closed() && !transition.new_world.regions().is_closed() {
                    self.pending_portal_teleports.push(pending);
                }
            }
        }
        for _ in 0..self.pending_mounts.len() {
            let Some((vehicle_id, player_id)) = self.pending_mounts.pop() else {
                break;
            };
            let Some(vehicle) = self.get_entity_by_id(vehicle_id) else {
                continue;
            };
            let Some(player) = self.get_player_by_id(player_id) else {
                continue;
            };
            let position = vehicle.get_entity().block_pos.load();
            let result = self
                .run_entity_transition(
                    vehicle,
                    self.clone(),
                    position,
                    vec![player.clone()],
                    move |world, vehicle| {
                        if player.get_entity().is_removed()
                            || player.get_entity().has_vehicle()
                            || !Arc::ptr_eq(&player.get_entity().world.load(), world)
                        {
                            return;
                        }
                        vehicle
                            .get_entity()
                            .add_passenger_forced(vehicle.clone(), player);
                    },
                )
                .await;
            if let Err(error) = result {
                if !error.is_owner_unavailable() {
                    return Err(error);
                }
                if !self.regions().is_closed() {
                    self.pending_mounts.push((vehicle_id, player_id));
                }
            }
        }
        Ok(())
    }
}
