//! Check packet targets after decoding and before the handler changes the world.
//! If a target is outside this turn's regions, keep the filtered packet at the
//! front of the batch and retry it with the additional regions locked.

use pumpkin_scheduler::{RegionContext, RegionRoute};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use super::{Player, Server, World};

#[derive(Default)]
pub struct PacketRegions<'a> {
    current: Option<(&'a World, &'a RegionContext)>,
    pub(super) missing: Vec<RegionRoute>,
}

impl<'a> PacketRegions<'a> {
    pub(super) const fn new(world: &'a World, context: &'a RegionContext) -> Self {
        Self {
            current: Some((world, context)),
            missing: Vec::new(),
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
            self.require(world.regions().region_at(pos.chunk_position()));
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

    pub(crate) fn entity(&mut self, id: i32) -> bool {
        if let Some((world, _)) = self.current
            && let Some(target) = world.get_entity_by_id(id)
        {
            let entity = target.get_entity();
            self.require(
                world
                    .regions()
                    .published_region_for_member(entity.region_member()),
            );
            self.require(world.regions().region_at(entity.chunk_pos.load()));
        }
        self.missing.is_empty()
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
