//! Checks that a packet handler has access to the regions its target occupies.
//!
//! A plugin can edit a packet before the handler sees it. Once the handler
//! knows which block, entity or destination the packet refers to, it checks
//! that the regions locked for the player still cover the target.
//!
//! A failed check records the missing region. The handler must return before
//! changing the world, since the player's turn will try the same packet again.

use std::sync::Arc;

use pumpkin_protocol::{codec::var_int::VarInt, java::server::play::ActionType};
use pumpkin_scheduler::{RegionContext, RegionRoute};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};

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
    pub(super) unpublished_chunk: Option<Vector2<i32>>,
    pub(crate) pending_interaction: Option<(Arc<dyn EntityBase>, ActionType)>,
}

impl<'a> PacketRegions<'a> {
    pub(super) const fn new(world: &'a World, context: &'a RegionContext) -> Self {
        Self {
            current: Some((world, context)),
            missing: Vec::new(),
            unpublished_chunk: None,
            pending_interaction: None,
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
            let chunk = pos.chunk_position();
            if let Some(route) = world.regions().packet_target_route(chunk) {
                self.require(Some(route));
            } else if world.level.is_chunk_loaded(&chunk) {
                // A chunk can arrive after the player turn acquired its regions.
                self.unpublished_chunk = Some(chunk);
            }
        }
        self.missing.is_empty() && self.unpublished_chunk.is_none()
    }

    pub(crate) fn movement(&mut self, position: Vector3<f64>) -> bool {
        self.block(BlockPos::floored_v(Player::clamp_client_position(position)))
    }

    pub(crate) fn teleport(&mut self, player: &Player, id: VarInt) -> bool {
        if self.current.is_some() {
            let pending = *player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((expected, position)) = pending
                && id == expected
                && id.0
                    == player
                        .teleport_id_count
                        .load(std::sync::atomic::Ordering::Relaxed)
            {
                return self.block(BlockPos::floored_v(position));
            }
        }
        true
    }

    /// An entity's position can change before the region map catches up.
    /// Until then, an interaction needs both the old and the new region.
    pub(crate) fn entity(&mut self, id: i32) -> bool {
        if let Some((world, _)) = self.current
            && let Some(target) = world.get_entity_or_part(id)
        {
            return self.entity_regions(world, target.as_ref());
        }
        self.missing.is_empty()
    }

    fn entity_regions(&mut self, world: &World, target: &dyn EntityBase) -> bool {
        let entity = target.get_entity();
        // Dragon parts have their own hitboxes, but damage runs on the parent.
        let parent = entity.parent_entity();
        let owner = parent.as_deref().map_or(entity, EntityBase::get_entity);
        let published = world
            .regions()
            .published_region_for_member(owner.region_member());
        let chunk = owner.chunk_pos.load();
        let current = world.regions().packet_target_route(chunk);
        self.require(published);
        self.require(current);
        if current.is_none()
            && (world.regions().needs_maintenance() || world.level.is_chunk_loaded(&chunk))
        {
            self.unpublished_chunk = Some(chunk);
        }
        if published.is_none() && current.is_none() {
            return false;
        }
        if parent.is_some() {
            return self.block(entity.block_pos.load());
        }
        self.missing.is_empty() && self.unpublished_chunk.is_none()
    }

    /// A plugin may replace the target after the packet's entity check.
    /// Keep that choice across retries and discard it if the target leaves.
    pub(crate) fn interaction_target(
        &mut self,
        target: Arc<dyn EntityBase>,
        action: ActionType,
    ) -> Option<Arc<dyn EntityBase>> {
        let Some((world, _)) = self.current else {
            return Some(target);
        };
        let entity = target.get_entity();
        if !std::ptr::eq(entity.world.load().as_ref(), world)
            || !world
                .get_entity_or_part(entity.entity_id)
                .is_some_and(|current| Arc::ptr_eq(&current, &target))
        {
            return None;
        }
        if !self.entity_regions(world, target.as_ref()) {
            if !self.missing.is_empty() || self.unpublished_chunk.is_some() {
                self.pending_interaction = Some((target, action));
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{Entity, ai::test_support, boss::ender_dragon::EnderDragonEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_world::chunk::ChunkData;

    #[tokio::test]
    async fn a_loaded_packet_target_waits_for_publication() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let source = Vector2::new(0, 0);
        world
            .level
            .loaded_chunks
            .insert(source, ChunkData::empty_sync(0, 0));
        world.level.maintain_regions_for([source]).await?;
        let route = world.regions().region_at(source).ok_or("missing source")?;
        let session = world.regions().owner(route)?.begin(route).await?;
        let context = session.context();
        let mut regions = PacketRegions::new(&world, &context);
        let target = BlockPos::new(4096, 64, 0);
        let chunk = target.chunk_position();
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        assert!(!regions.block(target));
        assert_eq!(regions.unpublished_chunk, Some(chunk));
        drop(session);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn redirected_attack_rechecks_reach_after_waiting_for_the_target_region()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            entity::passive::cow::CowEntity,
            net::{bedrock::BedrockClient, java::JavaClient},
            test_support::TestServer,
        };
        use pumpkin_data::dimension::Dimension;
        use std::sync::atomic::Ordering::Relaxed;

        let server = TestServer::start(test_support::regional_server)?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Attacker")?;
        player.set_client_loaded(true);
        player.get_entity().set_pos(Vector3::new(8.0, 64.0, 8.0));
        let far = Vector3::new(4104.0, 64.0, 8.0);
        let target: Arc<dyn EntityBase> =
            CowEntity::new(Entity::new(world.clone(), far, &EntityType::COW));
        assert!(world.add_entity_silent(target.clone()));
        world.level.maintain_regions().await?;
        let source = world
            .regions()
            .published_region_for_member(player.get_entity().region_member())
            .ok_or("missing player region")?;
        let destination = world
            .regions()
            .published_region_for_member(target.get_entity().region_member())
            .ok_or("missing target region")?;

        // The hook selects a nearby cow still owned by its previous region.
        let original_id = Entity::reserve_ids(1);
        target.get_entity().set_pos(Vector3::new(9.0, 64.0, 8.0));
        assert!(player.can_interact_with_entity(target.as_ref(), 1.0));
        let session = world.regions().owner(source)?.begin(source).await?;
        let context = session.context();
        let mut regions = PacketRegions::new(&world, &context);
        JavaClient::finish_attack(&player, original_id, target, &server, &mut regions);
        let (pending, _) = regions
            .pending_interaction
            .take()
            .ok_or("attack was not deferred")?;
        drop(session);

        pending.get_entity().set_pos(far);
        let session = world
            .regions()
            .owner(destination)?
            .begin(destination)
            .await?;
        let context = session.context();
        let mut regions = PacketRegions::new(&world, &context);
        player.last_attacked_ticks.store(20, Relaxed);
        for id in [original_id, pending.get_entity().entity_id] {
            JavaClient::finish_attack(&player, id, pending.clone(), &server, &mut regions);
            assert!(regions.pending_interaction.is_none());
            assert_eq!(player.last_attacked_ticks.load(Relaxed), 20);
        }
        BedrockClient::finish_entity_interaction(
            &player,
            &server,
            pending,
            ActionType::Attack,
            &mut regions,
        );
        assert!(regions.pending_interaction.is_none());
        assert_eq!(player.last_attacked_ticks.load(Relaxed), 20);
        Ok(())
    }

    #[tokio::test]
    async fn a_dragon_part_keeps_its_identity_across_an_interaction_retry()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let dragon = EnderDragonEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4096.0, 64.0, 0.0),
            &EntityType::ENDER_DRAGON,
        ));
        assert!(world.add_entity_silent(dragon.clone()));
        let source = Vector2::new(0, 0);
        world
            .level
            .loaded_chunks
            .insert(source, ChunkData::empty_sync(0, 0));
        world.level.maintain_regions_for([source]).await?;
        let route = world.regions().region_at(source).ok_or("missing source")?;
        let target = world
            .regions()
            .published_region_for_member(dragon.get_entity().region_member())
            .ok_or("missing dragon region")?;
        assert_ne!(route, target);
        let part: Arc<dyn EntityBase> = dragon.parts[0].clone();
        let session = world.regions().owner(route)?.begin(route).await?;
        let context = session.context();
        let mut regions = PacketRegions::new(&world, &context);
        assert!(
            regions
                .interaction_target(part.clone(), ActionType::Attack)
                .is_none()
        );
        assert_eq!(regions.missing, [target]);
        let (pending, action) = regions
            .pending_interaction
            .take()
            .ok_or("lost interaction")?;
        assert_eq!(action, ActionType::Attack);
        drop(session);

        let session = world.regions().owner(target)?.begin(target).await?;
        let context = session.context();
        let mut regions = PacketRegions::new(&world, &context);
        let accepted = regions
            .interaction_target(pending, action)
            .ok_or("rejected dragon part")?;
        assert!(Arc::ptr_eq(&part, &accepted));
        drop(session);
        world.level.shutdown().await;
        Ok(())
    }
}
