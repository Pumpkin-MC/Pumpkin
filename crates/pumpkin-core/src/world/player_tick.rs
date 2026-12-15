//! A packet can move a player to another region. Finish that packet, release the
//! old region and resume the same player's queue in the new one. If a plugin
//! changes the packet's target, keep its edits while waiting for that region.

use std::sync::{Arc, atomic::Ordering::Relaxed};

use pumpkin_protocol::RawPacket;
use pumpkin_scheduler::{
    CpuExecutor, CpuWorkClass, RegionContext, RegionOwner, RegionRoute, SchedulerError,
};

use super::{
    World,
    region::{RegionAccessError, group_region_work},
};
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

struct PlayerTurn {
    index: usize,
    player: Arc<Player>,
    // Cancelled packets count toward the limit. A packet waiting for a region
    // has already counted and must not fire PacketReceivedEvent again.
    remaining: usize,
    pending: Option<RawPacket>,
    targets: Vec<RegionRoute>,
}

impl PlayerTurn {
    const fn new(index: usize, player: Arc<Player>) -> Self {
        Self {
            index,
            player,
            remaining: Player::MAX_PACKETS_PER_TICK,
            pending: None,
            targets: Vec::new(),
        }
    }

    fn active(&self, world: &Arc<World>) -> bool {
        !self.player.client.closed()
            && Arc::ptr_eq(&self.player.world(), world)
            && world
                .get_player_by_id(self.player.entity_id())
                .is_some_and(|current| Arc::ptr_eq(&self.player, &current))
    }

    fn regions(&self, world: &World) -> Vec<RegionRoute> {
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
        add(directory.published_region_for_member(entity.region_member()));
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
        if self.remaining == Player::MAX_PACKETS_PER_TICK {
            player.acknowledge_block_changes();
        }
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
                    if !self.active(world) {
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
            player.handle_inbound_packet(server, packet, &mut regions);
            if !regions.missing.is_empty() {
                self.targets.extend(regions.missing);
                return TurnResult::Retry;
            }
            self.targets.clear();
            self.pending = None;
            if let Some(context) = context {
                if !self.active(world) {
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

impl World {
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
                .run_player_turns(players, move |world, turn, _| {
                    work(world, turn.player.clone());
                    TurnResult::Done
                })
                .await;
        }
        self.run_batches(
            players,
            |player| {
                Arc::ptr_eq(&player.world(), self).then(|| player.get_entity().chunk_pos.load())
            },
            true,
            move |world, player| {
                // Teleports can move a player while this batch waits for its region.
                if Arc::ptr_eq(&player.world(), world)
                    && RegionContext::current().is_some_and(|context| {
                        world
                            .regions()
                            .region_at(player.get_entity().chunk_pos.load())
                            == Some(context.route())
                    })
                {
                    work(world, player);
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
        let players = self.players.load_full().as_ref().clone();
        let server = server.clone();
        if !server.advanced_config.world.region_tick_scheduler {
            return self
                .run_player_batches(players, move |world, player| {
                    if !player.client.closed() {
                        PlayerTurn::new(0, player).process_packets(world, &server, None);
                    }
                })
                .await;
        }
        self.run_player_turns(players, move |world, turn, context| {
            turn.process_packets(world, &server, Some(context))
        })
        .await
    }

    // ASYNC: Release the previous regions before waiting for a new set after a move.
    async fn run_player_turns<F>(
        self: &Arc<Self>,
        players: Vec<Arc<Player>>,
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
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        while !pending.is_empty() {
            self.maintain_regions().await?;
            let mut items = Vec::with_capacity(pending.len());
            for turn in pending {
                if !turn.active(self) {
                    continue;
                }
                let routes = turn.regions(self);
                if self
                    .regions()
                    .published_region_for_member(turn.player.get_entity().region_member())
                    .is_none()
                {
                    let pos = turn.player.get_entity().chunk_pos.load();
                    return Err(RegionAccessError::Unavailable { x: pos.x, z: pos.y });
                }
                items.push((routes, turn));
            }
            let groups = group_region_work(items).map(|(routes, turns)| {
                self.run_player_group(
                    routes.into_values().collect(),
                    turns,
                    &executor,
                    work.clone(),
                )
            });
            pending = Vec::new();
            for result in futures::future::join_all(groups).await {
                pending.extend(result?);
            }
            pending.sort_unstable_by_key(|turn| turn.index);
        }
        Ok(())
    }

    // ASYNC: A region may split or merge before the group gets its turn.
    async fn run_player_group(
        self: &Arc<Self>,
        routes: Vec<RegionRoute>,
        turns: Vec<PlayerTurn>,
        executor: &CpuExecutor,
        work: Arc<PlayerAction>,
    ) -> Result<Vec<PlayerTurn>, SchedulerError> {
        let owners = routes
            .iter()
            .map(|&route| self.regions().owner(route))
            .collect::<Result<Vec<_>, _>>();
        let mut pending = Some(turns);
        let world = self.clone();
        let result = match owners {
            Err(error) => Err(error),
            Ok(owners) => {
                RegionOwner::run_group(owners, |context| {
                    let pending = &mut pending;
                    async move {
                        let retained = context.retain()?;
                        let turns = pending
                            .take()
                            .ok_or(SchedulerError::InactiveRegionContext)?;
                        executor
                            .run(move || {
                                let _retained = retained;
                                context
                                    .execute(|| world.apply_player_turns(turns, &context, &*work))
                            })
                            .await?
                    }
                })
                .await
            }
        };
        // Only retry a retired group if none of its callbacks started.
        if matches!(
            result,
            Err(SchedulerError::Stopped | SchedulerError::StaleRegion { .. })
        ) && let Some(turns) = pending
            && !self.regions().is_closed()
            && routes
                .iter()
                .any(|&route| !self.regions().is_current(route))
        {
            return Ok(turns);
        }
        result
    }

    fn apply_player_turns(
        self: &Arc<Self>,
        turns: Vec<PlayerTurn>,
        context: &RegionContext,
        work: &PlayerAction,
    ) -> Result<Vec<PlayerTurn>, SchedulerError> {
        let mut retry = Vec::new();
        for mut turn in turns {
            if !turn.active(self) {
                continue;
            }
            let Some(route) = turn.current_route(self) else {
                retry.push(turn);
                continue;
            };
            if turn
                .regions(self)
                .into_iter()
                .any(|route| !context.contains_route(route))
            {
                retry.push(turn);
                continue;
            }
            let result = context.with_region(route, || {
                let selected =
                    RegionContext::current().ok_or(SchedulerError::InactiveRegionContext)?;
                Ok::<_, SchedulerError>(work(self, &mut turn, &selected))
            })??;
            if matches!(result, TurnResult::Retry) {
                retry.push(turn);
            }
        }
        Ok(retry)
    }
}
