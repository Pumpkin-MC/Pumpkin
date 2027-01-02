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

use crate::world::shared_gameplay;
use pumpkin_world::region::DeferredRegions;
use tokio::sync::OwnedSemaphorePermit;

/// A portal transfer waits for both regions. The request expires if the entity leaves
/// the source world or a newer teleport supersedes it.
pub(in crate::world) struct PendingPortalTeleport {
    revision: u64,
    destination: Option<Arc<pumpkin_world::level::FetchTicket>>,
    entity_id: i32,
    cause: TeleportCause,
    transition: portal::PortalDestination,
}

enum Transfer {
    Portal(PendingPortalTeleport),
    Mount { vehicle: i32, player: Arc<Player> },
}

struct TransferJob {
    world: Arc<World>,
    pending: Option<Transfer>,
}

impl TransferJob {
    fn complete(mut self, entity: &Arc<dyn EntityBase>) {
        match self.pending.take() {
            Some(Transfer::Portal(pending)) => match pending.transition {
                portal::PortalDestination::Gateway(request, exit) => {
                    self.world
                        .complete_gateway(entity, pending.revision, &request, exit);
                }
                portal::PortalDestination::Ready(transition) => {
                    if entity.get_entity().teleport_revision() == pending.revision {
                        Entity::complete_portal_teleport(
                            &self.world,
                            entity,
                            pending.cause,
                            transition,
                            pending.destination,
                        );
                    }
                }
            },
            Some(Transfer::Mount { player, .. })
                if !player.get_entity().is_removed()
                    && !player.get_entity().has_vehicle()
                    && Arc::ptr_eq(&player.get_entity().world.load(), &self.world) =>
            {
                entity
                    .get_entity()
                    .add_passenger_forced(entity.clone(), player);
            }
            _ => (),
        }
    }
}

// Cancellation before dispatch must preserve the destination ticket or the original rider.
impl Drop for TransferJob {
    fn drop(&mut self) {
        match self.pending.take() {
            Some(Transfer::Portal(pending)) => {
                if let portal::PortalDestination::Ready(exit) = &pending.transition
                    && exit.new_world.regions().is_closed()
                {
                    return;
                }
                self.world.pending_portal_teleports.push(pending);
                if self.world.transfers.is_closed() {
                    self.world.release_pending_portals();
                }
            }
            Some(Transfer::Mount { vehicle, player }) if !self.world.transfers.is_closed() => {
                self.world.queue_pending_mount(vehicle, &player);
            }
            _ => (),
        }
    }
}

impl World {
    // Keep both worlds loaded until the entity reaches its destination.
    pub(crate) fn admit_transfer(&self, destination: &Self) -> Option<[OwnedSemaphorePermit; 2]> {
        Some([
            self.transfers.clone().try_acquire_owned().ok()?,
            destination.transfers.clone().try_acquire_owned().ok()?,
        ])
    }

    pub(crate) fn is_allowed_to_enter_portal(&self, to: &Self) -> bool {
        to.dimension != Dimension::THE_NETHER
            || self
                .level_info
                .load()
                .game_rules
                .allow_entering_nether_using_portals
    }

    // Java's radius 3 portal ticket keeps entities ticking in the central 3x3 chunks for 300 ticks.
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

    // Load the exit during portal lookup so the world tick only waits for region access.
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
        // A lookup can finish after shutdown empties the queue.
        if self.transfers.is_closed() {
            self.release_pending_portals();
        }
    }

    pub(in crate::world) fn release_pending_portals(&self) {
        while self.pending_portal_teleports.pop().is_some() {}
    }

    pub(crate) fn queue_pending_mount(&self, vehicle_id: i32, player: &Player) {
        // A reconnect must not inherit the previous rider's mount.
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
        // Release the pearl even if the exit lookup failed or a newer teleport took over.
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

    pub(in crate::world) async fn drain_pending_portal_teleports(
        self: &Arc<Self>,
    ) -> Result<(), region::RegionAccessError> {
        self.drain_pending_transfers(
            None,
            FxHashSet::default(),
            &mut shared_gameplay::SharedTurn::default(),
        )
        .await
    }

    pub(in crate::world) async fn drain_pending_transfers(
        self: &Arc<Self>,
        turn: Option<(&DeferredRegions, std::time::Instant)>,
        mut delayed: FxHashSet<i32>,
        transfers: &mut shared_gameplay::SharedTurn,
    ) -> Result<(), region::RegionAccessError> {
        transfers.begin_batch();
        let deferred = turn.map(|(regions, _)| regions);
        // Limit retries to one attempt per tick so a missing destination can't stall the queue.
        for _ in 0..self.pending_portal_teleports.len() {
            let Some(pending) = self.pending_portal_teleports.pop() else {
                break;
            };
            let Some(entity) = self.get_entity_by_id(pending.entity_id) else {
                continue;
            };
            if let portal::PortalDestination::Ready(exit) = &pending.transition
                && (entity.get_entity().teleport_revision() != pending.revision
                    || entity.get_entity().is_removed()
                    || !Arc::ptr_eq(&entity.get_entity().world.load(), self)
                    || exit.new_world.regions().is_closed())
            {
                continue;
            }
            if delayed.contains(&pending.entity_id)
                || deferred.is_some_and(|skipped| {
                    skipped.contains_player(pending.entity_id, entity.get_entity().chunk_pos.load())
                })
            {
                delayed.insert(pending.entity_id);
                self.pending_portal_teleports.push(pending);
                continue;
            }
            let id = pending.entity_id;
            let target = match &pending.transition {
                portal::PortalDestination::Ready(exit) => {
                    Some((exit.new_world.clone(), BlockPos::floored_v(exit.position)))
                }
                portal::PortalDestination::Gateway(..) => None,
            };
            let job = TransferJob {
                world: self.clone(),
                pending: Some(Transfer::Portal(pending)),
            };
            let result = if let Some((destination, position)) = target {
                self.run_pending_transfer(
                    turn.map(|(deferred, deadline)| (deferred, deadline, &mut *transfers)),
                    entity,
                    destination,
                    position,
                    Vec::new(),
                    move |_, entity| job.complete(entity),
                )
                .await
            } else {
                // An unknown gateway exit can require generating an island anywhere in the world.
                let admission = turn
                    .map_or(shared_gameplay::TurnAdmission::Drain, |(_, deadline)| {
                        shared_gameplay::TurnAdmission::Retry(deadline)
                    });
                transfers
                    .run(self, admission, move |_| job.complete(&entity))
                    .await
            };
            match result {
                Ok(true) => (),
                Err(error) if !error.is_owner_unavailable() => return Err(error),
                _ => {
                    delayed.insert(id);
                }
            }
        }
        self.drain_pending_mounts(turn, delayed, transfers).await?;
        if self.pending_portal_teleports.is_empty() && self.pending_mounts.is_empty() {
            transfers.clear();
        }
        Ok(())
    }

    async fn drain_pending_mounts(
        self: &Arc<Self>,
        turn: Option<(&DeferredRegions, std::time::Instant)>,
        mut delayed: FxHashSet<i32>,
        transfers: &mut shared_gameplay::SharedTurn,
    ) -> Result<(), region::RegionAccessError> {
        let deferred = turn.map(|(regions, _)| regions);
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
            if vehicle.get_entity().is_removed()
                || !Arc::ptr_eq(&vehicle.get_entity().world.load(), self)
            {
                continue;
            }
            // A rider must wait for the vehicle to finish crossing.
            if delayed.contains(&vehicle_id)
                || delayed.contains(&player_id)
                || deferred.is_some_and(|skipped| {
                    skipped.contains_player(player_id, player.get_entity().chunk_pos.load())
                })
            {
                delayed.extend([vehicle_id, player_id]);
                self.pending_mounts.push((vehicle_id, player_id));
                continue;
            }
            let position = vehicle.get_entity().block_pos.load();
            let job = TransferJob {
                world: self.clone(),
                pending: Some(Transfer::Mount {
                    vehicle: vehicle_id,
                    player: player.clone(),
                }),
            };
            let result = self
                .run_pending_transfer(
                    turn.map(|(deferred, deadline)| (deferred, deadline, &mut *transfers)),
                    vehicle,
                    self.clone(),
                    position,
                    vec![player],
                    move |_, entity| job.complete(entity),
                )
                .await;
            match result {
                Ok(true) => (),
                Err(error) if !error.is_owner_unavailable() => return Err(error),
                _ => delayed.extend([vehicle_id, player_id]),
            }
        }
        Ok(())
    }
}
