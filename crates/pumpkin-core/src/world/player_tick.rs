//! Processes player input in order, even when a packet moves the player to
//! another region.
//!
//! A player can confirm a teleport and start breaking a block at the
//! destination in the same tick. Locking the region where the player started
//! would leave the block at the destination unprotected.
//!
//! Each player gets a turn. Before the turn starts, the world checks which
//! regions the player and any ongoing interactions need. If a packet moves
//! the player to another region, the turn releases its locks. It resumes
//! with the next packet once the new region takes over.
//!
//! The target of a packet can also change. A plugin can redirect an interaction
//! to a block in another region. In that case the turn keeps the edited packet
//! ahead of the rest of the queue while it waits for the additional region.
//! The packet counts once toward the player's limit and the plugin sees it once.

use std::sync::{Arc, atomic::Ordering::Relaxed};

use pumpkin_protocol::{RawPacket, java::server::play::ActionType};
use pumpkin_scheduler::{RegionContext, RegionRoute, SchedulerError};
use pumpkin_util::math::vector2::Vector2;

use super::{World, region::RegionAccessError};
use crate::{
    entity::{EntityBase, player::Player},
    net::ClientPlatform,
    server::Server,
};

mod packet;
pub use packet::PacketRegions;

enum TurnResult {
    Done,
    Retry,
}

type PlayerAction =
    dyn Fn(&Arc<World>, &mut PlayerTurn, &RegionContext) -> TurnResult + Send + Sync;

/// Carries one player's progress through a batch, including any packet
/// that still needs a region before its handler can finish.
struct PlayerTurn {
    index: usize,
    player: Arc<Player>,
    // Cancelled packets count toward the limit. A packet waiting for a region
    // has already counted and must not fire PacketReceivedEvent again.
    remaining: usize,
    pending: Option<RawPacket>,
    pending_interaction: Option<(Arc<dyn EntityBase>, ActionType)>,
    unpublished_chunk: Option<Vector2<i32>>,
    targets: Vec<RegionRoute>,
}

impl PlayerTurn {
    const fn new(index: usize, player: Arc<Player>) -> Self {
        Self {
            index,
            player,
            remaining: Player::MAX_PACKETS_PER_TICK,
            pending: None,
            pending_interaction: None,
            unpublished_chunk: None,
            targets: Vec::new(),
        }
    }

    fn active(&self, world: &Arc<World>, packets: bool) -> bool {
        world.can_tick_player(&self.player, packets)
    }

    /// Includes interactions that can outlast the packet that started them.
    /// A player can still be mining a block after moving to another chunk.
    fn regions(&self, world: &World, published: Option<RegionRoute>) -> Vec<RegionRoute> {
        let player = &self.player;
        let entity = player.get_entity();
        let directory = world.regions();
        let mut routes = Vec::new();
        let mut add = |route: Option<RegionRoute>| {
            if let Some(route) = route
                && !routes.contains(&route)
            {
                routes.push(route);
            }
        };
        add(published);
        add(directory.region_at(entity.chunk_pos.load()));
        for id in super::entity_islands::links_of(player.as_ref())
            .into_iter()
            .chain(player.camera_target_id.load())
        {
            if let Some(target) = world.get_entity_by_id(id) {
                add(directory.published_region_for_member(target.get_entity().region_member()));
                add(directory.region_at(target.get_entity().chunk_pos.load()));
            }
        }
        for (active, position) in [
            (&player.mining, &player.mining_pos),
            (&player.has_delayed_destroy, &player.delayed_destroy_pos),
        ] {
            if active.load(Relaxed) {
                let pos = *position
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                add(directory.region_at(pos.chunk_position()));
            }
        }
        if self.remaining == Player::MAX_PACKETS_PER_TICK
            && let ClientPlatform::Java(client) = player.client.as_ref()
        {
            let positions = client
                .pending_block_entity_resync
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for pos in positions.iter() {
                add(directory.region_at(pos.chunk_position()));
            }
        }
        for &route in &self.targets {
            if directory.is_current(route) {
                add(Some(route));
            }
        }
        routes
    }

    fn current_route(&self, world: &World) -> Option<RegionRoute> {
        let entity = self.player.get_entity();
        let directory = world.regions();
        let published = directory.published_region_for_member(entity.region_member())?;
        (directory.region_at(entity.chunk_pos.load()) == Some(published)).then_some(published)
    }

    fn process_packets(
        &mut self,
        world: &Arc<World>,
        server: &Arc<Server>,
        context: Option<&RegionContext>,
    ) -> TurnResult {
        use crate::plugin::server::packet::PacketReceivedEvent;

        let player = &self.player;
        if matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
            return TurnResult::Done;
        }
        while self.remaining > 0 || self.pending.is_some() {
            if self.pending.is_none() {
                let Some(raw) = player.inbound_packets.pop() else {
                    break;
                };
                self.remaining -= 1;
                if server.plugin_manager.has_handlers::<PacketReceivedEvent>() {
                    self.pending = player.filter_inbound_packet(server, raw);
                    if !self.active(world, true) {
                        break;
                    }
                    if context.is_some_and(|ctx| self.current_route(world) != Some(ctx.route())) {
                        return TurnResult::Retry;
                    }
                } else {
                    self.pending = Some(raw);
                }
            }
            let Some(packet) = self.pending.as_ref() else {
                continue;
            };
            let mut regions =
                context.map_or_else(PacketRegions::default, |ctx| PacketRegions::new(world, ctx));
            regions.pending_interaction = self.pending_interaction.take();
            player.handle_inbound_packet(server, packet, &mut regions);
            self.pending_interaction = regions.pending_interaction;
            self.unpublished_chunk = regions.unpublished_chunk;
            if self.unpublished_chunk.is_some() || !regions.missing.is_empty() {
                self.targets.extend(regions.missing);
                return TurnResult::Retry;
            }
            self.targets.clear();
            self.pending = None;
            if let Some(context) = context {
                if !self.active(world, true) {
                    break;
                }
                if self.current_route(world) != Some(context.route()) {
                    return TurnResult::Retry;
                }
            } else if player.client.closed() {
                break;
            }
        }
        TurnResult::Done
    }
}

impl Player {
    pub(super) fn needs_packet_processing(&self) -> bool {
        if !self.inbound_packets.is_empty() {
            return true;
        }
        // A rejected block break can leave an acknowledgement and block
        // entity data to send even if the client sends nothing this tick.
        let ClientPlatform::Java(client) = self.client.as_ref() else {
            return false;
        };
        client.packet_sequence.load(Relaxed) != -1
            || !client
                .pending_block_entity_resync
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
    }
}

impl World {
    /// A single owner makes dependency planning unnecessary. Workers still recheck ownership.
    pub(super) fn single_player_region<'a>(
        &self,
        mut players: impl Iterator<Item = &'a Arc<Player>>,
    ) -> Option<RegionRoute> {
        let directory = self.regions();
        let route = directory.single_region()?;
        players
            .all(|player| {
                directory.published_region_for_member(player.get_entity().region_member())
                    == Some(route)
            })
            .then_some(route)
    }

    pub(super) fn player_turn_routes(
        &self,
        player: &Arc<Player>,
        published: RegionRoute,
    ) -> Vec<RegionRoute> {
        PlayerTurn::new(0, player.clone()).regions(self, Some(published))
    }

    pub(super) fn player_route_is_current(&self, player: &Player) -> bool {
        let entity = player.get_entity();
        let directory = self.regions();
        directory
            .published_region_for_member(entity.region_member())
            .is_some_and(|route| directory.region_at(entity.chunk_pos.load()) == Some(route))
    }

    // ASYNC: Wait for pending region changes only if a player's route is stale.
    pub(super) async fn publish_player_routes<'a>(
        &self,
        players: impl IntoIterator<Item = &'a Arc<Player>>,
    ) -> Result<(), SchedulerError> {
        if self.regions().needs_maintenance() {
            self.try_maintain_regions()?;
            if self.regions().needs_maintenance()
                && players.into_iter().any(|player| {
                    !player.get_entity().is_removed()
                        && std::ptr::eq(player.world().as_ref(), self)
                        && !self.player_route_is_current(player)
                })
            {
                self.maintain_regions().await?;
            }
        }
        Ok(())
    }

    /// Recheck a lone player's mining target, vehicle and other links after
    /// acquiring the region. A packet may have changed any of them.
    pub(super) fn try_tick_player(
        self: &Arc<Self>,
        server: &Server,
        player: &Arc<Player>,
        route: RegionRoute,
        terrain_deadline: Option<std::time::Instant>,
    ) -> bool {
        let turn = PlayerTurn::new(0, player.clone());
        if !turn.active(self, false)
            || turn.current_route(self) != Some(route)
            || turn
                .regions(self, Some(route))
                .iter()
                .any(|&other| other != route)
        {
            return false;
        }
        player.tick_with_chunk_deadline(server, terrain_deadline);
        true
    }

    pub(super) fn can_tick_player(self: &Arc<Self>, player: &Arc<Player>, packets: bool) -> bool {
        !player.client.closed()
            && Arc::ptr_eq(&player.world(), self)
            && (self
                .get_player_by_id(player.entity_id())
                .is_some_and(|current| Arc::ptr_eq(player, &current))
                || (packets && player.is_out_of_level()))
    }

    /// Runs a callback for each player still in this world when their turn starts.
    // ASYNC: A player can move while another operation holds their region.
    pub(crate) async fn run_player_batches<F>(
        self: &Arc<Self>,
        players: Vec<Arc<Player>>,
        work: F,
    ) -> Result<(), RegionAccessError>
    where
        F: Fn(&Arc<Self>, Arc<Player>) + Send + Sync + 'static,
    {
        if self
            .server
            .upgrade()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler)
        {
            return self
                .run_player_turns(players, None, move |world, turn, _| {
                    work(world, turn.player.clone());
                    TurnResult::Done
                })
                .await;
        }
        self.run_player_groups(players, false, work).await
    }

    async fn run_player_groups<F>(
        self: &Arc<Self>,
        players: Vec<Arc<Player>>,
        packets: bool,
        work: F,
    ) -> Result<(), RegionAccessError>
    where
        F: Fn(&Arc<Self>, Arc<Player>) + Send + Sync + 'static,
    {
        let world = self.clone();
        self.run_batches(
            players,
            move |player| {
                Arc::ptr_eq(&player.world(), &world).then(|| player.get_entity().chunk_pos.load())
            },
            true,
            move |world, players| {
                let _batch = packets
                    .then(|| crate::net::java::PacketBatch::new(players.iter().map(AsRef::as_ref)));
                for player in players {
                    // A disconnect can leave the player's world pointer intact.
                    if world.can_tick_player(&player, packets)
                        && RegionContext::current().is_some_and(|context| {
                            world
                                .regions()
                                .region_at(player.get_entity().chunk_pos.load())
                                == Some(context.route())
                        })
                    {
                        work(world, player);
                    }
                }
            },
        )
        .await
    }

    /// Both normal and frozen ticks process input after flushing block changes.
    // ASYNC: Movement can change which region must handle the next packet.
    pub(crate) async fn process_player_packets(
        self: &Arc<Self>,
        server: &Arc<Server>,
    ) -> Result<(), RegionAccessError> {
        self.process_packets_except(server, &pumpkin_world::region::DeferredRegions::default())
            .await
    }

    /// Players watching the End credits still send packets, including the request
    /// to respawn. They stay out of the gameplay tick until they return to a level.
    #[expect(
        clippy::rc_buffer,
        reason = "reuse the player list when nobody is watching the credits"
    )]
    pub(super) fn packet_players(
        &self,
        deferred: &pumpkin_world::region::DeferredRegions,
    ) -> Arc<Vec<Arc<Player>>> {
        if self.players_in_credits.load().is_empty() {
            return self.ticking_players(deferred);
        }

        // A cancelled portal transfer can put a player back in the level
        // between the two reads. Take both snapshots together to avoid a second turn.
        let (mut players, credits) = {
            let _registration = self
                .entity_registration
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                self.players.load_full(),
                self.players_in_credits.load_full(),
            )
        };
        let players_for_tick = Arc::make_mut(&mut players);
        players_for_tick.extend(credits.iter().cloned());
        if !deferred.is_empty() {
            players_for_tick.retain(|player| {
                !deferred.contains_player(player.entity_id(), player.get_entity().chunk_pos.load())
            });
        }
        players
    }

    pub(super) async fn process_packets_except(
        self: &Arc<Self>,
        server: &Arc<Server>,
        deferred: &pumpkin_world::region::DeferredRegions,
    ) -> Result<(), RegionAccessError> {
        self.process_packet_batch(
            server,
            Arc::unwrap_or_clone(self.packet_players(deferred)),
            Vec::new(),
        )
        .await
    }

    pub(super) async fn process_packet_batch(
        self: &Arc<Self>,
        server: &Arc<Server>,
        players: Vec<Arc<Player>>,
        idle_viewers: Vec<Arc<Player>>,
    ) -> Result<(), RegionAccessError> {
        let server = server.clone();
        if !server.advanced_config.world.region_tick_scheduler {
            return self
                .run_player_groups(players, true, move |world, player| {
                    player.acknowledge_block_changes(&rustc_hash::FxHashSet::default());
                    PlayerTurn::new(0, player).process_packets(world, &server, None);
                })
                .await;
        }
        // A busy region can leave last tick's changes unsent. Ignore new changes
        // from this batch so they don't keep delaying earlier acknowledgements.
        let pending: rustc_hash::FxHashSet<_> = self
            .unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .map(pumpkin_util::math::position::BlockPos::chunk_position)
            .collect();
        self.run_player_turns(
            players,
            Some(idle_viewers.into()),
            move |world, turn, context| {
                if turn.remaining == Player::MAX_PACKETS_PER_TICK {
                    turn.player.acknowledge_block_changes(&pending);
                }
                turn.process_packets(world, &server, Some(context))
            },
        )
        .await
    }

    // ASYNC: Release the previous regions before waiting for a new set after a move.
    async fn run_player_turns<F>(
        self: &Arc<Self>,
        players: Vec<Arc<Player>>,
        packet_viewers: Option<Arc<[Arc<Player>]>>,
        work: F,
    ) -> Result<(), RegionAccessError>
    where
        F: Fn(&Arc<Self>, &mut PlayerTurn, &RegionContext) -> TurnResult + Send + Sync + 'static,
    {
        let mut pending: Vec<_> = players
            .into_iter()
            .enumerate()
            .map(|(index, player)| PlayerTurn::new(index, player))
            .collect();
        let work: Arc<PlayerAction> = Arc::new(work);
        let mut first_attempt = true;
        while !pending.is_empty() {
            if pending.iter().any(|turn| turn.unpublished_chunk.is_some()) {
                self.level
                    .maintain_regions_for(
                        pending
                            .iter_mut()
                            .filter_map(|turn| turn.unpublished_chunk.take()),
                    )
                    .await?;
            } else {
                self.publish_player_routes(pending.iter().map(|turn| &turn.player))
                    .await?;
            }
            pending.retain(|turn| turn.active(self, packet_viewers.is_some()));
            let work = work.clone();
            let viewers = packet_viewers.clone();
            let apply = move |world: &Arc<Self>, context: &RegionContext, turns| {
                world.apply_player_turns(turns, context, viewers.as_deref(), &*work)
            };
            let mut waiting = Vec::new();
            pending = if first_attempt
                && !pending.is_empty()
                && let Some(route) =
                    self.single_player_region(pending.iter().map(|turn| &turn.player))
            {
                self.run_single_region_group(route, pending, apply).await?
            } else {
                let revision = self.regions().revision();
                let mut items = Vec::with_capacity(pending.len());
                for turn in pending {
                    let published = self
                        .regions()
                        .published_region_for_member(turn.player.get_entity().region_member());
                    if published.is_none() {
                        // After a merge, retry a dequeued packet here. New arrivals still have
                        // their packets in the inbound queue.
                        if turn.pending.is_some()
                            && (self.regions().needs_maintenance()
                                || self.regions().revision() != revision)
                        {
                            waiting.push(turn);
                        }
                        continue;
                    }
                    items.push((turn.regions(self, published), turn));
                }
                self.run_region_groups(items, apply).await?
            };
            first_attempt = false;
            #[cfg(test)]
            for route in pending.iter().flat_map(|turn| &turn.targets) {
                let _ = super::region_tests::PACKET_RETRY_ROUTE.try_with(|tx| tx.send(*route));
            }
            pending.extend(waiting);
            pending.sort_unstable_by_key(|turn| turn.index);
        }
        Ok(())
    }

    fn apply_player_turns(
        self: &Arc<Self>,
        turns: Vec<PlayerTurn>,
        context: &RegionContext,
        packet_viewers: Option<&[Arc<Player>]>,
        work: &PlayerAction,
    ) -> Result<Vec<PlayerTurn>, SchedulerError> {
        let _batch = packet_viewers.map(|idle| {
            crate::net::java::PacketBatch::new(
                turns
                    .iter()
                    .map(|turn| turn.player.as_ref())
                    .chain(idle.iter().map(AsRef::as_ref)),
            )
        });
        let mut retry = Vec::new();
        for mut turn in turns {
            if !turn.active(self, packet_viewers.is_some()) {
                continue;
            }
            let Some(route) = turn.current_route(self) else {
                retry.push(turn);
                continue;
            };
            if turn
                .regions(self, Some(route))
                .into_iter()
                .any(|route| !context.contains_route(route))
            {
                retry.push(turn);
                continue;
            }
            let result = self.try_player_step(context, route, || {
                let selected =
                    RegionContext::current().ok_or(SchedulerError::InactiveRegionContext)?;
                Ok::<_, SchedulerError>(work(self, &mut turn, &selected))
            })?;
            if !matches!(result.transpose()?, Some(TurnResult::Done)) {
                retry.push(turn);
            }
        }
        Ok(retry)
    }
}
