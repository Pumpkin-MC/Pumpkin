//! Checks that a packet handler has access to the regions its target occupies.
//!
//! A plugin can edit a packet before the handler sees it. Once the handler
//! knows which block, entity or destination the packet refers to, it checks
//! that the regions locked for the player still cover the target.
//!
//! A failed check records the missing region. The handler must return before
//! changing the world, since the player's turn will try the same packet again.

use std::sync::Arc;

use pumpkin_scheduler::{RegionContext, RegionRoute};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use super::{EntityBase, Player, Server, World};

/// Collects the additional regions needed to handle one packet.
///
/// A successful check only means that no known region is missing. The
/// handler still has to validate the target. The default value skips
/// region checks when regional ticking is disabled.
#[derive(Default)]
pub struct PacketRegions<'a> {
    current: Option<(&'a World, &'a RegionContext)>,
    pub(super) missing: Vec<RegionRoute>,
    pub(crate) pending_attack: Option<Arc<dyn EntityBase>>,
}

impl<'a> PacketRegions<'a> {
    pub(super) const fn new(world: &'a World, context: &'a RegionContext) -> Self {
        Self {
            current: Some((world, context)),
            missing: Vec::new(),
            pending_attack: None,
        }
    }

    fn require(&mut self, route: Option<RegionRoute>) {
        if let Some((_, context)) = self.current
            && let Some(route) = route
            && !context.contains_route(route)
            && !self.missing.contains(&route)
        {
            self.missing.push(route);
        }
    }

    pub(crate) fn block(&mut self, pos: BlockPos) -> bool {
        if let Some((world, _)) = self.current {
            self.require(world.regions().packet_target_route(pos.chunk_position()));
        }
        self.missing.is_empty()
    }

    pub(crate) fn movement(&mut self, position: Vector3<f64>) -> bool {
        self.block(BlockPos::floored_v(Player::clamp_client_position(position)))
    }

    pub(crate) fn teleport(&mut self, player: &Player) -> bool {
        if self.current.is_some() {
            let pending = *player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((_, position)) = pending {
                return self.block(BlockPos::floored_v(position));
            }
        }
        true
    }

    /// An entity's position can change before the region map catches up.
    /// Until then, an interaction needs both the old and the new region.
    pub(crate) fn entity(&mut self, id: i32) -> bool {
        if let Some((world, _)) = self.current
            && let Some(target) = world.get_entity_by_id(id)
        {
            return self.entity_regions(world, target.as_ref());
        }
        self.missing.is_empty()
    }

    fn entity_regions(&mut self, world: &World, target: &dyn EntityBase) -> bool {
        let entity = target.get_entity();
        self.require(
            world
                .regions()
                .published_region_for_member(entity.region_member()),
        );
        self.require(world.regions().packet_target_route(entity.chunk_pos.load()));
        self.missing.is_empty()
    }

    /// A plugin may replace the target after the packet's entity check.
    /// Keep that choice across retries and discard it if the target leaves.
    pub(crate) fn attack_target(
        &mut self,
        target: Arc<dyn EntityBase>,
    ) -> Option<Arc<dyn EntityBase>> {
        let Some((world, _)) = self.current else {
            return Some(target);
        };
        let entity = target.get_entity();
        if !std::ptr::eq(entity.world.load().as_ref(), world)
            || !world
                .get_entity_by_id(entity.entity_id)
                .is_some_and(|current| Arc::ptr_eq(&current, &target))
        {
            return None;
        }
        if !self.entity_regions(world, target.as_ref()) {
            self.pending_attack = Some(target);
            return None;
        }
        Some(target)
    }

    pub(crate) fn spectator_target(&mut self, server: &Server, id: uuid::Uuid) -> bool {
        if let Some((world, _)) = self.current
            && let Some(player) = server.get_player_by_uuid(id)
        {
            // The spectator moves to the target's coordinates in the spectator's world.
            let entity = &player.living_entity.entity;
            self.require(
                world
                    .regions()
                    .published_region_for_member(entity.region_member()),
            );
            self.require(world.regions().region_at(entity.chunk_pos.load()));
        }
        self.missing.is_empty()
    }
}
